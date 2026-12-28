import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import {
  CLAUDE_WORKING_CONTEXT_CAP,
  CONSERVATIVE_RUNTIME_LIMITS,
  OPENAI_DEFAULT_WORKING_CONTEXT_CAP,
  OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP,
  createModelCatalogLoader,
  lookupCatalogModelInfo,
  parseModelCatalog,
  resolveModelInfo,
  resolveProviderRuntimeLimits,
  resolveRuntimeLimits,
} from "./models-catalog-core.js";
import {
  discoverOllamaModels,
  MAX_DISCOVERED_MODELS,
  MAX_MODEL_DISCOVERY_RESPONSE_BYTES,
  normalizeProviderBaseUrl,
  assertOnboardingTailnetBaseUrl,
  testConnection,
} from "./models.js";
import { canonicalGoogleProvider } from "./google-provider.js";

const lmStudioProvider = {
  id: "lmstudio",
  kind: "openai" as const,
  label: "LM Studio (local)",
  baseUrl: "http://127.0.0.1:1234/v1",
  models: [],
  needsKey: false,
  isPreset: true,
};

test("Google discovery validates the native endpoint and returns only Pi-supported models", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const requests: string[] = [];
  globalThis.fetch = (async (input, init) => {
    const url = String(input);
    requests.push(url);
    assert.deepEqual(init?.headers, { "x-goog-api-key": "google-key" });
    assert.equal(init?.redirect, "error");
    if (url.endsWith("pageSize=1000")) {
      return new Response(
        JSON.stringify({
          models: [
            {
              name: "models/gemini-embedding-001",
              supportedGenerationMethods: ["embedContent"],
            },
            {
              name: "models/unpinned-future-model",
              supportedGenerationMethods: ["generateContent"],
            },
          ],
          nextPageToken: "second page",
        }),
        { status: 200 },
      );
    }
    assert.equal(
      url,
      "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=second+page",
    );
    return new Response(
      JSON.stringify({
        models: [
          {
            name: "models/gemini-3.5-flash",
            supportedGenerationMethods: ["generateContent"],
          },
          ...["gemini-2.5-pro", "gemini-2.0-flash", "gemini-1.5-pro"].map((id) => ({
            name: `models/${id}`,
            supportedGenerationMethods: ["generateContent"],
          })),
        ],
      }),
      { status: 200 },
    );
  }) as typeof fetch;

  const result = await testConnection(canonicalGoogleProvider(), "google-key");
  assert.deepEqual(result.models, ["gemini-3.5-flash"]);
  assert.equal(result.modelCount, 1);
  assert.equal(result.modelMetadata["gemini-3.5-flash"]?.reasoning, true);
  assert.equal(result.modelMetadata["gemini-3.5-flash"]?.vision, true);
  assert.equal(requests.length, 2);
});

test("LM Studio custom connections use native metadata and exclude embeddings", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (input, init) => {
    assert.equal(String(input), "http://127.0.0.1:1234/api/v1/models");
    assert.deepEqual(init?.headers, {});
    return new Response(
      JSON.stringify({
        models: [
          {
            type: "llm",
            key: "google/gemma-4-e2b",
            display_name: "Gemma 4 E2B",
            quantization: { name: "MLX 4-bit" },
            params_string: "4B-A2B",
            max_context_length: 131_072,
            format: "mlx",
            loaded_instances: [{ id: "gemma-loaded" }],
            capabilities: {
              vision: true,
              trained_for_tool_use: true,
              reasoning: { allowed_options: ["on"], default: "on" },
            },
          },
          {
            type: "embedding",
            key: "nomic-embed",
            display_name: "Nomic Embed",
            max_context_length: 2_048,
          },
        ],
      }),
      { status: 200 },
    );
  }) as typeof fetch;

  const result = await testConnection({ ...lmStudioProvider, id: "custom:lmstudio" }, null);
  assert.deepEqual(result.models, ["google/gemma-4-e2b"]);
  assert.equal(result.modelCount, 1);
  assert.equal(result.recommendedModel, "google/gemma-4-e2b");
  assert.deepEqual(result.modelMetadata["google/gemma-4-e2b"], {
    source: "lmstudio",
    name: "Gemma 4 E2B",
    type: "llm",
    vision: true,
    toolCall: true,
    reasoning: true,
    contextLength: 131_072,
    parameterCount: "4B-A2B",
    format: "MLX 4-bit",
  });
  assert.equal(result.modelMetadata["nomic-embed"]?.type, "embedding");
});

test("LM Studio falls back to the OpenAI-compatible list only when its native route is absent", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const requests: string[] = [];
  globalThis.fetch = (async (input) => {
    requests.push(String(input));
    if (String(input).endsWith("/api/v1/models")) return new Response("", { status: 404 });
    return new Response(
      JSON.stringify({ data: [{ id: "z-model" }, { id: "a-model" }, { id: "a-model" }] }),
      { status: 200 },
    );
  }) as typeof fetch;

  const result = await testConnection(lmStudioProvider, null);
  assert.deepEqual(requests, [
    "http://127.0.0.1:1234/api/v1/models",
    "http://127.0.0.1:1234/v1/models",
  ]);
  assert.deepEqual(result.models, ["a-model", "z-model"]);
  assert.equal(result.modelMetadata["a-model"]?.source, "provider");
});

