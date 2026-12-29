// Byte goldens for the Rust pi-ai port: drives the real @earendil-works/pi-ai protocol modules
// (openai-completions, anthropic-messages, openai-responses) through their `streamSimple` with
// an intercepted `fetch`, and records the request (URL, headers, body text), the SSE body
// chunks the fake server returned, and every event at push time without `partial`.
//
// Deterministic: Date.now() is fixed, SSE bodies are fixed, the provider SDKs' env credentials
// are cleared, and `durationMs` (performance-timed) is dropped from the recorded messages.
// No network: every request is answered by the in-process fetch.
//
// Usage:
//   node rust/tools/ts-fixtures/provider-protocol/pi-golden.mjs [--pi-ai-root <checkout> --ts-commit <sha>]
//
// `pinnedPiRoot` picks the checkout whose node_modules the packages come from; it must have the
// pi-ai release the Rust port is pinned to.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";
import { pinnedPiRoot } from "../lib/preflight.mjs";

const SDKS = ["openai", "@anthropic-ai/sdk", "partial-json"];
const NOW = 1_767_225_600_000;

const root = pinnedPiRoot(SDKS);
const dist = join(root, "node_modules", "@earendil-works", "pi-ai", "dist");
const load = (rel) => import(pathToFileURL(join(dist, rel)).href);
for (const key of Object.keys(process.env)) {
  if (/^(OPENAI|ANTHROPIC|PI)_/u.test(key)) delete process.env[key];
}
Date.now = () => NOW;

const { AssistantMessageEventStream } = await load("utils/event-stream.js");
const { normalizeContext } = await load("utils/transcript.js");
const apis = {
  "openai-completions": await load("api/openai-completions.js"),
  "anthropic-messages": await load("api/anthropic-messages.js"),
  "openai-responses": await load("api/openai-responses.js"),
};
const piVersion = JSON.parse(readFileSync(join(dist, "..", "package.json"), "utf8")).version;

let recorded = [];
const originalPush = AssistantMessageEventStream.prototype.push;
AssistantMessageEventStream.prototype.push = function push(event) {
  const { partial: _partial, ...rest } = event;
  const snapshot = JSON.parse(JSON.stringify(rest));
  for (const key of ["message", "error"]) if (snapshot[key]) delete snapshot[key].durationMs;
  recorded.push(snapshot);
  return originalPush.call(this, event);
};

/** Split `text` into byte chunks of `size` so decoders see broken lines and UTF-8 sequences. */
function chunk(text, size) {
  const bytes = Buffer.from(text, "utf8");
  const parts = [];
  for (let i = 0; i < bytes.length; i += size) parts.push(bytes.subarray(i, i + size));
  return parts;
}

function sse(events) {
  return events
    .map((e) => (e.event ? `event: ${e.event}\n` : "") + `data: ${typeof e.data === "string" ? e.data : JSON.stringify(e.data)}\n\n`)
    .join("");
}

async function run(testCase) {
  const { name, model, context, options = {}, response } = testCase;
  recorded = [];
  let request;
  const chunks = response.body === undefined ? [] : chunk(response.body, response.chunkSize ?? 29);
  const fetch = async (url, init) => {
    const headers = {};
    for (const [key, value] of new Headers(init?.headers ?? {})) headers[key.toLowerCase()] = value;
    request = { url: String(url), method: init?.method, headers, body: typeof init?.body === "string" ? init.body : null };
    const stream = new ReadableStream({
      start(controller) {
        for (const part of chunks) controller.enqueue(new Uint8Array(part));
        controller.close();
      },
    });
    return new Response(response.status === 204 ? null : stream, {
      status: response.status ?? 200,
      headers: { "content-type": response.contentType ?? "text/event-stream" },
    });
  };
  const api = apis[model.api];
  const stream = api.streamSimple(model, normalizeContext(context), { ...options, fetch });
  for await (const _ of stream) {
    // Events are recorded at push time.
  }
  return {
    name,
    model,
    context,
    options,
    request,
    response: { status: response.status ?? 200, chunksBase64: chunks.map((c) => Buffer.from(c).toString("base64")) },
    events: recorded,
  };
}

