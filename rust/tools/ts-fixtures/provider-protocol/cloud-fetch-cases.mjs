// The Mistral, Azure OpenAI, Vertex and Cloudflare cases of `cloud-golden.mjs`.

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

// ---------------------------------------------------------------------------------------------
// Azure OpenAI

const azure = (extra = {}) => ({
  id: "gpt-5.4",
  name: "GPT-5.4",
  api: "azure-openai-responses",
  provider: "azure",
  baseUrl: "",
  reasoning: true,
  input: ["text", "image"],
  cost: { input: 2, output: 8, cacheRead: 0.5, cacheWrite: 0 },
  contextWindow: 400000,
  maxTokens: 128000,
  compat: { supportsOpenAIGrammarTools: true },
  ...extra,
});
const azureChat = {
  ...azure({ id: "deepseek-v4-pro", name: "DeepSeek V4 Pro", api: "openai-completions" }),
  compat: { supportsStrictMode: true, requiresReasoningContentOnAssistantMessages: true, thinkingFormat: "openai" },
};
const azureKey = { apiKey: "azure-key" };
const resource = { AZURE_OPENAI_RESOURCE_NAME: "contoso" };
const message = { type: "message", id: "msg_1", role: "assistant", status: "in_progress", content: [] };
const answered = (extra = {}) => ({
  type: "response.completed",
  response: {
    id: "resp_1",
    status: "completed",
    output: [],
    usage: { input_tokens: 12, output_tokens: 3, total_tokens: 15, input_tokens_details: { cached_tokens: 4 } },
    ...extra,
  },
});
const said = [
  { type: "response.created", response: { id: "resp_1", status: "in_progress" } },
  { type: "response.output_item.added", output_index: 0, item: message },
  { type: "response.content_part.added", output_index: 0, content_index: 0, item_id: "msg_1", part: { type: "output_text", text: "" } },
  { type: "response.output_text.delta", output_index: 0, content_index: 0, item_id: "msg_1", delta: "Hi" },
  {
    type: "response.output_item.done",
    output_index: 0,
    item: { ...message, status: "completed", content: [{ type: "output_text", text: "Hi" }] },
  },
];
const azureHello = { body: sse([...said, answered()]) };

