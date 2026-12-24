// Byte goldens for the Rust pi-ai port's Google Gemini wire: drives the real
// @earendil-works/pi-ai `google-generative-ai` adapter through `streamSimple` with the global
// fetch replaced by an in-process responder, and records the request (URL, headers, body text),
// the SSE body chunks and every event at push time without `partial`.
//
// The responder replaces `globalThis.fetch`, the way the desktop harness captures Google
// payloads. No network: every request is answered in process.
//
// Deterministic: Date.now() is fixed, SSE bodies are fixed, the provider SDK's env credentials
// are cleared, and `durationMs` (performance-timed) is dropped from the recorded messages.
// `x-goog-api-client` is dropped like the other SDKs' `x-stainless-*` telemetry headers.
//
// Usage:
//   node rust/tools/ts-fixtures/provider-protocol/google-golden.mjs [--pi-ai-root <checkout> --ts-commit <sha>]
//
// `pinnedPiRoot` picks the checkout whose node_modules the packages come from; it must have the
// pi-ai release the Rust port is pinned to.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";
import { pinnedPiRoot } from "../lib/preflight.mjs";

const SDKS = ["@google/genai"];
const NOW = 1_767_225_600_000;

const root = pinnedPiRoot(SDKS);
const dist = join(root, "node_modules", "@earendil-works", "pi-ai", "dist");
const load = (rel) => import(pathToFileURL(join(dist, rel)).href);
for (const key of Object.keys(process.env)) {
  if (/^(GOOGLE|GEMINI|PI)_/u.test(key)) delete process.env[key];
}
Date.now = () => NOW;

const { AssistantMessageEventStream } = await load("utils/event-stream.js");
const { normalizeContext } = await load("utils/transcript.js");
const api = await load("api/google-generative-ai.js");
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

const sse = (events) => events.map((data) => `data: ${typeof data === "string" ? data : JSON.stringify(data)}\n\n`).join("");