// ---------------------------------------------------------------------------------------------
// Shared inputs

const readTool = {
  name: "read_file",
  description: "Read a file from the workspace.",
  parameters: {
    type: "object",
    properties: { path: { type: "string", description: "Workspace-relative path" }, limit: { type: "number" } },
    required: ["path"],
    additionalProperties: false,
  },
};
const bashTool = {
  name: "bash",
  description: "Run a shell command.",
  parameters: { type: "object", properties: { command: { type: "string" } }, required: ["command"] },
};
const usageZero = {
  input: 0,
  output: 0,
  cacheRead: 0,
  cacheWrite: 0,
  totalTokens: 0,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
};
const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

function completionsModel(extra = {}) {
  return {
    id: "qwen3-coder",
    name: "Qwen3 Coder",
    api: "openai-completions",
    provider: "custom:lmstudio",
    baseUrl: "http://127.0.0.1:1234/v1",
    reasoning: false,
    input: ["text"],
    cost: { input: 0.5, output: 1.5, cacheRead: 0.05, cacheWrite: 0 },
    contextWindow: 131072,
    maxTokens: 16384,
    ...extra,
  };
}

function toolHistory(provider, api, modelId) {
  return [
    { role: "user", content: "List the readme.", timestamp: 1 },
    {
      role: "assistant",
      content: [
        { type: "text", text: "Reading it now." },
        { type: "toolCall", id: "call_ab|fc_01", name: "read_file", arguments: { path: "README.md" } },
        { type: "toolCall", id: "call_orphan", name: "bash", arguments: { command: "ls" } },
      ],
      api,
      provider,
      model: modelId,
      usage: { ...usageZero, input: 100, output: 20, totalTokens: 120 },
      stopReason: "toolUse",
      timestamp: 2,
    },
    {
      role: "toolResult",
      toolCallId: "call_ab|fc_01",
      toolName: "read_file",
      content: [
        { type: "text", text: "# Aiden\nA desktop agent." },
        { type: "image", data: pixel, mimeType: "image/png" },
      ],
      isError: false,
      timestamp: 3,
    },
    { role: "user", content: [{ type: "text", text: "Summarize it in one line. Ünïcödé ✓ 😀" }], timestamp: 4 },
  ];
}

function completionsChunks(parts) {
  return sse([...parts.map((data) => ({ data })), { data: "[DONE]" }]);
}

const cc = (delta, extra = {}) => ({
  id: "chatcmpl-golden",
  object: "chat.completion.chunk",
  created: 1767225600,
  model: "qwen3-coder",
  choices: [{ index: 0, delta, finish_reason: null, ...extra }],
});

// ---------------------------------------------------------------------------------------------
// openai-completions