export const azureCases = [
  {
    name: "azure-text",
    model: azure(),
    context: { systemPrompt: "Be brief.", messages: [user("Hi")], tools: [readTool, bashTool] },
    options: { ...azureKey, sessionId: "session-1", maxTokens: 4096, headers: { "X-Team": "docs" } },
    env: resource,
    response: azureHello,
  },
  {
    // The address of the Azure portal, an own version and a deployment with a name of its own. The
    // name of the session goes along whatever the cache is told to do.
    name: "azure-own-endpoint",
    model: azure({ compat: { supportsExplicitPromptCacheMode: true, supportsMidConvoEffort: true } }),
    context: { messages: [user("Hi")] },
    options: { ...azureKey, sessionId: "session-1", cacheRetention: "none", temperature: 0.5 },
    env: { AZURE_OPENAI_DEPLOYMENT_NAME_MAP: "gpt-5=five, gpt-5.4 = team-gpt ,broken" },
    ambient: {
      AZURE_OPENAI_BASE_URL: " https://contoso.openai.azure.com/openai/v1/responses?x=1 ",
      AZURE_OPENAI_API_VERSION: "2026-01-01-preview",
      AZURE_OPENAI_RESOURCE_NAME: "ignored",
    },
    response: azureHello,
  },
  {
    name: "azure-proxy-endpoint",
    model: azure({ reasoning: false }),
    context: { messages: [user("Hi")] },
    options: { ...azureKey, cacheRetention: "long", sessionId: "session-1" },
    env: { AZURE_OPENAI_BASE_URL: "https://offline.invalid/azure/" },
    response: azureHello,
  },
  {
    name: "azure-reasoning",
    model: azure({ thinkingLevelMap: { xhigh: "xhigh" } }),
    context: {
      messages: [
        user("Read a.txt"),
        assistant(azure(), [
          { type: "thinking", thinking: "Look.", thinkingSignature: '{"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"abc"}' },
          { type: "toolCall", id: "call_1|fc_1", name: "read_file", arguments: { path: "a.txt" } },
        ]),
        toolResult("call_1|fc_1", "read_file", [{ type: "text", text: "body" }]),
        assistant({ api: "openai-responses", provider: "openai", id: "gpt-5" }, [
          { type: "toolCall", id: "call_2|item/other", name: "bash", arguments: { command: "ls" } },
        ]),
        toolResult("call_2|item/other", "bash", [{ type: "text", text: "gone" }], true),
      ],
      tools: [readTool],
    },
    options: { ...azureKey, reasoning: "xhigh", toolChoice: "required" },
    env: resource,
    response: {
      body: sse([
        { type: "response.output_item.added", output_index: 0, item: { type: "function_call", id: "fc_2", call_id: "call_3", name: "read_file", arguments: "" } },
        { type: "response.function_call_arguments.delta", output_index: 0, item_id: "fc_2", delta: '{"path":"b.txt"}' },
        {
          type: "response.output_item.done",
          output_index: 0,
          item: { type: "function_call", id: "fc_2", call_id: "call_3", name: "read_file", arguments: '{"path":"b.txt"}', status: "completed" },
        },
        answered(),
      ]),
    },
  },
  {
    name: "azure-no-off",
    model: azure({ thinkingLevelMap: { off: null } }),
    context: { messages: [user("Hi")] },
    options: azureKey,
    env: resource,
    response: { body: sse([...said, answered({ status: "incomplete", incomplete_details: { reason: "max_output_tokens" } })]) },
  },
  {
    name: "azure-http-401",
    model: azure(),
    context: { messages: [user("Hi")] },
    options: azureKey,
    env: resource,
    response: {
      status: 401,
      statusText: "Unauthorized",
      contentType: "application/json",
      body: '{"error":{"code":"401","message":"Access denied due to invalid subscription key."}}',
    },
  },
  {
    name: "azure-http-404",
    model: azure(),
    context: { messages: [user("Hi")] },
    options: azureKey,
    env: resource,
    response: { status: 404, statusText: "Not Found", contentType: "text/plain", body: "Resource not found" },
  },
  {
    name: "azure-failed",
    model: azure(),
    context: { messages: [user("Hi")] },
    options: azureKey,
    env: resource,
    response: { body: sse([{ type: "response.failed", response: { id: "resp_1", status: "failed", error: { code: "server_error", message: "Try again" } } }]) },
  },
  {
    name: "azure-cut-off",
    model: azure(),
    context: { messages: [user("Hi")] },
    options: azureKey,
    env: resource,
    response: { body: sse(said) },
  },
  { name: "azure-no-endpoint", model: azure(), context: { messages: [user("Hi")] }, options: azureKey },
  {
    name: "azure-bad-endpoint",
    model: azure(),
    context: { messages: [user("Hi")] },
    options: azureKey,
    env: { AZURE_OPENAI_BASE_URL: "contoso" },
  },
  { name: "azure-no-key", model: azure(), context: { messages: [user("Hi")] }, env: resource },
  {
    name: "azure-chat",
    model: azureChat,
    context: { messages: [user("Hi")], tools: [readTool] },
    options: { ...azureKey, reasoning: "high" },
    env: { ...resource, AZURE_OPENAI_DEPLOYMENT_NAME_MAP: "deepseek-v4-pro=team-deepseek" },
    response: {
      body: sse([
        { id: "c-1", object: "chat.completion.chunk", model: "deepseek-v4-pro", choices: [{ index: 0, delta: { role: "assistant", content: "Hi" }, finish_reason: null }] },
        { id: "c-1", object: "chat.completion.chunk", model: "deepseek-v4-pro", choices: [{ index: 0, delta: {}, finish_reason: "stop" }] },
        "[DONE]",
      ]),
    },
  },
  { name: "azure-chat-no-endpoint", model: azureChat, context: { messages: [user("Hi")] }, options: azureKey },
];

// ---------------------------------------------------------------------------------------------
// Google Vertex AI