test("generic discovery preserves and excludes provider-declared non-chat model types", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (input) => {
    assert.equal(String(input), "https://models.example.test/v1/models");
    return new Response(
      JSON.stringify({
        data: [
          { id: "chat-v1", type: "llm" },
          { id: "opaque-score-v1", type: "reranker" },
          { id: "opaque-capability-score", capabilities: ["reranking"] },
          { id: "opaque-pixels-v1", type: "image" },
          { id: "opaque-sound-v1", type: "audio" },
          { id: "opaque-motion-v1", type: "video" },
          {
            id: "conflicting-pixels-array",
            type: "text-generation",
            capabilities: ["image_generation"],
          },
          {
            id: "conflicting-motion-object",
            type: "llm",
            capabilities: { video_generation: true },
          },
          {
            id: "conflicting-sound-object",
            type: "chat",
            capabilities: { audio_generation: true },
          },
        ],
      }),
      { status: 200 },
    );
  }) as typeof fetch;

  const result = await testConnection(
    {
      id: "custom:openai",
      kind: "openai",
      label: "Custom",
      baseUrl: "https://models.example.test/v1",
      models: [],
      needsKey: false,
    },
    null,
  );
  assert.deepEqual(result.models, ["chat-v1"]);
  assert.equal(result.modelCount, 1);
  assert.equal(result.modelMetadata["opaque-score-v1"]?.type, "reranker");
  assert.equal(result.modelMetadata["opaque-capability-score"]?.type, "reranker");
  assert.equal(result.modelMetadata["opaque-pixels-v1"]?.type, "image");
  assert.equal(result.modelMetadata["opaque-sound-v1"]?.type, "audio");
  assert.equal(result.modelMetadata["opaque-motion-v1"]?.type, "video");
  assert.equal(result.modelMetadata["conflicting-pixels-array"]?.type, "image");
  assert.equal(result.modelMetadata["conflicting-motion-object"]?.type, "video");
  assert.equal(result.modelMetadata["conflicting-sound-object"]?.type, "audio");
});

test("Ollama custom connections enrich chat models with show metadata and filter embeddings", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (input, init) => {
    const url = String(input);
    if (url.endsWith("/api/tags")) {
      return new Response(
        JSON.stringify({
          models: [
            {
              model: "llava:latest",
              details: { format: "gguf", parameter_size: "7B", quantization_level: "Q4_K_M" },
            },
            { model: "nomic-embed:latest", details: { parameter_size: "137M" } },
          ],
        }),
        { status: 200 },
      );
    }
    assert.equal(url, "http://127.0.0.1:11434/api/show");
    const body = JSON.parse(String(init?.body)) as { model: string };
    return body.model === "llava:latest"
      ? new Response(
          JSON.stringify({
            capabilities: ["completion", "vision", "tools", "thinking"],
            model_info: { "llama.context_length": 32_768 },
          }),
          { status: 200 },
        )
      : new Response(JSON.stringify({ capabilities: ["embedding"] }), { status: 200 });
  }) as typeof fetch;

  const result = await testConnection(
    {
      ...lmStudioProvider,
      id: "custom:ollama",
      label: "Ollama (local)",
      baseUrl: "http://127.0.0.1:11434/v1",
    },
    null,
  );
  assert.deepEqual(result.models, ["llava:latest"]);
  assert.deepEqual(result.modelMetadata["llava:latest"], {
    source: "ollama",
    name: "llava:latest",
    type: "llm",
    vision: true,
    toolCall: true,
    reasoning: true,
    contextLength: 32_768,
    parameterCount: "7B",
    format: "Q4_K_M",
  });
  assert.equal(result.modelMetadata["nomic-embed:latest"]?.type, "embedding");
});

test("Ollama detail enrichment shares one deadline and keeps safe partial tag metadata", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const signals = new Set<AbortSignal | null | undefined>();
  const tags = Array.from({ length: 20 }, (_, index) => ({
    model: `model-${index}`,
    details: { parameter_size: `${index + 1}B`, quantization_level: "Q4_K_M" },
  }));
  globalThis.fetch = (async (input, init) => {
    signals.add(init?.signal);
    if (String(input).endsWith("/api/tags")) {
      return new Response(JSON.stringify({ models: tags }), { status: 200 });
    }
    const body = JSON.parse(String(init?.body)) as { model: string };
    if (body.model === "model-0") {
      return new Response(
        JSON.stringify({
          capabilities: ["completion", "vision"],
          model_info: { "llama.context_length": 16_384 },
        }),
        { status: 200 },
      );
    }
    const signal = init?.signal;
    return await new Promise<Response>((_resolve, reject) => {
      const abort = () => reject(new DOMException("Aborted", "AbortError"));
      if (signal?.aborted) abort();
      else signal?.addEventListener("abort", abort, { once: true });
    });
  }) as typeof fetch;

  const startedAt = Date.now();
  const result = await discoverOllamaModels(
    {
      ...lmStudioProvider,
      id: "custom:ollama",
      label: "Ollama (local)",
      baseUrl: "http://127.0.0.1:11434/v1",
    },
    {},
    80,
  );
  const elapsedMs = Date.now() - startedAt;

  assert.ok(result);
  assert.ok(
    elapsedMs < 300,
    `one 80ms deadline should not multiply by model count (${elapsedMs}ms)`,
  );
  assert.equal(signals.size, 1, "tags and every detail request share one AbortSignal");
  assert.deepEqual(result.models, ["model-0"]);
  assert.deepEqual(result.modelMetadata["model-0"], {
    source: "ollama",
    name: "model-0",
    type: "llm",
    vision: true,
    toolCall: false,
    reasoning: false,
    contextLength: 16_384,
    parameterCount: "1B",
    format: "Q4_K_M",
  });
  assert.deepEqual(result.modelMetadata["model-19"], {
    source: "ollama",
    name: "model-19",
    type: undefined,
    vision: undefined,
    toolCall: undefined,
    reasoning: undefined,
    contextLength: undefined,
    parameterCount: "20B",
    format: "Q4_K_M",
  });
});

test("Ollama does not expose an embedding model as chat-capable when show times out", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (input, init) => {
    if (String(input).endsWith("/api/tags")) {
      return new Response(
        JSON.stringify({
          models: [
            {
              model: "nomic-embed-text:latest",
              details: { parameter_size: "137M", quantization_level: "F16" },
            },
          ],
        }),
        { status: 200 },
      );
    }
    const signal = init?.signal;
    return await new Promise<Response>((_resolve, reject) => {
      const abort = () => reject(new DOMException("Aborted", "AbortError"));
      if (signal?.aborted) abort();
      else signal?.addEventListener("abort", abort, { once: true });
    });
  }) as typeof fetch;

  const startedAt = Date.now();
  const result = await discoverOllamaModels(
    {
      ...lmStudioProvider,
      id: "custom:ollama",
      label: "Ollama (local)",
      baseUrl: "http://127.0.0.1:11434/v1",
    },
    {},
    80,
  );
  const elapsedMs = Date.now() - startedAt;

  assert.ok(result);
  assert.ok(elapsedMs < 300, `one 80ms deadline should bound the detail request (${elapsedMs}ms)`);
  assert.deepEqual(result.models, []);
  assert.deepEqual(result.modelMetadata["nomic-embed-text:latest"], {
    source: "ollama",
    name: "nomic-embed-text:latest",
    type: undefined,
    vision: undefined,
    toolCall: undefined,
    reasoning: undefined,
    contextLength: undefined,
    parameterCount: "137M",
    format: "F16",
  });
});

