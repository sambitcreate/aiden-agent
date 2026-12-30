// The Amazon Bedrock cases of `cloud-golden.mjs`, and the AWS binary event stream they answer with.

import { assistant, bashTool, pixel, readTool, toolResult } from "./cloud-fetch-cases.mjs";

const user = (content, timestamp = 1) => ({ role: "user", content, timestamp });

// ---------------------------------------------------------------------------------------------
// `application/vnd.amazon.eventstream`

const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1;
  return c >>> 0;
});
const crc32 = (bytes) => {
  let crc = 0xffffffff;
  for (const byte of bytes) crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
};
const u32 = (value) => {
  const bytes = Buffer.alloc(4);
  bytes.writeUInt32BE(value);
  return bytes;
};

/** One message: string headers (type 7) and a payload, with both checksums. */
export function frame(headers, payload) {
  const parts = [];
  for (const [name, value] of Object.entries(headers)) {
    const [key, text] = [Buffer.from(name), Buffer.from(value)];
    const size = Buffer.alloc(2);
    size.writeUInt16BE(text.length);
    parts.push(Buffer.from([key.length]), key, Buffer.from([7]), size, text);
  }
  const head = Buffer.concat(parts);
  const body = Buffer.from(typeof payload === "string" ? payload : JSON.stringify(payload));
  const prelude = Buffer.concat([u32(16 + head.length + body.length), u32(head.length)]);
  const checked = Buffer.concat([prelude, u32(crc32(prelude)), head, body]);
  return Buffer.concat([checked, u32(crc32(checked))]);
}
const event = (type, payload) =>
  frame({ ":event-type": type, ":content-type": "application/json", ":message-type": "event" }, payload);
const exception = (type, payload) =>
  frame({ ":exception-type": type, ":content-type": "application/json", ":message-type": "exception" }, payload);

const started = event("messageStart", { role: "assistant" });
const text = (index, value) => event("contentBlockDelta", { contentBlockIndex: index, delta: { text: value } });
const reasoning = (index, content) =>
  event("contentBlockDelta", { contentBlockIndex: index, delta: { reasoningContent: content } });
const toolStart = (index, toolUseId, name) =>
  event("contentBlockStart", { contentBlockIndex: index, start: { toolUse: { toolUseId, name } } });
const toolInput = (index, input) =>
  event("contentBlockDelta", { contentBlockIndex: index, delta: { toolUse: { input } } });
const stop = (index) => event("contentBlockStop", { contentBlockIndex: index });
const ended = (stopReason) => event("messageStop", { stopReason });
const metadata = (usage) => event("metadata", { usage, metrics: { latencyMs: 300 } });
const counted = metadata({ inputTokens: 20, outputTokens: 7, totalTokens: 27 });

const answer = (...frames) => ({
  body: Buffer.concat(frames),
  chunkSize: 97,
  headers: { "x-amzn-requestid": "request-1" },
});
const hello = answer(started, text(0, "Hel"), text(0, "lo ✓"), stop(0), ended("end_turn"), counted);

// ---------------------------------------------------------------------------------------------
// Requests

const bedrock = (id, name, extra = {}) => ({
  id,
  name,
  api: "bedrock-converse-stream",
  provider: "amazon-bedrock",
  // The generator sends to its own server: only the path is recorded.
  baseUrl: "https://bedrock.offline.invalid",
  reasoning: true,
  input: ["text", "image"],
  cost: { input: 5, output: 25, cacheRead: 0.5, cacheWrite: 6.25 },
  contextWindow: 1000000,
  maxTokens: 128000,
  compat: { supportsStrictMode: true },
  ...extra,
});
const opus = bedrock("us.anthropic.claude-opus-5-5", "Claude Opus 5.5 (US)", {
  thinkingLevelMap: { xhigh: "xhigh", max: "max" },
});
const sonnet = bedrock("anthropic.claude-sonnet-4-5-20250929-v1:0", "Claude Sonnet 4.5", {
  contextWindow: 200000,
  maxTokens: 64000,
  cost: { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3.75 },
});
const nova = bedrock("amazon.nova-2-lite-v1:0", "Nova 2 Lite", { compat: undefined, maxTokens: 65535 });
const kimi = bedrock("global.moonshotai.kimi-k3.1", "Kimi K3.1 Pro Highspeed (Global)", {
  thinkingLevelMap: { off: "none", minimal: null, low: "low", medium: "medium", high: "high" },
  compat: { supportsStrictMode: true, supportsReasoningReplay: false },
});
const gpt = bedrock("us.openai.gpt-6.2-sol", "GPT-6.2 Sol (US)", { thinkingLevelMap: { off: "none", max: "max" } });
const gptOss = bedrock("openai.gpt-oss-120b-1:0", "gpt-oss-120b", { input: ["text"], maxTokens: 16384 });