/** Made for this fixture: no service knows this key. */
const fixtureKey = [
  `-----BEGIN ${"PRIVATE"} KEY-----`,
  "MIIEvwIBADANBgkqhkiG9w0BAQEFAASCBKkwggSlAgEAAoIBAQDDD61mZxAaaWVq",
  "VbHKwtMUeirxfIwcO+/+5by83iiZxs1/t29kxiSiKAA0VqgySg8GgprWVNxLp2GX",
  "jdKalVK75PIUsdg4bQCO51vScyR5wxLQPCOVL6fwzHF/5lvckj6RtylKswtSUBA4",
  "Ar9U2J4ck2sHYCi21qgDJ/XVO7vN6rxgAjluWLgAs/zhBuVVRAvkW/OELT9KBfQz",
  "CQ/SszEWY8j1fORiCOvAwxRFtWdloOkM2VeVvFt7CusR4TbL7yImFT8z8yzY02Nb",
  "Lk0DBhMNYGtg1lif+cJdLanhJ0Cf6wYBjagJYcp2Mg9Vwad97dhUbyptAA4RZ6qX",
  "TX792UX7AgMBAAECggEAFQ5jrvqwI9G9x1lBzHv0cjDv4sqJi2Cy+waMtayboGHz",
  "+/Xuueeju7dqsjuqg2c4MQE3OqzFbQs//y6pjdNRr4O62B4Mk6a8mTCDWnfgd55l",
  "sQHU631N+THwjJhu0SQeSfeGJxClx7hpz8oIIl4Rz07gjlbEflw0ncaaBG8iykr8",
  "zCxucSzePLRk5k+Xup9PYpqB2Sgl6ciwiywuGOcljXTR6ds1ceiBb1WOfosa3Nvw",
  "QyuAGbUb9XTKGMh8fN1gNxMp8dMlPBEqtednVLd5qNEFpBCnWcVOhoiaZ0UnjtkB",
  "4v2mOjhHcMO+wQCdFc4LIOUXScmSQysUw8t4SEL1mQKBgQDoFUQK46wQI6Sittfq",
  "H3TtrOxxjRVcTxYH1btKqhCA6KlYZqXMmax/fky/uLwgpjO0GgPEY9r+1Efeki89",
  "o614XfbDeGn7cqMq7xIqbXyJmIkSE3L8UKmwpuKXbH7Sy6r7EWspCIrCMajDWfSn",
  "XCaMSAOlyx8FLsxK7CsKXm5xkwKBgQDXKbbwu0wvqwcUccdFGEeU+62DwCBeqt8M",
  "ctg6LqbVSLESd5qrQXXU02OAYwMatdgrTQ4pG2/uEE7xcmltkvBLoHH25J9IVWbH",
  "gBlEk6me3j7OmNgQgJMhOUPRqzBHU6jm82iG3EYCh9YMGxaw1SY790d87dbUEAbC",
  "THsXU3i6+QKBgQCYwWaHxFL8THmQn8h90TalOaxnEPV+TI+zmHouKsGyF3FfPjDi",
  "+kMPp5Hcnzs0QjDF2lmgahk6oX6sgIuXhqQnFbHV9uvLFSlQmQrb4jSWXE/cFfEZ",
  "If6Ox0ldYYwYMvXXSx+9YmHyb70k15Cwl3bH3p6IAanpP2Q37DpoGL+ZAQKBgQCv",
  "v+cqpBMLLMxPqtB2Y+q0iw+kep72NOSUqopsnAayWPoqd3/jO0kgWrr/9+BlRPwa",
  "Aor6kOrQromNN0NeuZOGcrwkS4K/9uJJOx1ooqT+m9L5tmdms1961+fJr+dzm6Zv",
  "X4uV/P9CuenhYY8bSkA84zOFnFDKT3z14Lr6xrfrIQKBgQC5B5E6IAp5Gf3AVXV+",
  "XS1WY1ybv65kEq7dgxssrURF2m5CJbxv0VMOQPlDaIZ4EmCUcYSB8KUrQkyd+eko",
  "wmLikRgvRg9yaxwNwZXEW69E9JMq+UsBx3+X5Y/mu21FrRrKP8IW1781SDpMj4SF",
  "O8NceOYHFhHP7N6hNJ3Eg58LVg==",
  `-----END ${"PRIVATE"} KEY-----`,
  "",
].join("\n");
const vertex = (extra = {}) => ({
  id: "gemini-3-flash-preview",
  name: "Gemini 3 Flash Preview",
  api: "google-vertex",
  provider: "google-vertex",
  baseUrl: "https://{location}-aiplatform.googleapis.com",
  reasoning: true,
  input: ["text", "image"],
  cost: { input: 0.5, output: 3, cacheRead: 0.05, cacheWrite: 0 },
  contextWindow: 1048576,
  maxTokens: 65536,
  thinkingLevelMap: { off: null, minimal: "minimal", low: "low", medium: "medium", high: "high", xhigh: null, max: null },
  ...extra,
});
const part = (parts, extra = {}) => ({ candidates: [{ content: { parts, role: "model" }, index: 0, ...extra }], responseId: "r-1" });
const vertexHello = {
  body: sse([
    part([{ text: "Hel" }]),
    {
      ...part([{ text: "lo" }], { finishReason: "STOP" }),
      usageMetadata: { promptTokenCount: 5, candidatesTokenCount: 2, totalTokenCount: 7 },
    },
  ]),
};
const place = { GOOGLE_CLOUD_PROJECT: "my-project", GOOGLE_CLOUD_LOCATION: "europe-west4" };
const wellKnown = ".config/gcloud/application_default_credentials.json";
const person = {
  type: "authorized_user",
  client_id: "client-1",
  client_secret: "client secret",
  refresh_token: "refresh/1",
  quota_project_id: "billing-project",
};
const robot = {
  type: "service_account",
  project_id: "robots",
  private_key_id: "key-1",
  private_key: fixtureKey,
  client_email: "robot@robots.iam.gserviceaccount.com",
  client_id: "1",
  token_uri: "https://offline.invalid/ignored",
};
const token = { access_token: "google-token", expires_in: 3599, token_type: "Bearer" };

