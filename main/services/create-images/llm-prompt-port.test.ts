import assert from "node:assert/strict";
import test from "node:test";
import type { AssistantMessage, Context, Model, ProviderStreams, Usage } from "@earendil-works/pi-ai";
import type { StoredProvider } from "../types.js";
import type { UsageRequestRecord } from "../usage-store-core.js";
import { createPiLlmPromptPort, LlmPromptError, resolveLlmSystemPrompt } from "./llm-prompt-port.js";

const SAMPLE_USAGE: Usage = {
  input: 40,
  output: 85,
  cacheRead: 0,
  cacheWrite: 0,
  totalTokens: 125,
  cost: { input: 0.0002, output: 0.0008, cacheRead: 0, cacheWrite: 0, total: 0.001 },
};

function makeProvider(overrides: Partial<StoredProvider> = {}): StoredProvider {
  return {
    id: "openai",
    kind: "openai",
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    models: ["gpt-4.1-mini", "gpt-4.1"],
    needsKey: true,
    ...overrides,
  };
}

function makeRuntime(options: {
  provider?: StoredProvider;
  supportsVision?: boolean;
  onCall?: (context: Context, signal?: AbortSignal) => Promise<AssistantMessage>;
}) {
  const provider = options.provider ?? makeProvider();
  const model = {
    id: "gpt-4.1-mini",
    name: "GPT-4.1 Mini",
    api: "openai-completions",
    provider: provider.id,
    baseUrl: provider.baseUrl,
    reasoning: false,
    input: options.supportsVision === false ? (["text"] as ("text" | "image")[]) : (["text", "image"] as ("text" | "image")[]),
    cost: { input: 0.4, output: 1.6, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 128_000,
    maxTokens: 16_384,
  } as unknown as Model<"openai-completions">;
  const streams: ProviderStreams = {
    stream: () => {
      throw new Error("unused");
    },
    streamSimple: (_model, context, streamOptions) => ({
      result: () =>
        options.onCall
          ? options.onCall(context, streamOptions?.signal)
          : Promise.resolve<AssistantMessage>({
              role: "assistant",
              content: [{ type: "text", text: "A sunlit ceramic teapot on mossy stone, 50mm f/1.8 lens." }],
              api: "openai-completions",
              provider: provider.id,
              model: model.id,
              usage: SAMPLE_USAGE,
              stopReason: "stop",
              timestamp: Date.now(),
            }),
    }) as ReturnType<ProviderStreams["streamSimple"]>,
  };
  return { provider, model, apiKey: "test-key", headers: {}, streams };
}

test("listModels returns configured chat models, excludes ACP harnesses and unconfigured key providers, and marks default", async () => {
  const port = createPiLlmPromptPort({
    listProviders: async () => [
      makeProvider({ id: "openai", label: "OpenAI", models: ["gpt-4.1-mini", "gpt-4.1"] }),
      makeProvider({ id: "anthropic", label: "Anthropic", models: ["claude-sonnet-4-5"] }),
      makeProvider({ id: "antigravity", label: "Antigravity", models: ["gemini-3"] }),
      makeProvider({ id: "ollama", label: "Ollama", needsKey: false, models: ["llama3.2"] }),
    ],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    hasCredentials: async (provider) => provider.id === "openai",
    resolveRuntime: async () => makeRuntime({}),
  });

  const models = await port.listModels();
  assert.deepEqual(
    models.map((entry) => [entry.provider, entry.model, Boolean(entry.isDefault)]),
    [
      ["openai", "gpt-4.1-mini", true],
      ["openai", "gpt-4.1", false],
      ["ollama", "llama3.2", false],
    ],
  );
});

test("enhance expands prompts with preset instructions, passes vision references, strips code fences, and records usage", async () => {
  let capturedContext: Context | undefined;
  const usageRecords: UsageRequestRecord[] = [];
  const port = createPiLlmPromptPort({
    listProviders: async () => [makeProvider()],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    resolveRuntime: async () =>
      makeRuntime({
        onCall: async (context) => {
          capturedContext = context;
          return {
            role: "assistant",
            content: [{ type: "text", text: "```text\nGolden hour mountain cabin, warm window glow.\n```" }],
            api: "openai-completions",
            provider: "openai",
            model: "gpt-4.1-mini",
            usage: SAMPLE_USAGE,
            stopReason: "stop",
            timestamp: Date.now(),
          };
        },
      }),
    onUsage: async (record) => {
      usageRecords.push(record);
    },
  });

  const result = await port.enhance({
    prompt: "mountain cabin",
    preset: "photorealistic",
    systemPrompt: "Keep it moody.",
    references: [{ mimeType: "image/png", bytes: new Uint8Array([1, 2, 3, 4]) }],
    signal: new AbortController().signal,
  });

  assert.equal(result.text, "Golden hour mountain cabin, warm window glow.");
  assert.deepEqual(result.model, { provider: "openai", id: "gpt-4.1-mini" });
  assert.equal(result.usage?.cost.total, 0.001);
  assert.equal(usageRecords.length, 1);
  assert.equal(usageRecords[0]?.source, "create-images");
  const systemMessage = capturedContext?.messages.find((msg) => msg.role === "system");
  const systemText =
    systemMessage && "systemPrompt" in systemMessage
      ? String(systemMessage.systemPrompt ?? "")
      : systemMessage && "content" in systemMessage
        ? JSON.stringify(systemMessage.content)
        : "";
  assert.ok(systemText.includes("photorealistic"));
  assert.ok(systemText.includes("Keep it moody."));
  const userMessage = capturedContext?.messages.find((msg) => msg.role === "user");
  assert.ok(userMessage && userMessage.role === "user" && Array.isArray(userMessage.content));
  assert.equal(userMessage.content.some((part) => part.type === "image"), true);
});

test("enhance reports a clear no-model error when no chat provider is configured", async () => {
  const port = createPiLlmPromptPort({
    listProviders: async () => [],
    defaultModel: async () => undefined,
    resolveRuntime: async () => {
      throw new Error("should not be reached");
    },
  });

  await assert.rejects(
    () => port.enhance({ prompt: "red barn", signal: new AbortController().signal }),
    (error: unknown) => {
      assert.ok(error instanceof LlmPromptError);
      assert.equal(error.code, "no-model");
      assert.match(error.message, /No chat model is configured/u);
      return true;
    },
  );
});

test("enhance honors abort signal both before dispatch and mid-request", async () => {
  const preAborted = new AbortController();
  preAborted.abort();
  let called = false;
  const port = createPiLlmPromptPort({
    listProviders: async () => [makeProvider()],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    resolveRuntime: async () => {
      called = true;
      return makeRuntime({});
    },
  });
  await assert.rejects(
    () => port.enhance({ prompt: "foggy harbor", signal: preAborted.signal }),
    (error: unknown) => error instanceof LlmPromptError && error.code === "aborted",
  );
  assert.equal(called, false);

  const midAbort = new AbortController();
  const slowPort = createPiLlmPromptPort({
    listProviders: async () => [makeProvider()],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    resolveRuntime: async () =>
      makeRuntime({
        onCall: async (_context, signal) =>
          new Promise<AssistantMessage>((resolve) => {
            signal?.addEventListener(
              "abort",
              () =>
                resolve({
                  role: "assistant",
                  content: [],
                  api: "openai-completions",
                  provider: "openai",
                  model: "gpt-4.1-mini",
                  usage: SAMPLE_USAGE,
                  stopReason: "aborted",
                  timestamp: Date.now(),
                }),
              { once: true },
            );
          }),
      }),
  });
  const pending = slowPort.enhance({ prompt: "foggy harbor", signal: midAbort.signal });
  setTimeout(() => midAbort.abort("user-cancel"), 15);
  await assert.rejects(
    () => pending,
    (error: unknown) => error instanceof LlmPromptError && error.code === "aborted",
  );
});

test("enhance rejects image-only describe request on a text-only chat model", async () => {
  const port = createPiLlmPromptPort({
    listProviders: async () => [makeProvider()],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    resolveRuntime: async () => makeRuntime({ supportsVision: false }),
  });

  await assert.rejects(
    () =>
      port.enhance({
        preset: "describe",
        references: [{ mimeType: "image/png", bytes: new Uint8Array([1, 2, 3]) }],
        signal: new AbortController().signal,
      }),
    (error: unknown) => error instanceof LlmPromptError && error.code === "vision-unsupported",
  );
  assert.ok(resolveLlmSystemPrompt("custom", "Only output 3 words.").includes("Only output 3 words."));
});

test("enhance classifies internal timeout as provider-error (not aborted) and redacts API keys from error messages", async () => {
  const secretKey = "sk-secret-llm-key-9876543210";
  const timedOutPort = createPiLlmPromptPort({
    timeoutMs: 25,
    listProviders: async () => [makeProvider()],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    resolveRuntime: async () =>
      makeRuntime({
        onCall: async (_context, signal) =>
          new Promise<AssistantMessage>((resolve) => {
            signal?.addEventListener(
              "abort",
              () =>
                resolve({
                  role: "assistant",
                  content: [],
                  api: "openai-completions",
                  provider: "openai",
                  model: "gpt-4.1-mini",
                  usage: SAMPLE_USAGE,
                  stopReason: "aborted",
                  timestamp: Date.now(),
                }),
              { once: true },
            );
          }),
      }),
  });
  await assert.rejects(
    () => timedOutPort.enhance({ prompt: "slow request", signal: new AbortController().signal }),
    (error: unknown) =>
      error instanceof LlmPromptError && error.code === "provider-error" && /timed out/iu.test(error.message),
  );

  const leakingPort = createPiLlmPromptPort({
    listProviders: async () => [makeProvider()],
    defaultModel: async () => ({ provider: "openai", id: "gpt-4.1-mini" }),
    resolveRuntime: async () => ({
      ...makeRuntime({
        onCall: async () => ({
          role: "assistant",
          content: [],
          api: "openai-completions",
          provider: "openai",
          model: "gpt-4.1-mini",
          usage: SAMPLE_USAGE,
          stopReason: "error",
          errorMessage: `Upstream rejected key ${secretKey} on request`,
          timestamp: Date.now(),
        }),
      }),
      apiKey: secretKey,
    }),
  });
  await assert.rejects(
    () => leakingPort.enhance({ prompt: "redact me", signal: new AbortController().signal }),
    (error: unknown) =>
      error instanceof LlmPromptError &&
      error.code === "provider-error" &&
      !error.message.includes(secretKey) &&
      error.message.includes("[redacted]"),
  );
});