const http1 = { AWS_BEDROCK_FORCE_HTTP1: "1" };
const key = { apiKey: "bedrock-key" };
const keys = { AWS_ACCESS_KEY_ID: "AKIDEXAMPLE", AWS_SECRET_ACCESS_KEY: "example-secret", AWS_REGION: "eu-west-1" };
const plain = { systemPrompt: "Be brief.", messages: [user("Hello")] };
const simple = (name, model, options = {}, extra = {}) => ({
  name,
  model,
  context: plain,
  options: { ...key, ...options },
  ambient: http1,
  response: hello,
  ...extra,
});
const history = (model) => ({
  systemPrompt: "Be brief.",
  tools: [readTool, bashTool],
  messages: [
    user([{ type: "text", text: "Read a.txt" }, { type: "image", data: pixel, mimeType: "image/png" }]),
    assistant(model, [
      { type: "thinking", thinking: "I should read it.", thinkingSignature: "sig-1" },
      { type: "thinking", thinking: "No signature." },
      { type: "text", text: "Reading." },
      { type: "text", text: "  " },
      { type: "toolCall", id: "call|1", name: "read_file", arguments: { path: "a.txt", nested: { "": 1, keep: [{ "": 2, x: 3 }] } } },
      { type: "toolCall", id: "call_2", name: "bash", arguments: {} },
    ]),
    toolResult("call|1", "read_file", [{ type: "text", text: "alpha" }, { type: "image", data: pixel, mimeType: "image/png" }]),
    toolResult("call_2", "bash", [{ type: "text", text: "failed" }, { type: "image", data: pixel, mimeType: "image/webp" }], true, 4),
    user("  ", 5),
    assistant(model, [{ type: "text", text: "Done." }], { timestamp: 6 }),
    user("Again.", 7),
  ],
});
const failure = (name, status, body, headers = {}, contentType = "application/json") =>
  simple(name, opus, {}, { response: { status, body, contentType, headers } });