export const vertexCases = [
  {
    name: "vertex-api-key",
    model: vertex(),
    context: { systemPrompt: "Be brief.", messages: [user("Hi")], tools: [readTool] },
    options: { apiKey: " vertex-key ", reasoning: "high", maxTokens: 2048, headers: { "X-Team": "docs" } },
    env: place,
    response: vertexHello,
  },
  {
    name: "vertex-person",
    model: vertex(),
    context: { messages: [user("Hi")] },
    options: { apiKey: "<authenticated>" },
    ambient: { GCLOUD_PROJECT: "old-name", GOOGLE_CLOUD_LOCATION: "europe-west4" },
    files: { [wellKnown]: person },
    tokenReplies: [token],
    response: vertexHello,
  },
  {
    name: "vertex-service-account",
    model: vertex({ id: "gemini-2.5-pro", thinkingLevelMap: undefined }),
    context: { messages: [user("Hi")] },
    options: { reasoning: "medium" },
    env: { ...place, GOOGLE_CLOUD_LOCATION: "global", GOOGLE_APPLICATION_CREDENTIALS: "{HOME}/robot.json" },
    files: { "robot.json": robot, [wellKnown]: person },
    tokenReplies: [token],
    response: vertexHello,
  },
  {
    name: "vertex-impersonated",
    model: vertex(),
    context: { messages: [user("Hi")] },
    env: { ...place, GOOGLE_CLOUD_LOCATION: "eu" },
    files: {
      [wellKnown]: {
        type: "impersonated_service_account",
        delegates: ["first@robots.iam.gserviceaccount.com"],
        service_account_impersonation_url:
          "https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/robot@robots.iam.gserviceaccount.com:generateAccessToken",
        source_credentials: person,
      },
    },
    tokenReplies: [token, { accessToken: "robot-token", expireTime: "2026-01-01T01:00:00Z" }],
    response: vertexHello,
  },
  {
    name: "vertex-own-address",
    model: vertex({ baseUrl: "https://offline.invalid/gateway/" }),
    context: { messages: [user("Hi")] },
    options: { apiKey: "vertex-key" },
    response: vertexHello,
  },
  {
    name: "vertex-own-address-and-version",
    model: vertex({ baseUrl: "https://offline.invalid/v1beta1/gateway", id: "meta/llama-5" }),
    context: { messages: [user("Hi")] },
    env: place,
    files: { [wellKnown]: person },
    tokenReplies: [token],
    response: vertexHello,
  },
  {
    name: "vertex-blocked",
    model: vertex(),
    context: { messages: [user("Hi")] },
    options: { apiKey: "vertex-key" },
    response: { body: sse([{ promptFeedback: { blockReason: "SAFETY" } }]) },
  },
  {
    name: "vertex-cut-off",
    model: vertex(),
    context: { messages: [user("Hi")] },
    options: { apiKey: "vertex-key" },
    response: { body: sse([part([{ text: "Hel" }])]) },
  },
  {
    name: "vertex-http-403",
    model: vertex(),
    context: { messages: [user("Hi")] },
    options: { apiKey: "vertex-key" },
    response: {
      status: 403,
      statusText: "Forbidden",
      contentType: "application/json",
      body: '{"error":{"code":403,"message":"Vertex AI API has not been used in project 1 before.","status":"PERMISSION_DENIED"}}',
    },
  },
  {
    name: "vertex-no-project",
    model: vertex(),
    context: { messages: [user("Hi")] },
    env: { GOOGLE_CLOUD_LOCATION: "global" },
  },
  { name: "vertex-no-location", model: vertex(), context: { messages: [user("Hi")] }, env: { GOOGLE_CLOUD_PROJECT: "p" } },
];