const completionsCases = [
  {
    name: "completions-text",
    model: completionsModel(),
    context: { systemPrompt: "You are Aiden.", messages: [{ role: "user", content: "Say hello.", timestamp: 1 }] },
    options: { apiKey: "lm-studio", sessionId: "session-1" },
    response: {
      body: completionsChunks([
        cc({ role: "assistant", content: "" }),
        cc({ content: "Hel" }),
        cc({ content: "lo ✓ 😀" }),
        cc({}, { finish_reason: "stop" }),
        { ...cc({}), choices: [], usage: { prompt_tokens: 40, completion_tokens: 3, total_tokens: 43, prompt_tokens_details: { cached_tokens: 8 } } },
      ]),
    },
  },
  {
    name: "completions-tools",
    model: completionsModel({ input: ["text", "image"] }),
    context: { systemPrompt: "Use tools.", tools: [readTool, bashTool], messages: toolHistory("custom:lmstudio", "openai-completions", "qwen3-coder") },
    options: { apiKey: "lm-studio", maxTokens: 4096, temperature: 0.2, toolChoice: "auto" },
    response: {
      chunkSize: 17,
      body: completionsChunks([
        cc({ role: "assistant", content: null, tool_calls: [{ index: 0, id: "call_9", type: "function", function: { name: "bash", arguments: "" } }] }),
        cc({ tool_calls: [{ index: 0, function: { arguments: '{"comm' } }] }),
        cc({ tool_calls: [{ index: 0, function: { arguments: 'and": "cat README' } }] }),
        cc({ tool_calls: [{ index: 0, function: { arguments: '.md"}' } }] }),
        cc({ tool_calls: [{ index: 1, id: "call_10", type: "function", function: { name: "read_file", arguments: '{"path":"a\\u00e9.md","limit":5}' } }] }),
        cc({}, { finish_reason: "tool_calls", usage: { prompt_tokens: 300, completion_tokens: 30, total_tokens: 330 } }),
      ]),
    },
  },
  {
    name: "completions-reasoning",
    model: completionsModel({ reasoning: true, provider: "openai", baseUrl: "https://api.openai.com/v1", id: "o-mini" }),
    context: {
      systemPrompt: "Think first.",
      messages: [
        { role: "user", content: "2+2?", timestamp: 1 },
        {
          role: "assistant",
          content: [{ type: "thinking", thinking: "Simple.", thinkingSignature: "reasoning_content" }, { type: "text", text: "4" }],
          api: "openai-completions",
          provider: "openai",
          model: "o-mini",
          usage: usageZero,
          stopReason: "stop",
          timestamp: 2,
        },
        { role: "user", content: "And 3+3?", timestamp: 3 },
      ],
    },
    options: { apiKey: "sk-test", reasoning: "high", sessionId: "sess-reason" },
    response: {
      body: completionsChunks([
        cc({ reasoning_content: "Add three " }),
        cc({ reasoning_content: "and three." }),
        cc({ content: "6" }),
        cc({}, { finish_reason: "length", usage: { prompt_tokens: 50, completion_tokens: 900, total_tokens: 950, completion_tokens_details: { reasoning_tokens: 880 } } }),
      ]),
    },
  },
  {
    name: "completions-openrouter",
    model: completionsModel({
      id: "anthropic/claude-sonnet-5",
      provider: "openrouter",
      baseUrl: "https://openrouter.ai/api/v1",
      reasoning: true,
      thinkingLevelMap: { off: "none" },
    }),
    context: { systemPrompt: "Be brief.", tools: [readTool], messages: [{ role: "user", content: "Hi", timestamp: 1 }] },
    options: { apiKey: "or-key", sessionId: "or-session", cacheRetention: "long" },
    response: {
      body: completionsChunks([cc({ content: "Filtered" }), cc({}, { finish_reason: "content_filter" })]),
    },
  },
  {
    name: "completions-deepseek",
    model: completionsModel({ id: "deepseek-reasoner", provider: "deepseek", baseUrl: "https://api.deepseek.com/v1", reasoning: true }),
    context: {
      messages: [
        { role: "user", content: "Plan.", timestamp: 1 },
        {
          role: "assistant",
          content: [
            { type: "thinking", thinking: "Step one.", thinkingSignature: "reasoning_content" },
            { type: "toolCall", id: "t1", name: "read_file", arguments: { path: "x" } },
          ],
          api: "openai-completions",
          provider: "deepseek",
          model: "deepseek-reasoner",
          usage: usageZero,
          stopReason: "toolUse",
          timestamp: 2,
        },
        { role: "toolResult", toolCallId: "t1", toolName: "read_file", content: [], isError: false, timestamp: 3 },
      ],
      tools: [readTool],
    },
    options: { apiKey: "ds-key", reasoning: "medium" },
    response: {
      body: completionsChunks([cc({ reasoning: "Done." }), cc({ content: "ok" }), cc({}, { finish_reason: "stop" })]),
    },
  },
  {
    // `reasoning_details` streams into the thinking signature and replays from it; OpenRouter
    // reports the billed cost and the upstream finish reason.
    name: "completions-openrouter-reasoning-details",
    model: completionsModel({ id: "openai/gpt-5.6", provider: "openrouter", baseUrl: "https://openrouter.ai/api/v1", reasoning: true }),
    context: {
      tools: [readTool],
      messages: [
        { role: "user", content: "Read x.", timestamp: 1 },
        {
          role: "assistant",
          content: [
            {
              type: "thinking",
              thinking: "Open it.",
              thinkingSignature: JSON.stringify([
                { type: "reasoning.summary", summary: "Open it.", format: "openai-responses-v1", index: 0 },
                { type: "reasoning.encrypted", data: "ENC==", id: "rs_1", format: "openai-responses-v1", index: 0 },
              ]),
            },
            { type: "toolCall", id: "t1", name: "read_file", arguments: { path: "x" } },
          ],
          api: "openai-completions",
          provider: "openrouter",
          model: "openai/gpt-5.6",
          usage: usageZero,
          stopReason: "toolUse",
          timestamp: 2,
        },
        { role: "toolResult", toolCallId: "t1", toolName: "read_file", content: [{ type: "text", text: "y" }], isError: false, timestamp: 3 },
      ],
    },
    options: { apiKey: "or-key", reasoning: "high" },
    response: {
      body: completionsChunks([
        cc({ reasoning: "It ", reasoning_details: [{ type: "reasoning.summary", summary: "It ", format: "openai-responses-v1", index: 0 }] }),
        cc({ reasoning: "says y.", reasoning_details: [{ type: "reasoning.summary", summary: "says y.", format: "openai-responses-v1", index: 0 }] }),
        cc({ reasoning_details: [{ type: "reasoning.encrypted", data: "NEW==", id: "rs_2", format: "openai-responses-v1", index: 0 }] }),
        cc({ content: "y" }),
        cc({}, { finish_reason: "stop", native_finish_reason: "completed" }),
        {
          ...cc({}),
          choices: [],
          usage: {
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            cost: 0.0123,
            is_byok: false,
            cost_details: { upstream_inference_cost: 0.0123, upstream_inference_prompt_cost: 0.01, upstream_inference_completions_cost: 0.0023 },
          },
        },
      ]),
    },
  },
  {
    // Copilot's `reasoning_opaque`, replayed with the field its text arrived in.
    name: "completions-reasoning-opaque",
    model: completionsModel({ id: "gemini-3.5-flash", provider: "github-copilot", baseUrl: "https://api.githubcopilot.com", reasoning: true }),
    context: {
      messages: [
        { role: "user", content: "2+2?", timestamp: 1 },
        {
          role: "assistant",
          content: [
            { type: "thinking", thinking: "Add.", thinkingSignature: JSON.stringify({ field: "reasoning_text", reasoning_opaque: "OPQ1" }) },
            { type: "text", text: "4" },
          ],
          api: "openai-completions",
          provider: "github-copilot",
          model: "gemini-3.5-flash",
          usage: usageZero,
          stopReason: "stop",
          timestamp: 2,
        },
        { role: "user", content: "And 3+3?", timestamp: 3 },
      ],
    },
    options: { apiKey: "copilot-token" },
    response: {
      body: completionsChunks([
        cc({ reasoning_text: "Add again." }),
        cc({ reasoning_opaque: "OPQ2" }),
        cc({ content: "6" }),
        cc({}, { finish_reason: "stop" }),
      ]),
    },
  },
  {
    // Gemini's transient failure reaches OpenRouter clients as an empty `stop`.
    name: "completions-openrouter-empty-stop",
    model: completionsModel({ id: "google/gemini-3.5-flash", provider: "openrouter", baseUrl: "https://openrouter.ai/api/v1", reasoning: true }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "or-key" },
    response: {
      body: completionsChunks([cc({ reasoning: "Hm." }), cc({}, { finish_reason: "stop", native_finish_reason: "MALFORMED_RESPONSE" })]),
    },
  },
  {
    name: "completions-cut-off",
    model: completionsModel(),
    context: { messages: [{ role: "user", content: "Write a story.", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: sse([{ data: cc({ content: "Once upon" }) }]) },
  },
  {
    name: "completions-http-400",
    model: completionsModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: {
      status: 400,
      contentType: "application/json",
      body: JSON.stringify({ error: { message: "Context too long", type: "invalid_request_error", code: "context_length_exceeded" } }),
    },
  },
  {
    name: "completions-http-500-text",
    model: completionsModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { status: 500, contentType: "text/plain", body: "upstream exploded" },
  },
  {
    name: "completions-http-429-empty",
    model: completionsModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { status: 429, contentType: "text/plain", body: "" },
  },
  {
    name: "completions-stream-error",
    model: completionsModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: sse([{ data: cc({ content: "par" }) }, { data: { error: { message: "Model crashed", code: 500 } } }]) },
  },
];

// ---------------------------------------------------------------------------------------------
// anthropic-messages

function anthropicModel(extra = {}) {
  return {
    id: "claude-sonnet-4-5",
    name: "Claude Sonnet 4.5",
    api: "anthropic-messages",
    provider: "anthropic",
    baseUrl: "http://127.0.0.1:8765",
    reasoning: true,
    input: ["text", "image"],
    cost: { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3.75 },
    contextWindow: 200000,
    maxTokens: 64000,
    ...extra,
  };
}

const copilotClaude = () =>
  anthropicModel({
    provider: "github-copilot",
    reasoning: false,
    headers: { "Editor-Version": "vscode/1.107.0", "Copilot-Integration-Id": "vscode-chat" },
    compat: { sendSessionAffinityHeaders: true },
  });

const ae = (event, data) => ({ event, data: { type: event, ...data } });
function anthropicBody(blocks, stop = "end_turn", { stopEvent = true, usage = { output_tokens: 42 } } = {}) {
  const events = [
    ae("message_start", {
      message: {
        id: "msg_golden",
        type: "message",
        role: "assistant",
        model: "claude-sonnet-4-5",
        content: [],
        usage: { input_tokens: 1200, output_tokens: 1, cache_read_input_tokens: 800, cache_creation_input_tokens: 64, cache_creation: { ephemeral_1h_input_tokens: 0 } },
      },
    }),
    { event: "ping", data: { type: "ping" } },
  ];
  blocks.forEach((block, index) => {
    events.push(ae("content_block_start", { index, content_block: block.start }));
    for (const delta of block.deltas) events.push(ae("content_block_delta", { index, delta }));
    events.push(ae("content_block_stop", { index }));
  });
  events.push(ae("message_delta", { delta: { stop_reason: stop, stop_sequence: null }, usage }));
  if (stopEvent) events.push(ae("message_stop", {}));
  return sse(events);
}

const thinkingBlock = {
  start: { type: "thinking", thinking: "", signature: "" },
  deltas: [
    { type: "thinking_delta", thinking: "Let me check " },
    { type: "thinking_delta", thinking: "the file." },
    { type: "signature_delta", signature: "sig-AAA" },
    { type: "signature_delta", signature: "BBB" },
  ],
};
const textBlock = (text) => ({
  start: { type: "text", text: "" },
  deltas: [{ type: "text_delta", text: text.slice(0, 5) }, { type: "text_delta", text: text.slice(5) }],
});
const toolBlock = (id, name, json) => ({
  start: { type: "tool_use", id, name, input: {} },
  deltas: [
    { type: "input_json_delta", partial_json: "" },
    { type: "input_json_delta", partial_json: json.slice(0, 7) },
    { type: "input_json_delta", partial_json: json.slice(7) },
  ],
});

const anthropicCases = [
  {
    name: "anthropic-tools",
    model: anthropicModel({ reasoning: false }),
    context: {
      systemPrompt: "You are Aiden.",
      tools: [readTool, bashTool],
      messages: [
        ...toolHistory("openai", "openai-responses", "gpt-x"),
        {
          role: "assistant",
          content: [{ type: "toolCall", id: "toolu_2", name: "bash", arguments: { command: "false" } }],
          api: "anthropic-messages",
          provider: "anthropic",
          model: "claude-sonnet-4-5",
          usage: usageZero,
          stopReason: "toolUse",
          timestamp: 5,
        },
        {
          role: "toolResult",
          toolCallId: "toolu_2",
          toolName: "bash",
          content: [{ type: "text", text: "exit 1" }, { type: "image", data: pixel, mimeType: "image/png" }],
          isError: true,
          timestamp: 6,
        },
      ],
    },
    options: { apiKey: "sk-ant-api-test", sessionId: "anth-1", metadata: { user_id: "u-1" }, toolChoice: "auto", temperature: 0.5 },
    response: { body: anthropicBody([textBlock("Running ✓ now."), toolBlock("toolu_3", "read_file", '{"path": "src/main.rs"}')], "tool_use") },
  },
  {
    name: "anthropic-budget-thinking",
    model: anthropicModel(),
    context: { systemPrompt: "Think.", messages: [{ role: "user", content: "Why?", timestamp: 1 }] },
    options: { apiKey: "sk-ant-api-test", reasoning: "medium", maxTokens: 8000, cacheRetention: "long" },
    response: { body: anthropicBody([thinkingBlock, textBlock("Because.")], "max_tokens", { usage: { output_tokens: 8000, output_tokens_details: { thinking_tokens: 7000 } } }) },
  },
  {
    name: "anthropic-adaptive-managed",
    model: anthropicModel({
      id: "claude-fable-5-1",
      thinkingLevelMap: { off: null, xhigh: "xhigh", max: "max" },
      compat: {
        forceAdaptiveThinking: true,
        supportsMidConvoEffort: true,
        supportsMidConvoSystemMessages: true,
        supportsMidConvoToolChanges: true,
        supportsTemperature: false,
      },
    }),
    context: {
      systemPrompt: "Base prompt.",
      tools: [readTool],
      messages: [
        { role: "user", content: "Start.", timestamp: 1 },
        {
          role: "assistant",
          content: [{ type: "thinking", thinking: "Hm.", thinkingSignature: "sig1" }, { type: "text", text: "Started." }],
          api: "anthropic-messages",
          provider: "anthropic",
          model: "claude-fable-5-1",
          providerThinkingLevel: "medium",
          usage: usageZero,
          stopReason: "stop",
          timestamp: 2,
        },
        { role: "system", content: "Now in plan mode.", sections: { mode: "plan" }, toolsAdded: [bashTool], toolsRemoved: [{ name: "read_file" }], timestamp: 3 },
        { role: "user", content: "Continue.", timestamp: 4 },
      ],
    },
    options: { apiKey: "sk-ant-api-test", reasoning: "xhigh", temperature: 0.7 },
    response: { body: anthropicBody([textBlock("Continuing.")]) },
  },
  {
    name: "anthropic-oauth",
    model: anthropicModel({ reasoning: false }),
    context: {
      systemPrompt: "Be Aiden.",
      tools: [bashTool, readTool],
      messages: [{ role: "user", content: "Run ls", timestamp: 1 }],
    },
    options: { apiKey: "sk-ant-oat01-golden", cacheRetention: "none" },
    response: { body: anthropicBody([toolBlock("toolu_x", "Bash", '{"command":"ls -la"}')], "tool_use") },
  },
  {
    // GitHub takes its token as a bearer, never as `x-api-key`, and bills by who began the request.
    name: "anthropic-copilot",
    model: copilotClaude(),
    context: {
      systemPrompt: "You are Aiden.",
      messages: [{ role: "user", content: [{ type: "text", text: "What is this?" }, { type: "image", data: pixel, mimeType: "image/png" }], timestamp: 1 }],
    },
    options: { apiKey: "tid=golden;exp=1", sessionId: "copilot-1" },
    response: { body: anthropicBody([textBlock("A pixel.")]) },
  },
  {
    name: "anthropic-copilot-tool-result",
    model: copilotClaude(),
    context: {
      tools: [bashTool],
      messages: [
        { role: "user", content: "Run ls", timestamp: 1 },
        {
          role: "assistant",
          content: [{ type: "toolCall", id: "toolu_9", name: "bash", arguments: { command: "ls" } }],
          api: "anthropic-messages",
          provider: "github-copilot",
          model: "claude-sonnet-4-5",
          usage: usageZero,
          stopReason: "toolUse",
          timestamp: 2,
        },
        { role: "toolResult", toolCallId: "toolu_9", toolName: "bash", content: [{ type: "text", text: "a.txt" }], isError: false, timestamp: 3 },
      ],
    },
    options: { apiKey: "tid=golden;exp=1", cacheRetention: "none" },
    response: { body: anthropicBody([textBlock("One file.")]) },
  },
  {
    // `$schema` stays on the tool's input schema.
    name: "anthropic-tool-schema-dialect",
    model: anthropicModel({ reasoning: false }),
    context: {
      tools: [
        {
          name: "lookup",
          description: "Look a term up.",
          parameters: {
            $schema: "http://json-schema.org/draft-07/schema#",
            type: "object",
            properties: { term: { $ref: "#/definitions/term" } },
            required: ["term"],
            additionalProperties: false,
            definitions: { term: { type: "string" } },
          },
        },
      ],
      messages: [{ role: "user", content: "Look up y", timestamp: 1 }],
    },
    options: { apiKey: "k" },
    response: { body: anthropicBody([textBlock("Looking.")]) },
  },
  {
    name: "anthropic-refusal",
    model: anthropicModel({ reasoning: false }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: anthropicBody([textBlock("I can't help")], "refusal") },
  },
  {
    name: "anthropic-cut-off",
    model: anthropicModel({ reasoning: false }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: anthropicBody([textBlock("Partial text")], "end_turn", { stopEvent: false }) },
  },
  {
    name: "anthropic-http-400",
    model: anthropicModel({ reasoning: false }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: {
      status: 400,
      contentType: "application/json",
      body: JSON.stringify({ type: "error", error: { type: "invalid_request_error", message: "prompt is too long" }, request_id: "req_1" }),
    },
  },
  {
    name: "anthropic-http-529-text",
    model: anthropicModel({ reasoning: false }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { status: 529, contentType: "text/plain", body: "Overloaded" },
  },
  {
    name: "anthropic-sse-error",
    model: anthropicModel({ reasoning: false }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: sse([{ event: "error", data: { type: "error", error: { type: "overloaded_error", message: "Overloaded" } } }]) },
  },
];

// ---------------------------------------------------------------------------------------------
// openai-responses

function responsesModel(extra = {}) {
  return {
    id: "gpt-5.2",
    name: "GPT-5.2",
    api: "openai-responses",
    provider: "openai",
    baseUrl: "http://127.0.0.1:8766/v1",
    reasoning: true,
    input: ["text", "image"],
    cost: { input: 1.25, output: 10, cacheRead: 0.125, cacheWrite: 0 },
    contextWindow: 400000,
    maxTokens: 128000,
    ...extra,
  };
}

const re = (type, data) => ({ event: type, data: { type, ...data } });
const reasoningItem = { id: "rs_1", type: "reasoning", summary: [{ type: "summary_text", text: "Checking files" }], encrypted_content: "ENC==" };
function responsesBody({ status = "completed", incomplete, tool = true } = {}) {
  const events = [
    re("response.created", { response: { id: "resp_golden", status: "in_progress" } }),
    re("response.output_item.added", { output_index: 0, item: { id: "rs_1", type: "reasoning", summary: [] } }),
    re("response.reasoning_summary_text.delta", { output_index: 0, delta: "Checking " }),
    re("response.reasoning_summary_text.delta", { output_index: 0, delta: "files" }),
    re("response.reasoning_summary_part.done", { output_index: 0 }),
    re("response.output_item.done", { output_index: 0, item: reasoningItem }),
    re("response.output_item.added", { output_index: 1, item: { id: "msg_1", type: "message", role: "assistant", content: [], phase: "commentary" } }),
    re("response.output_text.delta", { output_index: 1, delta: "Looking ✓" }),
    re("response.output_item.done", {
      output_index: 1,
      item: { id: "msg_1", type: "message", role: "assistant", phase: "commentary", content: [{ type: "output_text", text: "Looking ✓", annotations: [] }] },
    }),
  ];
  if (tool) {
    events.push(
      re("response.output_item.added", { output_index: 2, item: { id: "fc_7", type: "function_call", call_id: "call_7", name: "read_file", arguments: "" } }),
      re("response.function_call_arguments.delta", { output_index: 2, delta: '{"path":' }),
      re("response.function_call_arguments.done", { output_index: 2, arguments: '{"path":"Cargo.toml"}' }),
      re("response.output_item.done", { output_index: 2, item: { id: "fc_7", type: "function_call", call_id: "call_7", name: "read_file", arguments: '{"path":"Cargo.toml"}' } }),
    );
  }
  events.push(
    re(status === "completed" ? "response.completed" : "response.incomplete", {
      response: {
        id: "resp_golden",
        status,
        ...(incomplete ? { incomplete_details: { reason: incomplete } } : {}),
        usage: { input_tokens: 500, input_tokens_details: { cached_tokens: 100 }, output_tokens: 60, output_tokens_details: { reasoning_tokens: 20 }, total_tokens: 560 },
      },
    }),
  );
  return sse(events);
}

const responsesHistory = [
  { role: "user", content: "Look around.", timestamp: 1 },
  {
    role: "assistant",
    content: [
      { type: "thinking", thinking: "Earlier", thinkingSignature: JSON.stringify({ id: "rs_0", type: "reasoning", summary: [], encrypted_content: "OLD" }) },
      { type: "text", text: "Sure.", textSignature: JSON.stringify({ v: 1, id: "msg_0", phase: "final_answer" }) },
      { type: "toolCall", id: "call_1|fc_1", name: "read_file", arguments: { path: "a" } },
    ],
    api: "openai-responses",
    provider: "openai",
    model: "gpt-5.2",
    usage: usageZero,
    stopReason: "toolUse",
    timestamp: 2,
  },
  { role: "toolResult", toolCallId: "call_1|fc_1", toolName: "read_file", content: [{ type: "text", text: "contents" }], isError: false, timestamp: 3 },
  { role: "user", content: "Next.", timestamp: 4 },
];

const responsesCases = [
  {
    name: "responses-tools",
    model: responsesModel(),
    context: { systemPrompt: "You are Aiden.", tools: [readTool], messages: responsesHistory },
    options: { apiKey: "sk-test", reasoning: "high", sessionId: "resp-session", maxTokens: 8, toolChoice: "auto" },
    response: { chunkSize: 23, body: responsesBody() },
  },
  {
    name: "responses-catalog-compat",
    model: responsesModel({
      compat: {
        supportsStrictMode: true,
        supportsMidConvoSystemMessages: true,
        supportsExplicitPromptCacheMode: true,
        supportsAdditionalTools: true,
        supportsToolSearch: true,
        supportsMidConvoEffort: true,
      },
    }),
    context: {
      systemPrompt: "You are Aiden.",
      tools: [readTool],
      messages: [
        ...responsesHistory.slice(0, 3),
        { role: "system", content: "", toolsAdded: [bashTool], toolsRemoved: [{ name: "read_file" }], timestamp: 3.5 },
        { role: "user", content: "Next.", timestamp: 4 },
      ],
    },
    options: { apiKey: "sk-test", reasoning: "medium", sessionId: "s2", cacheRetention: "long" },
    response: { body: responsesBody({ tool: false }) },
  },
  {
    name: "responses-incomplete",
    model: responsesModel({ provider: "custom:gateway" }),
    context: { messages: [{ role: "user", content: "Long answer", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: responsesBody({ status: "incomplete", incomplete: "max_output_tokens", tool: false }) },
  },
  {
    name: "responses-failed",
    model: responsesModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: {
      body: sse([
        re("response.created", { response: { id: "resp_f" } }),
        re("response.failed", { response: { id: "resp_f", status: "failed", error: { code: "server_error", message: "boom" } } }),
      ]),
    },
  },
  {
    name: "responses-http-401",
    model: responsesModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: {
      status: 401,
      contentType: "application/json",
      body: JSON.stringify({ error: { message: "Incorrect API key provided", type: "invalid_request_error", code: "invalid_api_key" } }),
    },
  },
  {
    name: "responses-cut-off",
    model: responsesModel({ provider: "custom:gateway" }),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "k" },
    response: { body: sse([re("response.created", { response: { id: "r" } })]) },
  },
];

const cases = [];
for (const testCase of [...completionsCases, ...anthropicCases, ...responsesCases]) cases.push(await run(testCase));

const path = writeFixture("provider-protocol", "pi-golden.json", fileURLToPath(import.meta.url), {
  piAi: piVersion,
  now: NOW,
  cases,
});
console.log(`wrote ${path} (${cases.length} cases)`);