test("keyless Anthropic discovery omits x-api-key while retaining its protocol version", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (_input, init) => {
    assert.deepEqual(init?.headers, { "anthropic-version": "2023-06-01" });
    return new Response(JSON.stringify({ data: [] }), { status: 200 });
  }) as typeof fetch;

  assert.deepEqual(
    await testConnection(
      {
        ...lmStudioProvider,
        id: "anthropic-local",
        kind: "anthropic",
        label: "Anthropic-compatible local server",
      },
      null,
    ),
    { ok: true, modelCount: 0, models: [], modelMetadata: {} },
  );
});

test("hosted onboarding discovery sends provider-native credential headers", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  const requests: Array<{ url: string; headers: HeadersInit | undefined }> = [];
  globalThis.fetch = (async (input, init) => {
    requests.push({ url: String(input), headers: init?.headers });
    return new Response(JSON.stringify({ data: [{ id: "supported-model" }] }), {
      status: 200,
    });
  }) as typeof fetch;

  await testConnection(
    {
      ...lmStudioProvider,
      id: "openai",
      baseUrl: "https://api.openai.com/v1",
    },
    "openai-secret",
  );
  await testConnection(
    {
      ...lmStudioProvider,
      id: "anthropic",
      kind: "anthropic",
      baseUrl: "https://api.anthropic.com/v1",
    },
    "anthropic-secret",
  );

  assert.deepEqual(requests, [
    {
      url: "https://api.openai.com/v1/models",
      headers: { Authorization: "Bearer openai-secret" },
    },
    {
      url: "https://api.anthropic.com/v1/models",
      headers: {
        "x-api-key": "anthropic-secret",
        "anthropic-version": "2023-06-01",
      },
    },
  ]);
});

test("generic discovery ignores malformed and blank model identifiers", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async () =>
    new Response(
      JSON.stringify({
        data: [{ id: {} }, { id: 42 }, { id: "   " }, { id: "  valid-model  " }],
      }),
      { status: 200 },
    )) as typeof fetch;

  const result = await testConnection(
    { ...lmStudioProvider, id: "custom:hosted", baseUrl: "https://provider.example/v1" },
    null,
  );
  assert.deepEqual(result.models, ["valid-model"]);
  assert.equal(result.modelCount, 1);
});

test("credential-bearing discovery rejects redirects and never exposes upstream error bodies", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (_input, init) => {
    assert.equal(init?.redirect, "error");
    return new Response('{"secret":"upstream-account-detail"}', { status: 401 });
  }) as typeof fetch;

  await assert.rejects(
    testConnection(
      {
        ...lmStudioProvider,
        id: "custom:hosted",
        baseUrl: "https://provider.example/v1",
        needsKey: true,
      },
      "candidate-key",
    ),
    (error: unknown) => {
      assert.match(String(error), /rejected those credentials/u);
      assert.doesNotMatch(String(error), /upstream-account-detail|candidate-key/u);
      return true;
    },
  );
});

test("model discovery bounds response bytes, model count, and identifier length", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  let oversized = true;
  globalThis.fetch = (async () => {
    if (oversized) {
      return new Response("{}", {
        status: 200,
        headers: { "content-length": String(MAX_MODEL_DISCOVERY_RESPONSE_BYTES + 1) },
      });
    }
    return new Response(
      JSON.stringify({
        data: [
          ...Array.from({ length: MAX_DISCOVERED_MODELS + 25 }, (_, index) => ({
            id: `model-${index}`,
          })),
          { id: "x".repeat(300) },
        ],
      }),
      { status: 200 },
    );
  }) as typeof fetch;

  await assert.rejects(testConnection(lmStudioProvider, null), /catalog is too large/u);
  oversized = false;
  const result = await testConnection(lmStudioProvider, null);
  assert.equal(result.models.length, MAX_DISCOVERED_MODELS);
  assert.equal(
    result.models.some((id) => id.length > 256),
    false,
  );
});

test("normalizes safe provider URLs and rejects credentials or request decorations", () => {
  assert.equal(
    normalizeProviderBaseUrl(" https://tailnet.example.ts.net/v1/// "),
    "https://tailnet.example.ts.net/v1",
  );
  assert.throws(
    () => normalizeProviderBaseUrl("https://key:secret@example.test/v1"),
    /API key field/u,
  );
  assert.throws(
    () => normalizeProviderBaseUrl("https://example.test/v1?key=secret"),
    /query string/u,
  );
  assert.throws(() => normalizeProviderBaseUrl("ftp://example.test/v1"), /HTTP or HTTPS/u);
  for (const target of [
    "http://169.254.169.254/latest",
    "http://169.254.170.2/credentials",
    "http://metadata.google.internal/v1",
    "http://[fe80::1]/v1",
    "http://[::ffff:169.254.169.254]/v1",
  ]) {
    assert.throws(() => normalizeProviderBaseUrl(target), /metadata service/u);
  }
  assert.doesNotThrow(() => assertOnboardingTailnetBaseUrl("https://model.tailnet.ts.net/v1"));
  assert.doesNotThrow(() => assertOnboardingTailnetBaseUrl("http://model.tailnet.ts.net:11434/v1"));
  assert.doesNotThrow(() => assertOnboardingTailnetBaseUrl("http://100.64.20.5:11434/v1"));
  assert.throws(
    () => assertOnboardingTailnetBaseUrl("ftp://model.tailnet.ts.net/v1"),
    /HTTP or HTTPS/u,
  );
  assert.throws(
    () => assertOnboardingTailnetBaseUrl("http://foo.100.100.100.200.nip.io/v1"),
    /Tailscale/u,
  );
  assert.throws(
    () => assertOnboardingTailnetBaseUrl("http://user:secret@model.tailnet.ts.net/v1"),
    /API key field/u,
  );
  assert.throws(
    () => assertOnboardingTailnetBaseUrl("http://model.tailnet.ts.net/v1?key=secret"),
    /query string/u,
  );
});