export const bedrockCases = [
  simple("bedrock-text", opus),
  simple("bedrock-long-cache", opus, { cacheRetention: "long", maxTokens: 4096, temperature: 0.5 }),
  simple("bedrock-no-cache", opus, { cacheRetention: "none" }),
  {
    ...simple("bedrock-history", opus, { toolChoice: "any", reasoning: "high" }),
    context: history(opus),
    response: answer(
      started,
      reasoning(0, { text: "Let me " }),
      reasoning(0, { text: "look." }),
      reasoning(0, { signature: "sig-" }),
      reasoning(0, { signature: "2" }),
      stop(0),
      text(1, "Looking."),
      stop(1),
      toolStart(2, "tooluse_1", "read_file"),
      toolInput(2, '{"path":"b'),
      toolInput(2, '.txt","limit":2}'),
      stop(2),
      toolStart(3, "tooluse_2", "bash"),
      stop(3),
      ended("tool_use"),
      metadata({
        inputTokens: 40,
        outputTokens: 30,
        totalTokens: 1370,
        cacheReadInputTokens: 1000,
        cacheWriteInputTokens: 300,
        cacheDetails: [{ ttl: "5m", inputTokens: 100 }, { ttl: "1h", inputTokens: 200 }],
      }),
    ),
  },
  { ...simple("bedrock-foreign-history", nova, { toolChoice: "auto" }), context: history(opus) },
  simple("bedrock-adaptive-xhigh", opus, { reasoning: "xhigh" }),
  simple("bedrock-adaptive-low", opus, { reasoning: "minimal" }),
  simple("bedrock-budget", sonnet, { reasoning: "medium" }),
  simple("bedrock-budget-small", sonnet, { reasoning: "max", maxTokens: 2000 }),
  simple("bedrock-nova", nova, { reasoning: "high" }),
  simple("bedrock-kimi-off", kimi),
  simple("bedrock-kimi-high", kimi, { reasoning: "high" }),
  { ...simple("bedrock-kimi-replay", kimi, { reasoning: "low" }), context: history(kimi) },
  {
    ...simple("bedrock-gpt-redacted", gpt, { reasoning: "minimal" }),
    context: {
      messages: [
        user("Hi"),
        assistant(gpt, [
          { type: "thinking", thinking: "[Reasoning redacted]", thinkingSignature: "b3BhcXVl", redacted: true },
          { type: "thinking", thinking: "[Reasoning redacted]", thinkingSignature: "not base64!", redacted: true },
          { type: "thinking", thinking: "Plain.", thinkingSignature: "sig" },
          { type: "text", text: "Hello." },
        ]),
        user("More", 3),
      ],
    },
    response: answer(
      started,
      reasoning(0, { redactedContent: Buffer.from("part one ").toString("base64") }),
      reasoning(0, { redactedContent: Buffer.from("part two").toString("base64") }),
      stop(0),
      text(1, "Yes."),
      ended("max_tokens"),
      counted,
    ),
  },
  simple("bedrock-gpt-oss", gptOss, { reasoning: "xhigh" }),
  simple("bedrock-govcloud", { ...opus, id: "us-gov.anthropic.claude-opus-5-5" }, { reasoning: "medium" }),
  simple(
    "bedrock-application-profile",
    { ...nova, id: "arn:aws:bedrock:ap-south-1:123456789012:application-inference-profile/a1b2", name: "Team model" },
    {},
    { ambient: { ...http1, AWS_BEDROCK_FORCE_CACHE: "1" } },
  ),
  simple("bedrock-headers", opus, {
    headers: { "X-Team": "docs", Authorization: "no", "X-Amz-Date": "no", Host: "no", "x-null": null },
  }),
  simple("bedrock-keys", opus, { apiKey: undefined }, { ambient: { ...http1, ...keys, AWS_SESSION_TOKEN: "session" } }),
  simple("bedrock-stored-token", opus, { apiKey: undefined }, { env: { AWS_BEARER_TOKEN_BEDROCK: "stored-token" } }),
  simple("bedrock-skip-auth", opus, {}, { ambient: { ...http1, AWS_BEDROCK_SKIP_AUTH: "1" } }),
  simple("bedrock-unstopped-blocks", opus, {}, { response: answer(started, text(0, "Hi"), ended("stop_sequence")) }),
  simple("bedrock-stopped", opus, {}, {
    response: answer(started, text(0, "I"), stop(0), ended("guardrail_intervened"), counted),
  }),
  simple("bedrock-cut-off", opus, {}, { response: answer(started, text(0, "Hi")) }),
  simple("bedrock-truncated-frame", opus, {}, {
    response: { body: Buffer.concat([started, text(0, "Hi").subarray(0, 40)]), headers: { "x-amzn-requestid": "request-2" } },
  }),
  simple("bedrock-user-start", opus, {}, { response: answer(event("messageStart", { role: "user" })) }),
  simple("bedrock-unknown-event", opus, {}, {
    response: answer(started, event("somethingNew", { a: 1 }), text(0, "Hi"), stop(0), ended("end_turn")),
  }),
  simple("bedrock-throttled-midway", opus, {}, {
    response: answer(started, text(0, "Hi"), exception("throttlingException", { message: "Too many tokens" })),
  }),
  simple("bedrock-stream-error-midway", opus, {}, {
    response: answer(
      started,
      exception("modelStreamErrorException", { message: "Broke", originalStatusCode: 500, originalMessage: "x" }),
    ),
  }),
  simple("bedrock-unknown-exception", opus, {}, {
    response: answer(started, exception("somethingNewException", { message: "New" })),
  }),
  simple("bedrock-unmodeled-error", opus, {}, {
    response: answer(
      started,
      frame({ ":message-type": "error", ":error-code": "InternalFailure", ":error-message": "It broke" }, ""),
    ),
  }),
  failure("bedrock-http-400", 400, JSON.stringify({ message: "Input is too long." }), {
    "x-amzn-errortype": "ValidationException:http://internal.amazon.com/",
    "x-amzn-requestid": "request-3",
  }),
  failure("bedrock-http-403-type-in-body", 403, JSON.stringify({ __type: "com.amazon#AccessDeniedException", Message: "No." })),
  failure("bedrock-http-403-gateway", 403, "<html>Blocked</html>", {}, "text/html"),
  failure("bedrock-http-404-unmodeled", 404, JSON.stringify({ message: "What?" }), { "x-amzn-errortype": "UnknownOperationException" }),
  failure("bedrock-http-400-empty", 400, ""),
  failure("bedrock-http-400-retention", 400, JSON.stringify({ message: "data retention mode 'default' is not available for this model" }), {
    "x-amzn-errortype": "ValidationException",
  }),
];