async function run(testCase) {
  const { name, model, context, options = {}, response } = testCase;
  recorded = [];
  let request;
  const chunks = response.body === undefined ? [] : chunk(response.body, response.chunkSize ?? 31);
  const fetch = async (url, init) => {
    const headers = {};
    for (const [key, value] of new Headers(init?.headers ?? {})) {
      const lower = key.toLowerCase();
      if (lower !== "x-goog-api-client") headers[lower] = value;
    }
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
  const originalFetch = globalThis.fetch;
  globalThis.fetch = fetch;
  try {
    const stream = api.streamSimple(model, normalizeContext(context), { ...options });
    for await (const _ of stream) {
      // Events are recorded at push time.
    }
  } finally {
    globalThis.fetch = originalFetch;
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
  parameters: { type: "object", properties: { command: { type: "string" } }, required: ["command"], additionalProperties: false },
};
const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const usageZero = {
  input: 0,
  output: 0,
  cacheRead: 0,
  cacheWrite: 0,
  totalTokens: 0,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
};

function googleModel(extra = {}) {
  return {
    id: "gemini-2.5-flash",
    name: "Gemini 2.5 Flash",
    api: "google-generative-ai",
    provider: "google",
    baseUrl: "https://offline.invalid/v1beta",
    reasoning: true,
    input: ["text", "image"],
    cost: { input: 0.3, output: 2.5, cacheRead: 0.03, cacheWrite: 0 },
    contextWindow: 1048576,
    maxTokens: 65536,
    ...extra,
  };
}

const chunkText = (parts, extra = {}) => ({
  candidates: [{ content: { parts, role: "model" }, index: 0 }],
  ...extra,
});

const googleCases = [
  {
    name: "google-text",
    model: googleModel(),
    context: { systemPrompt: "You are Aiden.", messages: [{ role: "user", content: "Say hello.", timestamp: 1 }] },
    options: { apiKey: "google-key", sessionId: "session-1" },
    response: {
      body: sse([
        chunkText([{ text: "Hel" }], { responseId: "resp-1" }),
        chunkText([{ text: "lo ✓ 😀" }]),
        {
          candidates: [{ content: { parts: [{ text: "!", thoughtSignature: "c2lnbmF0dXJl" }], role: "model" }, finishReason: "STOP", index: 0 }],
          usageMetadata: {
            promptTokenCount: 40,
            candidatesTokenCount: 3,
            totalTokenCount: 43,
            cachedContentTokenCount: 8,
            thoughtsTokenCount: 2,
          },
        },
      ]),
    },
  },
  {
    name: "google-tools",
    model: googleModel({ input: ["text", "image"] }),
    context: {
      systemPrompt: "Use tools.",
      tools: [readTool, bashTool],
      messages: [
        { role: "user", content: "List the readme.", timestamp: 1 },
        {
          role: "assistant",
          content: [
            { type: "text", text: "Reading it now." },
            { type: "toolCall", id: "call_ab|fc_01", name: "read_file", arguments: { path: "README.md" } },
          ],
          api: "google-generative-ai",
          provider: "google",
          model: "gemini-2.5-flash",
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
      ],
    },
    options: { apiKey: "google-key", maxTokens: 4096, temperature: 0.2, toolChoice: "auto" },
    response: {
      body: sse([
        chunkText([{ text: "Calling " }]),
        chunkText([
          { functionCall: { name: "bash", args: { command: "cat README.md" }, id: "call_9" } },
          { functionCall: { name: "read_file", args: { path: "a.ts", limit: 5 } } },
          { functionCall: { name: "bash", args: { command: "ls" }, id: "call_9" } },
        ]),
        {
          candidates: [{ content: { parts: [], role: "model" }, finishReason: "STOP", index: 0 }],
          usageMetadata: { promptTokenCount: 300, candidatesTokenCount: 30, totalTokenCount: 330 },
        },
      ]),
    },
  },
  {
    name: "google-thinking-level",
    model: googleModel({
      id: "gemini-3-flash-preview",
      name: "Gemini 3 Flash Preview",
      cost: { input: 0.5, output: 3, cacheRead: 0.05, cacheWrite: 0 },
      thinkingLevelMap: { off: null, minimal: "minimal", low: "low", medium: "medium", high: "high", xhigh: null, max: null },
    }),
    context: {
      systemPrompt: "Think first.",
      tools: [readTool],
      messages: [{ role: "user", content: "2+2?", timestamp: 1 }],
    },
    options: { apiKey: "google-key", reasoning: "high", toolChoice: "auto" },
    response: {
      body: sse([
        chunkText([{ text: "Adding", thought: true, thoughtSignature: "dGhvdWdodA==" }]),
        chunkText([{ text: " 2 and 2.", thought: true }]),
        chunkText([{ text: "It is 4.", thoughtSignature: "dGV4dA==" }]),
        {
          candidates: [{ content: { parts: [], role: "model" }, finishReason: "MAX_TOKENS", index: 0 }],
          usageMetadata: { promptTokenCount: 12, candidatesTokenCount: 7, totalTokenCount: 19, thoughtsTokenCount: 5 },
        },
      ]),
    },
  },
  {
    name: "google-budget-thinking",
    model: googleModel({ id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", maxTokens: 65536 }),
    context: { messages: [{ role: "user", content: "Explain it.", timestamp: 1 }] },
    options: { apiKey: "google-key", reasoning: "minimal" },
    response: {
      body: sse([
        chunkText([{ text: "Because." }]),
        { candidates: [{ content: { parts: [], role: "model" }, finishReason: "STOP", index: 0 }] },
      ]),
    },
  },
  {
    // Gemini 3 replay: thought signatures, tool-call ids, a whitespace-only tool result with an
    // image (nested `parts`), and a second result merged into the same user turn.
    name: "google-gemini3-tool-history",
    model: googleModel({
      id: "gemini-3-pro-preview",
      name: "Gemini 3 Pro Preview",
      thinkingLevelMap: { off: null, minimal: null, low: "low", medium: null, high: "high", xhigh: null, max: null },
    }),
    context: {
      systemPrompt: "Use tools.",
      tools: [readTool, bashTool],
      messages: [
        { role: "user", content: "Look at the screenshot.", timestamp: 1 },
        {
          role: "assistant",
          content: [
            { type: "thinking", thinking: "Need the file.", thinkingSignature: "dGhpbms=" },
            { type: "text", text: "", textSignature: "dGV4dA==" },
            { type: "toolCall", id: "call_ab|fc_01", name: "read_file", arguments: { path: "shot.png" }, thoughtSignature: "Y2FsbA==" },
            { type: "toolCall", id: "call_cd", name: "bash", arguments: { command: "ls" } },
          ],
          api: "google-generative-ai",
          provider: "google",
          model: "gemini-3-pro-preview",
          usage: { ...usageZero, input: 10, output: 5, totalTokens: 15 },
          stopReason: "toolUse",
          timestamp: 2,
        },
        {
          role: "toolResult",
          toolCallId: "call_ab|fc_01",
          toolName: "read_file",
          content: [
            { type: "text", text: "  \n" },
            { type: "image", data: pixel, mimeType: "image/png" },
          ],
          isError: false,
          timestamp: 3,
        },
        {
          role: "toolResult",
          toolCallId: "call_cd",
          toolName: "bash",
          content: [{ type: "text", text: "permission denied" }],
          isError: true,
          timestamp: 4,
        },
      ],
    },
    options: { apiKey: "google-key", reasoning: "low" },
    response: {
      body: sse([
        {
          candidates: [{ content: { parts: [{ text: "Seen." }], role: "model" }, finishReason: "STOP", index: 0 }],
          usageMetadata: { promptTokenCount: 50, candidatesTokenCount: 2, totalTokenCount: 52 },
        },
      ]),
    },
  },
  {
    // `usesGoogleThinkingLevel` matches Gemini 4+ ids and a Gemini 3 id anywhere in the model id.
    name: "google-gemini4-level",
    model: googleModel({
      id: "gemini-4-argon",
      name: "Gemini 4 Argon",
      thinkingLevelMap: { off: null, minimal: "minimal", low: "low", medium: "medium", high: "high", xhigh: null, max: null },
    }),
    context: { messages: [{ role: "user", content: "Hi.", timestamp: 1 }] },
    options: { apiKey: "google-key", reasoning: "medium" },
    response: {
      body: sse([{ candidates: [{ content: { parts: [{ text: "Hello." }], role: "model" }, finishReason: "STOP", index: 0 }] }]),
    },
  },
  {
    name: "google-prefixed-gemini3-off",
    model: googleModel({
      id: "preview/gemini-3-flash-latest",
      name: "Prefixed Gemini 3 Flash",
      thinkingLevelMap: { off: null, minimal: "minimal", low: "low", medium: "medium", high: "high", xhigh: null, max: null },
    }),
    context: { messages: [{ role: "user", content: "Hi.", timestamp: 1 }] },
    options: { apiKey: "google-key" },
    response: {
      body: sse([{ candidates: [{ content: { parts: [{ text: "Hello." }], role: "model" }, finishReason: "STOP", index: 0 }] }]),
    },
  },
  {
    // `xhigh` maps natively to the XHIGH level.
    name: "google-gemini4-xhigh",
    model: googleModel({
      id: "gemini-4-argon",
      name: "Gemini 4 Argon",
      thinkingLevelMap: { off: null, minimal: null, low: "low", medium: "medium", high: "high", xhigh: "xhigh", max: null },
    }),
    context: { messages: [{ role: "user", content: "Hi.", timestamp: 1 }] },
    options: { apiKey: "google-key", reasoning: "xhigh" },
    response: {
      body: sse([{ candidates: [{ content: { parts: [{ text: "Hello." }], role: "model" }, finishReason: "STOP", index: 0 }] }]),
    },
  },
  {
    // A budget-based model takes the `high` budget for `xhigh`.
    name: "google-budget-xhigh",
    model: googleModel({ id: "gemini-2.5-pro", name: "Gemini 2.5 Pro", thinkingLevelMap: { xhigh: "xhigh" } }),
    context: { messages: [{ role: "user", content: "Hi.", timestamp: 1 }] },
    options: { apiKey: "google-key", reasoning: "xhigh" },
    response: {
      body: sse([{ candidates: [{ content: { parts: [{ text: "Hello." }], role: "model" }, finishReason: "STOP", index: 0 }] }]),
    },
  },
  {
    // A blocked prompt has no candidate, only `promptFeedback`.
    name: "google-prompt-blocked",
    model: googleModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "google-key" },
    response: {
      body: sse([{ promptFeedback: { blockReason: "PROHIBITED_CONTENT" }, usageMetadata: { promptTokenCount: 4, totalTokenCount: 4 } }]),
    },
  },
  {
    name: "google-http-400",
    model: googleModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "google-key" },
    response: {
      status: 400,
      contentType: "application/json",
      body: JSON.stringify({ error: { code: 400, message: "API key not valid. Please pass a valid API key.", status: "INVALID_ARGUMENT" } }),
    },
  },
  {
    name: "google-safety",
    model: googleModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "google-key" },
    response: {
      body: sse([{ candidates: [{ content: { parts: [{ text: "I cannot" }], role: "model" }, finishReason: "SAFETY", index: 0 }] }]),
    },
  },
  {
    name: "google-cut-off",
    model: googleModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "google-key" },
    response: { body: sse([chunkText([{ text: "half an answer" }])]) },
  },
  {
    name: "google-sse-error",
    model: googleModel(),
    context: { messages: [{ role: "user", content: "x", timestamp: 1 }] },
    options: { apiKey: "google-key" },
    response: {
      body: sse([chunkText([{ text: "start" }]), { error: { code: 500, message: "boom", status: "INTERNAL" } }]),
    },
  },
];

const cases = [];
for (const testCase of googleCases) cases.push(await run(testCase));

const path = writeFixture("provider-protocol", "google-golden.json", fileURLToPath(import.meta.url), {
  piAi: piVersion,
  now: NOW,
  cases,
});
console.log(`wrote ${path} (${cases.length} cases)`);