test("transport failures never echo credential material", async (t) => {
  const originalFetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = originalFetch;
  });
  globalThis.fetch = (async (_input, init) => {
    const authorization = new Headers(init?.headers).get("authorization") ?? "missing";
    throw new Error(`transport rejected ${authorization}`);
  }) as typeof fetch;
  const canary = "CANARY_PROVIDER_SECRET";
  await assert.rejects(
    testConnection(
      { ...lmStudioProvider, id: "custom:hosted", baseUrl: "https://provider.example/v1" },
      canary,
    ),
    (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.equal(error.message, "Couldn't reach the provider model endpoint.");
      assert.doesNotMatch(error.message, new RegExp(canary, "u"));
      return true;
    },
  );
});

test("models.dev lookups retain unknown flags for unmatched model ids", () => {
  assert.throws(() => parseModelCatalog(null), /must be an object/u);
  assert.throws(() => parseModelCatalog([]), /must be an object/u);
  assert.throws(
    () =>
      parseModelCatalog({
        broken: {
          models: {
            unsafe: { name: "Unsafe", modalities: { input: { length: 1 } } },
          },
        },
      }),
    /modalities\.input must be a string array/u,
  );

  const catalog = parseModelCatalog({
    local: {
      models: {
        "vision-model": {
          name: "Vision Model",
          attachment: true,
          tool_call: true,
          reasoning: true,
          open_weights: true,
          modalities: { input: ["text", "image"] },
          limit: { context: 32_000, output: 4_096 },
        },
      },
    },
  });
  assert.deepEqual(lookupCatalogModelInfo(catalog, "lmstudio", "vision-model"), {
    id: "vision-model",
    name: "Vision Model",
    vision: true,
    toolCall: true,
    reasoning: true,
    openWeights: true,
    contextLength: 32_000,
    outputLimit: 4_096,
    inputModalities: ["text", "image"],
    knowledge: undefined,
    releaseDate: undefined,
    metadataSource: "models-dev",
    matched: true,
  });
  assert.deepEqual(lookupCatalogModelInfo({}, "ollama", "qwen-local"), {
    id: "qwen-local",
    metadataSource: "fallback",
    matched: false,
  });
});

test("models.dev lookups prefer exact ids, then the mapped provider, then first occurrence", () => {
  const catalog = parseModelCatalog({
    alpha: {
      models: {
        "Shared-Model": { name: "Alpha shared" },
        "vendor/leaf-x": { name: "Alpha leaf" },
        "first/dup-leaf": { name: "Alpha first dup" },
        "second/dup-leaf": { name: "Alpha second dup" },
      },
    },
    openai: {
      models: {
        "a/solo": { name: "OpenAI solo leaf" },
        solo: { name: "OpenAI solo exact" },
        "other/leaf-x": { name: "OpenAI leaf" },
      },
    },
    beta: {
      models: {
        "shared-model": { name: "Beta shared" },
        "dup-leaf": { name: "Beta exact dup" },
        "beta-only": { name: "Beta only", limit: { context: 64_000, output: 2_000 } },
      },
    },
  });
  const name = (providerId: string, modelId: string) =>
    lookupCatalogModelInfo(catalog, providerId, modelId).name;

  assert.equal(name("unknown", "shared-model"), "Alpha shared");
  assert.equal(name("unknown", "SHARED-MODEL"), "Alpha shared");
  assert.equal(name("unknown", "x/leaf-x"), "Alpha leaf");
  assert.equal(name("unknown", "dup-leaf"), "Beta exact dup");
  assert.equal(name("unknown", "z/DUP-LEAF"), "Alpha first dup");
  assert.equal(name("unknown", "q/second/dup-leaf"), "Alpha first dup");
  assert.equal(name("unknown", "SECOND/dup-leaf"), "Alpha second dup");
  assert.equal(name("unknown", "beta-only"), "Beta only");
  // The mapped provider's leaf match wins before another provider's exact id.
  assert.equal(name("openai-codex", "vendor/leaf-x"), "OpenAI leaf");
  // Inside one provider, an exact id wins over an earlier leaf collision.
  assert.equal(name("openai", "solo"), "OpenAI solo exact");
  assert.equal(name("openai", "shared-model"), "Alpha shared");
  assert.equal(lookupCatalogModelInfo(catalog, "unknown", "missing").matched, false);

  // Runtime limits stay scoped to the provider's own catalog entries.
  assert.equal(resolveRuntimeLimits(catalog, "beta", "Beta-Only").contextWindow, 64_000);
  assert.equal(
    resolveRuntimeLimits(catalog, "alpha", "beta-only").contextWindow,
    CONSERVATIVE_RUNTIME_LIMITS.contextWindow,
  );
});

test("models.dev preserves authoritative non-chat families and descriptions", () => {
  const catalog = parseModelCatalog({
    local: {
      models: {
        "all-mini-lm-l6-v2": {
          name: "All-MiniLM-L6-v2",
          family: "text-embedding",
        },
        "nvidia--llama-3.2-nv-embedqa-1b": {
          name: "NV EmbedQA",
          description: "Embedding model for semantic search and retrieval",
        },
        "ordinary-chat": {
          name: "Ordinary Chat",
          description: "Chat model that can discuss embedding models",
        },
        "voyage/rerank-2.5-lite": {
          name: "Voyage Rerank 2.5 Lite",
          description: "Reranking model for improving retrieval quality",
        },
        "black-forest-labs/flux.1-dev": {
          name: "FLUX.1 Dev",
          modalities: { input: ["text"], output: ["image"] },
        },
      },
    },
  });
  assert.equal(
    lookupCatalogModelInfo(catalog, "lmstudio", "all-mini-lm-l6-v2").modelType,
    "embedding",
  );
  assert.equal(
    lookupCatalogModelInfo(catalog, "lmstudio", "nvidia--llama-3.2-nv-embedqa-1b").modelType,
    "embedding",
  );
  assert.equal(lookupCatalogModelInfo(catalog, "lmstudio", "ordinary-chat").modelType, undefined);
  assert.equal(
    lookupCatalogModelInfo(catalog, "lmstudio", "voyage/rerank-2.5-lite").modelType,
    "reranker",
  );
  assert.equal(
    lookupCatalogModelInfo(catalog, "lmstudio", "black-forest-labs/flux.1-dev").modelType,
    "image",
  );
});