/** Messages for the frame reader alone: every type a header value can have. */
export const awsEventStream = () => {
  const bytes = (...values) => Buffer.from(values);
  const name = (text) => Buffer.concat([bytes(text.length), Buffer.from(text)]);
  const headers = Buffer.concat([
    name("yes"), bytes(0),
    name("no"), bytes(1),
    name("byte"), bytes(2, 7),
    name("short"), bytes(3, 0, 7),
    name("integer"), bytes(4, 0, 0, 0, 7),
    name("long"), bytes(5, 0, 0, 0, 0, 0, 0, 0, 7),
    name("binary"), bytes(6, 0, 2, 1, 2),
    name("timestamp"), bytes(8, 0, 0, 0, 0, 0, 0, 0, 7),
    name("uuid"), bytes(9, ...Array(16).fill(5)),
    name(":event-type"), bytes(7, 0, 4), Buffer.from("last"),
    name(":message-type"), bytes(7, 0, 5), Buffer.from("event"),
  ]);
  const body = Buffer.from("{}");
  const prelude = Buffer.concat([u32(16 + headers.length + body.length), u32(headers.length)]);
  const checked = Buffer.concat([prelude, u32(crc32(prelude)), headers, body]);
  return { everyHeaderType: Buffer.concat([checked, u32(crc32(checked))]).toString("base64") };
};

// ---------------------------------------------------------------------------------------------
// Where a request goes, and what signs it

const at = (region, extra = {}) => ({ ...opus, baseUrl: `https://bedrock-runtime.${region}.amazonaws.com`, ...extra });
const profileFile = "[default]\nregion = sa-east-1\n[profile work]\nregion = eu-north-1\n";
export const targetCases = [
  { name: "catalog", model: at("us-east-1") },
  { name: "catalog-eu", model: at("eu-central-1") },
  { name: "region-env", model: at("us-east-1"), ambient: { AWS_REGION: "ap-southeast-2", AWS_DEFAULT_REGION: "x" } },
  { name: "default-region-env", model: at("us-east-1"), ambient: { AWS_DEFAULT_REGION: "ca-central-1" } },
  { name: "stored-region", model: at("us-east-1"), env: { AWS_REGION: "eu-west-3" }, ambient: { AWS_REGION: "x" } },
  { name: "china", model: at("us-east-1"), ambient: { AWS_REGION: "cn-north-1" } },
  { name: "govcloud", model: at("us-east-1"), ambient: { AWS_REGION: "us-gov-west-1" } },
  { name: "custom-endpoint", model: { ...opus, baseUrl: "https://vpce-1.example.test/base/" } },
  { name: "custom-endpoint-region", model: { ...opus, baseUrl: "https://vpce-1.example.test" }, ambient: { AWS_REGION: "eu-west-1" } },
  { name: "arn", model: at("us-east-1", { id: "arn:aws:bedrock:ap-south-1:123456789012:inference-profile/x" }), ambient: { AWS_REGION: "eu-west-1" } },
  { name: "arn-catalog", model: at("us-east-1", { id: "arn:aws:bedrock:ap-south-1:123456789012:inference-profile/x" }) },
  { name: "ambient-profile", model: at("us-east-1"), ambient: { AWS_PROFILE: "work" }, config: profileFile },
  { name: "ambient-profile-without-region", model: at("us-east-1"), ambient: { AWS_PROFILE: "other" }, config: profileFile },
  { name: "stored-profile", model: at("us-east-1"), env: { AWS_PROFILE: "work" }, config: profileFile },
  { name: "stored-profile-region", model: at("us-east-1"), env: { AWS_PROFILE: "work", AWS_REGION: "eu-west-1" }, config: profileFile },
  { name: "ambient-and-stored-profile", model: at("us-east-1"), env: { AWS_PROFILE: "default" }, ambient: { AWS_PROFILE: "work" }, config: profileFile },
];
