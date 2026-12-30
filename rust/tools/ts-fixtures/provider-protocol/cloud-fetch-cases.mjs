// The Mistral, Azure OpenAI and Vertex cases of `cloud-golden.mjs`.

const sse = (events) =>
  events.map((data) => `data: ${typeof data === "string" ? data : JSON.stringify(data)}\n\n`).join("");
const user = (content, timestamp = 1) => ({ role: "user", content, timestamp });
const usage = {
  input: 10,
  output: 5,
  cacheRead: 0,
  cacheWrite: 0,
  totalTokens: 15,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
};

export const pixel =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
export const readTool = {
  name: "read_file",
  description: "Read a file from the workspace.",
  parameters: {
    type: "object",
    properties: { path: { type: "string", description: "Workspace-relative path" }, limit: { type: "number" } },
    required: ["path"],
    additionalProperties: false,
  },
};
export const bashTool = {
  name: "bash",
  description: "Run a shell command.",
  parameters: { type: "object", properties: { command: { type: "string" } }, required: ["command"] },
};
export const assistant = (model, content, extra = {}) => ({
  role: "assistant",
  content,
  api: model.api,
  provider: model.provider,
  model: model.id,
  usage,
  stopReason: content.some((block) => block.type === "toolCall") ? "toolUse" : "stop",
  timestamp: 2,
  ...extra,
});
export const toolResult = (toolCallId, toolName, content, isError = false, timestamp = 3) => ({
  role: "toolResult",
  toolCallId,
  toolName,
  content,
  isError,
  timestamp,
});

// ---------------------------------------------------------------------------------------------
// Mistral

const mistral = (extra = {}) => ({
  id: "mistral-large-4",
  name: "Mistral Large 4",
  api: "mistral-conversations",
  provider: "mistral",
  baseUrl: "https://offline.invalid",
  reasoning: false,
  input: ["text", "image"],
  cost: { input: 2, output: 6, cacheRead: 0.2, cacheWrite: 0 },
  contextWindow: 262144,
  maxTokens: 65536,
  ...extra,
});
const effortModel = mistral({
  id: "mistral-medium-latest",
  name: "Mistral Medium",
  reasoning: true,
  thinkingLevelMap: { off: "none", minimal: null, low: null, medium: null, high: "high" },
});
const key = { apiKey: "mistral-key" };
const delta = (content, extra = {}) => ({
  id: "cmpl-1",
  object: "chat.completion.chunk",
  model: "mistral-large-4",
  choices: [{ index: 0, delta: content, finish_reason: null }],
  ...extra,
});
const finish = (reason, extra = {}) => ({
  id: "cmpl-1",
  choices: [{ index: 0, delta: { content: "" }, finish_reason: reason }],
  usage: { prompt_tokens: 120, completion_tokens: 9, total_tokens: 129, prompt_tokens_details: { cached_tokens: 100 } },
  ...extra,
});
const hello = { body: sse([delta({ role: "assistant", content: "Hi" }), finish("stop"), "[DONE]"]) };