test("models.dev cost and canonical id are display-only metadata on the matched row", () => {
  const catalog = parseModelCatalog({
    openai: {
      models: {
        "gpt-priced": {
          name: "GPT Priced",
          canonical_model_id: "openai/gpt-priced",
          cost: { input: 1.25, output: 10, cache_read: 0.125, cache_write: 0, reasoning: 10 },
          limit: { context: 200_000, output: 32_000 },
        },
        "gpt-partial": {
          name: "GPT Partial",
          cost: { input: 0.5, output: -1, cache_read: Number.NaN, cache_write: "2" },
          canonical_model_id: "",
        },
        "gpt-invalid": {
          name: "GPT Invalid",
          cost: { input: -3, output: "free", cache_read: null },
          canonical_model_id: "x".repeat(257),
        },
        "gpt-scalar-cost": { name: "GPT Scalar", cost: 4, canonical_model_id: 7 },
        "gpt-plain": { name: "GPT Plain" },
      },
    },
  });
  const info = (modelId: string) => lookupCatalogModelInfo(catalog, "openai", modelId);

  assert.deepEqual(info("gpt-priced").cost, {
    input: 1.25,
    output: 10,
    cacheRead: 0.125,
    cacheWrite: 0,
  });
  assert.equal(info("gpt-priced").canonicalModelId, "openai/gpt-priced");

  assert.deepEqual(info("gpt-partial").cost, { input: 0.5 });
  assert.equal(info("gpt-partial").canonicalModelId, undefined);

  for (const modelId of ["gpt-invalid", "gpt-scalar-cost", "gpt-plain", "missing"]) {
    assert.ok(!("cost" in info(modelId)), `${modelId} has no cost`);
    assert.ok(!("canonicalModelId" in info(modelId)), `${modelId} has no canonical id`);
  }

  // The hosted model-info read carries models.dev's display-only pricing.
  const hosted = resolveModelInfo(
    catalog,
    { id: "openai", baseUrl: "https://api.openai.com/v1" },
    "gpt-priced",
  );
  assert.equal(hosted.cost?.output, 10);
  assert.equal(hosted.canonicalModelId, "openai/gpt-priced");

  // Pricing never changes the runtime limits Pi receives.
  assert.deepEqual(
    resolveRuntimeLimits(catalog, "openai", "gpt-priced"),
    resolveRuntimeLimits(
      parseModelCatalog({
        openai: {
          models: {
            "gpt-priced": { name: "GPT Priced", limit: { context: 200_000, output: 32_000 } },
          },
        },
      }),
      "openai",
      "gpt-priced",
    ),
  );
});

test("models.dev list prices never reorder the catalog", () => {
  const priced = parseModelCatalog({
    openai: {
      models: {
        expensive: { name: "Expensive", cost: { input: 100, output: 200 } },
        cheap: { name: "Cheap", cost: { input: 1, output: 2 } },
      },
    },
  });
  const plain = parseModelCatalog({
    openai: { models: { expensive: { name: "Expensive" }, cheap: { name: "Cheap" } } },
  });
  assert.deepEqual(
    Object.keys(priced.openai?.models ?? {}),
    Object.keys(plain.openai?.models ?? {}),
  );
});

test("runtime limits use provider-scoped bundled metadata with conservative partial fallbacks", () => {
  const catalog = parseModelCatalog({
    google: {
      models: {
        "gemini-2.5-pro": {
          name: "Gemini 2.5 Pro",
          attachment: true,
          reasoning: true,
          modalities: { input: ["text", "image", "audio"] },
          limit: { context: 1_048_576, output: 65_536 },
        },
        "gemini-partial": {
          name: "Gemini Partial",
          reasoning: true,
          modalities: { input: ["text"] },
          limit: { context: 256_000 },
        },
      },
    },
  });

  assert.deepEqual(resolveRuntimeLimits(catalog, "gemini", "gemini-2.5-pro"), {
    contextWindow: 1_048_576,
    maxTokens: 65_536,
    reasoning: true,
    input: ["text", "image"],
  });
  assert.deepEqual(resolveRuntimeLimits(catalog, "gemini", "gemini-partial"), {
    contextWindow: 256_000,
    maxTokens: 8_192,
    reasoning: true,
    input: ["text"],
  });
  assert.deepEqual(
    resolveRuntimeLimits(catalog, "custom-openai", "gemini-2.5-pro"),
    CONSERVATIVE_RUNTIME_LIMITS,
  );
  assert.deepEqual(
    resolveRuntimeLimits(catalog, "gemini", "missing-model"),
    CONSERVATIVE_RUNTIME_LIMITS,
  );
});

test("exact Pi metadata wins field by field over bundled runtime metadata", () => {
  const catalog = parseModelCatalog({
    google: {
      models: {
        "gemini-exact": {
          name: "Gemini Exact",
          attachment: true,
          reasoning: true,
          limit: { context: 1_000_000, output: 64_000 },
        },
      },
    },
  });

  assert.deepEqual(
    resolveRuntimeLimits(catalog, "gemini", "gemini-exact", {
      contextWindow: 2_000_000,
      reasoning: false,
      input: ["text"],
    }),
    {
      contextWindow: 2_000_000,
      maxTokens: 64_000,
      reasoning: false,
      input: ["text"],
    },
  );
});

test("provider-scoped Pi metadata survives proxy routing with discovered overrides", () => {
  const catalog = parseModelCatalog({
    google: {
      models: {
        "gemini-2.5-pro": {
          name: "Gemini 2.5 Pro",
          attachment: true,
          reasoning: true,
          limit: { context: 1_048_576, output: 65_536 },
        },
      },
    },
  });
  const canonical = {
    id: "gemini",
    kind: "openai" as const,
    baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai",
  };
  const edited = {
    ...canonical,
    baseUrl: "https://models.example.test/v1",
    modelMetadata: {
      "gemini-2.5-pro": {
        source: "provider" as const,
        vision: false,
        reasoning: false,
        contextLength: 16_384,
      },
    },
  };
  const piExact = {
    contextWindow: 1_048_576,
    maxTokens: 65_536,
    reasoning: true,
    input: ["text", "image"],
  };

  assert.deepEqual(
    resolveProviderRuntimeLimits(catalog, canonical, "gemini-2.5-pro", {
      ...piExact,
      input: ["text"],
    }),
    {
      contextWindow: 1_048_576,
      maxTokens: 65_536,
      reasoning: true,
      input: ["text"],
    },
  );
  assert.deepEqual(resolveProviderRuntimeLimits(catalog, edited, "gemini-2.5-pro", piExact), {
    contextWindow: 16_384,
    maxTokens: 65_536,
    reasoning: false,
    input: ["text"],
  });
  assert.deepEqual(
    resolveProviderRuntimeLimits(
      catalog,
      {
        id: "custom-openai",
        kind: "openai",
        baseUrl: "https://models.example.test/v1",
      },
      "gemini-2.5-pro",
      piExact,
    ),
    CONSERVATIVE_RUNTIME_LIMITS,
  );
});