// ---------------------------------------------------------------------------------------------
// Cloudflare: the other protocols, with a sign-in that fills in the address

const gateway = (path, extra) => ({
  ...azure({ provider: "cloudflare-ai-gateway", compat: { sendSessionAffinityHeaders: true } }),
  baseUrl: `https://gateway.ai.cloudflare.com/v1/{CLOUDFLARE_ACCOUNT_ID}/{CLOUDFLARE_GATEWAY_ID}/${path}`,
  ...extra,
});
const cloudflareKey = { type: "api_key", key: "cf-key", env: { CLOUDFLARE_ACCOUNT_ID: "acc", CLOUDFLARE_GATEWAY_ID: "gate" } };

export const cloudflareCases = [
  {
    name: "cloudflare-gateway-openai",
    model: gateway("openai", { api: "openai-responses" }),
    context: { messages: [user("Hi")] },
    options: { sessionId: "session-1", headers: { "X-Team": "docs" } },
    credential: cloudflareKey,
    ambient: { CLOUDFLARE_GATEWAY_ID: "ignored" },
    response: azureHello,
  },
  {
    // The key alone was stored: the environment has the rest.
    name: "cloudflare-gateway-anthropic",
    model: gateway("anthropic", { id: "claude-sonnet-5", api: "anthropic-messages", reasoning: false }),
    context: { messages: [user("Hi")] },
    credential: { type: "api_key", key: "cf-key" },
    ambient: { CLOUDFLARE_ACCOUNT_ID: "ambient-acc", CLOUDFLARE_GATEWAY_ID: "ambient-gate" },
    response: {
      body: [
        ["message_start", { type: "message_start", message: { id: "msg_1", type: "message", role: "assistant", content: [], model: "claude-sonnet-5", usage: { input_tokens: 3, output_tokens: 1 } } }],
        ["content_block_start", { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }],
        ["content_block_delta", { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "Hi" } }],
        ["content_block_stop", { type: "content_block_stop", index: 0 }],
        ["message_delta", { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 2 } }],
        ["message_stop", { type: "message_stop" }],
      ]
        .map(([event, data]) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)
        .join(""),
    },
  },
  {
    name: "cloudflare-gateway-compat",
    model: gateway("compat", { id: "workers-ai/@cf/zai-org/glm-5.3", api: "openai-completions" }),
    context: { messages: [user("Hi")] },
    options: { sessionId: "session-1" },
    credential: cloudflareKey,
    response: { body: sse([{ id: "c-1", object: "chat.completion.chunk", choices: [{ index: 0, delta: { content: "Hi" }, finish_reason: "stop" }] }, "[DONE]"]) },
  },
  {
    name: "cloudflare-workers",
    model: gateway("", {
      id: "@cf/zai-org/glm-5.3",
      api: "openai-completions",
      provider: "cloudflare-workers-ai",
      baseUrl: "https://api.cloudflare.com/client/v4/accounts/{CLOUDFLARE_ACCOUNT_ID}/ai/v1",
    }),
    context: { messages: [user("Hi")] },
    credential: { type: "api_key", key: "cf-key", env: { CLOUDFLARE_ACCOUNT_ID: "acc" } },
    response: { status: 401, statusText: "Unauthorized", contentType: "application/json", body: '{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}' },
  },
];