export const mistralCases = [
  {
    name: "mistral-text",
    model: mistral({ baseUrl: "https://offline.invalid/gateway//", headers: { "x-team": "blue" } }),
    context: { systemPrompt: "You are Aiden.", messages: [user("Say hello.")] },
    options: { ...key, sessionId: "session-1", temperature: 0.2, maxTokens: 100, headers: { "x-extra": "1", accept: null } },
    response: {
      body: sse([
        delta({ role: "assistant", content: "" }),
        delta({ content: "Hel" }),
        delta({ content: "lo ✓ 😀" }),
        finish("stop"),
        "[DONE]",
        delta({ content: "never read" }),
      ]),
    },
  },
  {
    name: "mistral-tools",
    model: mistral(),
    context: {
      systemPrompt: "Use tools.",
      tools: [readTool, bashTool],
      messages: [
        user([
          { type: "text", text: "Look at this. Ünïcödé" },
          { type: "image", data: pixel, mimeType: "image/png" },
        ]),
        assistant(mistral(), [
          { type: "thinking", thinking: "Need the file." },
          { type: "text", text: "Reading it now." },
          { type: "toolCall", id: "abc123XYZ", name: "read_file", arguments: { path: "README.md" } },
          { type: "toolCall", id: "abc123XYY", name: "bash", arguments: {} },
          { type: "toolCall", id: "abc123XYX", name: "bash", arguments: { command: "false" } },
        ]),
        toolResult("abc123XYZ", "read_file", [
          { type: "text", text: "  # Aiden\n" },
          { type: "image", data: pixel, mimeType: "image/png" },
        ]),
        toolResult("abc123XYY", "bash", [{ type: "image", data: pixel, mimeType: "image/png" }], true),
        toolResult("abc123XYX", "bash", [], true),
      ],
    },
    options: { ...key, sessionId: "session-1", cacheRetention: "none", toolChoice: "auto" },
    response: {
      body: sse([
        delta({ content: [{ type: "thinking", thinking: [{ type: "text", text: "Two " }, { type: "text", text: "calls." }] }] }),
        delta({ content: [{ type: "text", text: "Calling " }, { type: "reference", reference_ids: [1] }] }),
        delta({ tool_calls: [{ id: "call00001", index: 0, function: { name: "bash", arguments: '{"command":' } }] }),
        delta({ tool_calls: [{ id: "null", index: 1, function: { name: "read_file", arguments: { path: "a.ts" } } }] }),
        delta({ tool_calls: [{ id: "call00001", index: 0, function: { name: "", arguments: '"ls"}' } }] }),
        finish("tool_calls", { usage: { prompt_tokens: 30, completion_tokens: 4, total_tokens: 34, num_cached_tokens: 50 } }),
        "[DONE]",
      ]),
    },
  },
  {
    // Another provider's ids are not nine letters and digits: they are hashed, the same way for the
    // call and its result, and a system message inside the chat is folded into the first one.
    name: "mistral-foreign-history",
    model: mistral({ input: ["text"] }),
    context: {
      systemPrompt: "Use tools.",
      tools: [bashTool],
      messages: [
        user([{ type: "image", data: pixel, mimeType: "image/png" }]),
        assistant({ api: "openai-responses", provider: "openai", id: "gpt-5" }, [
          { type: "thinking", thinking: "hidden", thinkingSignature: "{}" },
          { type: "toolCall", id: "call_ab|fc_01", name: "bash", arguments: { command: "ls" } },
          { type: "toolCall", id: "call-12345", name: "bash", arguments: { command: "pwd" } },
        ]),
        toolResult("call_ab|fc_01", "bash", [
          { type: "text", text: "a.ts" },
          { type: "image", data: pixel, mimeType: "image/png" },
        ]),
        toolResult("call-12345", "bash", [{ type: "text", text: " " }]),
        { role: "system", content: "Be brief.", sections: { memory: "Likes tea." }, timestamp: 5 },
        user("Go on.", 6),
      ],
    },
    options: { ...key, toolChoice: "none" },
    response: hello,
  },
  {
    name: "mistral-mid-conversation-system",
    model: mistral({ compat: { supportsMidConvoSystemMessages: true } }),
    context: {
      systemPrompt: "Be Aiden.",
      messages: [
        user("One."),
        assistant(mistral(), [{ type: "text", text: "Two." }]),
        { role: "system", content: "", sections: { memory: "Likes tea.", rules: null }, timestamp: 5 },
        user("Three.", 6),
      ],
    },
    options: key,
    response: hello,
  },
  {
    name: "mistral-reasoning-effort",
    model: effortModel,
    context: { messages: [user("2+2?")] },
    options: { ...key, reasoning: "low" },
    response: { body: sse([delta({ content: "4" }), finish("model_length"), "[DONE]"]) },
  },
  {
    name: "mistral-reasoning-off",
    model: effortModel,
    context: { messages: [user("2+2?")] },
    options: key,
    response: hello,
  },
  {
    name: "mistral-prompt-mode",
    model: mistral({ id: "magistral-medium-latest", name: "Magistral Medium", reasoning: true }),
    context: { messages: [user("2+2?")] },
    options: { ...key, reasoning: "high", sessionId: "session-1", headers: { "X-Affinity": "mine" } },
    response: hello,
  },
  {
    name: "mistral-stopped",
    model: mistral(),
    context: { messages: [user("Hi")] },
    options: key,
    response: { body: sse([delta({ content: "I" }), finish("error"), "[DONE]"]) },
  },
  {
    name: "mistral-cut-off",
    model: mistral(),
    context: { messages: [user("Hi")] },
    options: key,
    response: { body: sse([delta({ content: "I" })]) },
  },
  {
    name: "mistral-invalid-event",
    model: mistral(),
    context: { messages: [user("Hi")] },
    options: key,
    response: { body: sse([delta({ content: "I" }), { object: "error", message: "overloaded" }]) },
  },
  {
    name: "mistral-http-401",
    model: mistral(),
    context: { messages: [user("Hi")] },
    options: key,
    response: { status: 401, statusText: "Unauthorized", contentType: "application/json", body: ' {"detail":"Unauthorized"}\n' },
  },
  {
    name: "mistral-http-503-empty",
    model: mistral(),
    context: { messages: [user("Hi")] },
    options: key,
    response: { status: 503, statusText: "Service Unavailable" },
  },
  { name: "mistral-no-key", model: mistral(), context: { messages: [user("Hi")] } },
];

export const azureCases = [];
export const vertexCases = [];