test("connection-bound discovery enables local vision without trusting a colliding catalog id", () => {
  const catalog = parseModelCatalog({
    google: {
      models: {
        "gemini-2.5-pro": {
          name: "Gemini 2.5 Pro",
          attachment: false,
          reasoning: false,
          limit: { context: 1_048_576, output: 65_536 },
        },
      },
    },
  });
  const local = {
    id: "lmstudio",
    kind: "openai" as const,
    baseUrl: "http://localhost:1234/v1",
    modelMetadata: {
      "gemini-2.5-pro": {
        source: "lmstudio" as const,
        vision: true,
        reasoning: true,
        contextLength: 32_768,
      },
    },
  };

  assert.deepEqual(resolveProviderRuntimeLimits(catalog, local, "gemini-2.5-pro"), {
    contextWindow: 32_768,
    maxTokens: 8_192,
    reasoning: true,
    input: ["text", "image"],
  });
});

test("bundled catalog loader fails closed and shares one concurrent load", async () => {
  let attempts = 0;
  const errors: unknown[] = [];
  const missing = createModelCatalogLoader(async () => {
    attempts += 1;
    throw Object.assign(new Error("missing"), { code: "ENOENT" });
  }, errors.push.bind(errors));

  const [first, second, third] = await Promise.all([missing(), missing(), missing()]);
  assert.deepEqual(first, {});
  assert.strictEqual(second, first);
  assert.strictEqual(third, first);
  assert.equal(attempts, 1);
  assert.equal(errors.length, 1);
  assert.deepEqual(
    resolveRuntimeLimits(first, "gemini", "gemini-2.5-pro"),
    CONSERVATIVE_RUNTIME_LIMITS,
  );

  const malformed = createModelCatalogLoader(async () => ({
    google: { models: { broken: { name: "", limit: { context: "many" } } } },
  }));
  assert.deepEqual(await malformed(), {});

  const throwingDiagnostic = createModelCatalogLoader(
    async () => {
      throw new Error("unavailable");
    },
    () => {
      throw new Error("diagnostic failed");
    },
  );
  assert.deepEqual(await throwingDiagnostic(), {});
});

test("local discovery metadata takes precedence over catalog metadata", () => {
  const catalog = parseModelCatalog({
    google: {
      models: {
        "gemma-4-e2b": {
          name: "Hosted Gemma",
          attachment: false,
          tool_call: false,
          reasoning: false,
          open_weights: true,
          limit: { context: 32_768, output: 8_192 },
        },
      },
    },
  });
  const info = resolveModelInfo(
    catalog,
    {
      id: "lmstudio",
      baseUrl: "http://localhost:1234/v1",
      modelMetadata: {
        "google/gemma-4-e2b": {
          source: "lmstudio",
          name: "Gemma 4 E2B MLX",
          type: "llm",
          vision: true,
          toolCall: true,
          reasoning: true,
          contextLength: 131_072,
          parameterCount: "4B-A2B",
          format: "MLX 4-bit",
        },
      },
    },
    "google/gemma-4-e2b",
  );

  assert.equal(info.metadataSource, "local");
  assert.equal(info.name, "Gemma 4 E2B MLX");
  assert.equal(info.contextLength, 131_072);
  assert.equal(info.vision, true);
  assert.equal(info.toolCall, true);
  assert.equal(info.parameterCount, "4B-A2B");
  assert.equal(info.outputLimit, 8_192);
  assert.equal(info.openWeights, true);
});

test("catalog non-chat types survive a local provider's generic LLM classification", () => {
  const catalog = parseModelCatalog({
    local: {
      models: {
        "opaque-embedding": {
          name: "Opaque Embedding",
          family: "text-embedding",
        },
        "voyage/rerank-2.5-lite": {
          name: "Voyage Rerank 2.5 Lite",
          description: "Reranking model for improving retrieval quality",
        },
      },
    },
  });
  const provider = {
    id: "lmstudio",
    baseUrl: "http://localhost:1234/v1",
    modelMetadata: {
      "opaque-embedding": { source: "lmstudio" as const, type: "llm" as const },
      "voyage/rerank-2.5-lite": { source: "lmstudio" as const, type: "llm" as const },
    },
  };

  assert.equal(resolveModelInfo(catalog, provider, "opaque-embedding").modelType, "embedding");
  assert.equal(resolveModelInfo(catalog, provider, "voyage/rerank-2.5-lite").modelType, "reranker");
});

test("runtime metadata stays offline and only models.dev data is packaged", async () => {
  const runtimeSource = await readFile(new URL("./models-catalog.ts", import.meta.url), "utf8");
  assert.doesNotMatch(runtimeSource, /\bfetch\s*\(/u);

  const modelsDevSnapshot = JSON.parse(
    await readFile(new URL("../../resources/model-capabilities.json", import.meta.url), "utf8"),
  ) as unknown;
  const catalog = parseModelCatalog(modelsDevSnapshot);
  const namedModels = Object.values(catalog).flatMap((provider) =>
    Object.values(provider.models ?? {}).filter((model) => Boolean(model.name?.trim())),
  );
  assert.ok(namedModels.length > 0, "the release snapshot should include model display names");
  assert.deepEqual(resolveRuntimeLimits(catalog, "gemini", "gemini-2.5-pro"), {
    contextWindow: 1_048_576,
    maxTokens: 65_536,
    reasoning: true,
    input: ["text", "image", "pdf"],
  });

  const packageJson = JSON.parse(
    await readFile(new URL("../../package.json", import.meta.url), "utf8"),
  ) as {
    build?: { files?: Array<string | { from: string; to: string; filter: string[] }> };
    scripts?: Record<string, string>;
  };
  assert.ok(
    packageJson.build?.files?.some(
      (entry) =>
        typeof entry !== "string" &&
        entry.from === "build/package-resources" &&
        entry.to === "resources" &&
        entry.filter.includes("model-capabilities.json"),
    ),
    "the packaged app should include the offline compact model snapshot",
  );
  assert.equal(packageJson.scripts?.["release:update-model-snapshots"], undefined);
  assert.equal(packageJson.scripts?.["release:update-model-capabilities"], undefined);
  assert.equal(
    packageJson.scripts?.["models:refresh"],
    "node scripts/update-model-capabilities.mjs",
  );
  // The release build's step order is checked by calling it in
  // scripts/run-macos-distribution.test.mjs.
  assert.match(packageJson.scripts?.dist ?? "", /run-macos-distribution/u);

  const capabilityUpdater = await readFile(
    new URL("../../scripts/update-model-capabilities.mjs", import.meta.url),
    "utf8",
  );
  assert.match(capabilityUpdater, /https:\/\/models\.dev\/api\.json/u);
});

test("parseModelCatalog validates limit.input and cost.tiers fields", () => {
  const valid = parseModelCatalog({
    openai: {
      models: {
        "gpt-tiered": {
          name: "GPT Tiered",
          limit: { context: 1_050_000, input: 922_000, output: 128_000 },
          cost: {
            input: 2,
            output: 10,
            cache_read: 0.1,
            cache_write: 2.5,
            tiers: [
              {
                input: 4,
                output: 15,
                cache_read: 0.2,
                cache_write: 5,
                tier: { type: "context", size: 272_000 },
              },
            ],
          },
        },
      },
    },
  });
  assert.equal(valid.openai?.models?.["gpt-tiered"]?.limit?.input, 922_000);

  assert.throws(
    () =>
      parseModelCatalog({
        openai: { models: { bad: { name: "Bad", limit: { context: 400_000, input: -1 } } } },
      }),
    /limit\.input/u,
  );
  assert.throws(
    () =>
      parseModelCatalog({
        openai: { models: { bad: { name: "Bad", cost: { input: 1, tiers: "invalid" } } } },
      }),
    /cost\.tiers must be an array/u,
  );
  assert.throws(
    () =>
      parseModelCatalog({
        openai: {
          models: {
            bad: {
              name: "Bad",
              cost: { input: 1, tiers: [{ input: 2, tier: { type: "", size: 272_000 } }] },
            },
          },
        },
      }),
    /tier must have a non-empty type/u,
  );
  assert.throws(
    () =>
      parseModelCatalog({
        openai: {
          models: {
            bad: {
              name: "Bad",
              cost: { input: 1, tiers: [{ input: -2, tier: { type: "context", size: 272_000 } }] },
            },
          },
        },
      }),
    /cost\.tiers\[0\]\.input/u,
  );
});

test("resolveRuntimeLimits uses min(limit.input, limit.context) for 400k models with 272k input", async () => {
  const catalog = parseModelCatalog(
    JSON.parse(
      await readFile(new URL("../../resources/model-capabilities.json", import.meta.url), "utf8"),
    ) as unknown,
  );

  for (const modelId of ["gpt-5", "gpt-5.2"]) {
    assert.equal(resolveRuntimeLimits(catalog, "openai", modelId).contextWindow, 272_000);
    assert.equal(
      resolveProviderRuntimeLimits(
        catalog,
        { id: "openai", kind: "openai", baseUrl: "https://api.openai.com/v1" },
        modelId,
        { contextWindow: 400_000, maxTokens: 128_000, reasoning: true, input: ["text", "image"] },
      ).contextWindow,
      272_000,
    );
  }

  const synthetic = parseModelCatalog({
    openai: {
      models: {
        "input-gt-context": {
          name: "Input > Context",
          limit: { context: 128_000, input: 256_000 },
        },
        "input-only": { name: "Input Only", limit: { input: 192_000 } },
        "input-lt-output": {
          name: "Input < Output",
          limit: { context: 400_000, input: 100_000, output: 128_000 },
        },
      },
    },
  });
  assert.equal(
    resolveRuntimeLimits(synthetic, "openai", "input-gt-context").contextWindow,
    128_000,
  );
  assert.equal(resolveRuntimeLimits(synthetic, "openai", "input-only").contextWindow, 192_000);
  const clampedDirect = resolveRuntimeLimits(synthetic, "openai", "input-lt-output");
  assert.equal(clampedDirect.contextWindow, 100_000);
  assert.equal(clampedDirect.maxTokens, 100_000);
  const clampedProvider = resolveProviderRuntimeLimits(
    synthetic,
    { id: "openai", kind: "openai", baseUrl: "https://api.openai.com/v1" },
    "input-lt-output",
  );
  assert.equal(clampedProvider.contextWindow, 100_000);
  assert.equal(clampedProvider.maxTokens, 100_000);
});

test("resolveProviderRuntimeLimits applies Claude, OpenAI/Codex, and GPT tier working caps", async () => {
  const catalog = parseModelCatalog(
    JSON.parse(
      await readFile(new URL("../../resources/model-capabilities.json", import.meta.url), "utf8"),
    ) as unknown,
  );
  const anthropic = {
    id: "anthropic",
    kind: "anthropic" as const,
    baseUrl: "https://api.anthropic.com",
  };
  const openai = {
    id: "openai",
    kind: "openai" as const,
    baseUrl: "https://api.openai.com/v1",
  };
  const codex = {
    id: "openai-codex",
    kind: "openai" as const,
    baseUrl: "https://chatgpt.com/backend-api",
  };
  const azure = {
    id: "azure",
    kind: "openai" as const,
    baseUrl: "https://example.openai.azure.com",
  };
  const openrouter = {
    id: "openrouter",
    kind: "openai" as const,
    baseUrl: "https://openrouter.ai/api/v1",
  };

  for (const modelId of [
    "claude-opus-5-5",
    "claude-sonnet-5-5",
    "claude-opus-4-6",
    "claude-sonnet-4-6",
  ]) {
    const limits = resolveProviderRuntimeLimits(catalog, anthropic, modelId);
    assert.equal(
      limits.contextWindow,
      CLAUDE_WORKING_CONTEXT_CAP,
      `${modelId} should resolve to 384,000`,
    );
  }

  for (const provider of [codex, openai]) {
    for (const modelId of ["gpt-6.2-sol", "gpt-6.1-sol"]) {
      const limits = resolveProviderRuntimeLimits(catalog, provider, modelId);
      assert.equal(
        limits.contextWindow,
        OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP,
        `${provider.id}/${modelId} should resolve to 500,000`,
      );
    }
  }

  for (const provider of [openai, codex, azure]) {
    assert.equal(
      resolveProviderRuntimeLimits(catalog, provider, "gpt-6.2-astra").contextWindow,
      OPENAI_DEFAULT_WORKING_CONTEXT_CAP,
      `${provider.id}/gpt-6.2-astra should resolve to 272,000`,
    );
  }
  assert.equal(
    resolveProviderRuntimeLimits(catalog, azure, "gpt-6.2-sol").contextWindow,
    OPENAI_DEFAULT_WORKING_CONTEXT_CAP,
  );
  assert.equal(
    resolveProviderRuntimeLimits(catalog, openrouter, "openai/gpt-6.1-sol").contextWindow,
    OPENAI_DEFAULT_WORKING_CONTEXT_CAP,
  );
  assert.equal(
    resolveProviderRuntimeLimits(catalog, codex, "gpt-5.6-sol").contextWindow,
    OPENAI_DEFAULT_WORKING_CONTEXT_CAP,
  );
  assert.equal(
    resolveProviderRuntimeLimits(catalog, openai, "gpt-5.3-codex").contextWindow,
    OPENAI_DEFAULT_WORKING_CONTEXT_CAP,
  );
});

test("resolveProviderRuntimeLimits honors overrides, excludes local/custom providers, never increases windows, and clamps maxTokens", () => {
  const catalog = parseModelCatalog({
    anthropic: {
      models: {
        "claude-opus-5-5": {
          name: "Claude Opus 5.5",
          family: "claude-opus",
          limit: { context: 1_000_000, output: 500_000 },
        },
        "claude-3-5-sonnet": {
          name: "Claude 3.5 Sonnet",
          family: "claude-sonnet",
          limit: { context: 200_000, output: 8_192 },
        },
      },
    },
    openai: {
      models: {
        "gpt-6.1-terra": {
          name: "GPT-6.1 Terra",
          family: "gpt-terra",
          limit: { context: 1_050_000, input: 922_000, output: 128_000 },
        },
      },
    },
    azure: {
      models: {
        "gpt-multi-tier": {
          name: "GPT Multi Tier",
          family: "gpt",
          limit: { context: 1_050_000, output: 300_000 },
          cost: {
            input: 2,
            output: 10,
            cache_read: 0.2,
            cache_write: 2.5,
            tiers: [
              // Same price tier must be ignored.
              { input: 2, output: 10, tier: { type: "context", size: 100_000 } },
              // Higher tier at 400k and smaller increasing cache_write tier at 250k.
              { input: 4, output: 20, tier: { type: "context", size: 400_000 } },
              { cache_write: 5, tier: { type: "context", size: 250_000 } },
            ],
          },
        },
      },
    },
  });

  // Explicit overrides.contextLength bypasses automatic working caps.
  const overridden = resolveProviderRuntimeLimits(
    catalog,
    {
      id: "anthropic",
      kind: "anthropic",
      baseUrl: "https://api.anthropic.com",
      modelMetadata: {
        "claude-opus-5-5": {
          source: "provider",
          overrides: { contextLength: 1_000_000 },
        },
      },
    },
    "claude-opus-5-5",
  );
  assert.equal(overridden.contextWindow, 1_000_000);
  assert.equal(overridden.maxTokens, 500_000);

  // Automatic cap clamps maxTokens so it never exceeds the capped contextWindow.
  const clamped = resolveProviderRuntimeLimits(
    catalog,
    { id: "anthropic", kind: "anthropic", baseUrl: "https://api.anthropic.com" },
    "claude-opus-5-5",
  );
  assert.equal(clamped.contextWindow, CLAUDE_WORKING_CONTEXT_CAP);
  assert.equal(clamped.maxTokens, CLAUDE_WORKING_CONTEXT_CAP);

  // Smaller raw catalog windows are never increased by automatic caps.
  const smaller = resolveProviderRuntimeLimits(
    catalog,
    { id: "anthropic", kind: "anthropic", baseUrl: "https://api.anthropic.com" },
    "claude-3-5-sonnet",
  );
  assert.equal(smaller.contextWindow, 200_000);

  // Direct OpenAI GPT-6.1+ Terra caps at 500,000.
  assert.equal(
    resolveProviderRuntimeLimits(
      catalog,
      { id: "openai", kind: "openai", baseUrl: "https://api.openai.com/v1" },
      "gpt-6.1-terra",
    ).contextWindow,
    OPENAI_SOL_TERRA_WORKING_CONTEXT_CAP,
  );

  // Metered multi-tier GPT picks the smallest context tier with any cost increase and clamps maxTokens.
  const multiTier = resolveProviderRuntimeLimits(
    catalog,
    { id: "azure", kind: "openai", baseUrl: "https://example.openai.azure.com" },
    "gpt-multi-tier",
  );
  assert.equal(multiTier.contextWindow, 250_000);
  assert.equal(multiTier.maxTokens, 250_000);

  // Local and custom providers never receive automatic provider working caps.
  const customProvider = resolveProviderRuntimeLimits(
    catalog,
    {
      id: "custom:anthropic-proxy",
      kind: "anthropic",
      baseUrl: "https://proxy.example.test",
      modelMetadata: {
        "claude-opus-5-5": { source: "provider", contextLength: 1_000_000 },
      },
    },
    "claude-opus-5-5",
  );
  assert.equal(customProvider.contextWindow, 1_000_000);

  const localProvider = resolveProviderRuntimeLimits(
    catalog,
    {
      id: "anthropic",
      kind: "anthropic",
      baseUrl: "http://127.0.0.1:8080",
      deployment: "local",
      modelMetadata: {
        "claude-opus-5-5": { source: "provider", contextLength: 1_000_000 },
      },
    },
    "claude-opus-5-5",
  );
  assert.equal(localProvider.contextWindow, 1_000_000);
});
