// Byte goldens for the Rust pi-ai port's cloud providers: Mistral, Azure OpenAI, Google Vertex AI
// and Amazon Bedrock. Drives the real @earendil-works/pi-ai adapters through `streamSimple` and
// records the request (URL, headers, body text), the response chunks and every event at push time
// without `partial`.
//
// Mistral, Azure and Vertex go through `fetch`, which an in-process responder replaces. The AWS SDK
// has no fetch hook: Bedrock talks HTTP/1.1 to a server on 127.0.0.1 that answers with the AWS
// binary event stream. No other network, no real key, no AWS profile and no Google credential file:
// every variable the SDKs read is cleared, and HOME is an empty folder.
//
// Deterministic: Date.now() is fixed and response bodies are fixed. Dropped: `durationMs`, the
// SDKs' telemetry headers (`x-stainless-*`, `x-goog-api-client`, `amz-sdk-*`, `x-amz-user-agent`)
// and what a socket adds (`connection`, `content-length`, `transfer-encoding`).
//
// Usage:
//   node rust/tools/ts-fixtures/provider-protocol/cloud-golden.mjs [--pi-ai-root <checkout> --ts-commit <sha>]

import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";
import { pinnedPiRoot } from "../lib/preflight.mjs";
import { awsEventStream, bedrockCases } from "./cloud-bedrock-cases.mjs";
import { azureCases, mistralCases, vertexCases } from "./cloud-fetch-cases.mjs";

const NOW = 1_767_225_600_000;
const root = pinnedPiRoot(["openai", "@google/genai", "@aws-sdk/client-bedrock-runtime"]);
const dist = join(root, "node_modules", "@earendil-works", "pi-ai", "dist");
const load = (rel) => import(pathToFileURL(join(dist, rel)).href);
for (const key of Object.keys(process.env)) {
  if (/^(AWS|AZURE|CLOUDFLARE|GCLOUD|GOOGLE|MISTRAL|OPENAI|PI)_|^(ALL|HTTPS?|NO)_PROXY$/iu.test(key)) delete process.env[key];
}
const home = mkdtempSync(join(tmpdir(), "aiden-cloud-golden-"));
process.env.HOME = home;
process.env.AWS_EC2_METADATA_DISABLED = "true";

const { AssistantMessageEventStream } = await load("utils/event-stream.js");
const { normalizeContext } = await load("utils/transcript.js");
const apis = {
  "mistral-conversations": await load("api/mistral-conversations.js"),
  "azure-openai-responses": await load("api/azure-openai-responses.js"),
  "google-vertex": await load("api/google-vertex.js"),
  "bedrock-converse-stream": await load("api/bedrock-converse-stream.js"),
};
const piVersion = JSON.parse(readFileSync(join(dist, "..", "package.json"), "utf8")).version;
Date.now = () => NOW;

let recorded = [];
const originalPush = AssistantMessageEventStream.prototype.push;
AssistantMessageEventStream.prototype.push = function push(event) {
  const { partial: _partial, ...rest } = event;
  const snapshot = JSON.parse(JSON.stringify(rest));
  for (const key of ["message", "error"]) if (snapshot[key]) delete snapshot[key].durationMs;
  recorded.push(snapshot);
  return originalPush.call(this, event);
};

/** Split `bytes` into chunks of `size` so decoders see broken lines and UTF-8 sequences. */
function chunk(bytes, size) {
  const parts = [];
  for (let i = 0; i < bytes.length; i += size) parts.push(bytes.subarray(i, i + size));
  return parts;
}

const DROPPED = /^(x-stainless-.*|x-goog-api-client|amz-sdk-.*|x-amz-user-agent|connection|content-length|transfer-encoding|host)$/u;
function kept(headers) {
  const out = {};
  for (const [key, value] of headers) if (!DROPPED.test(key.toLowerCase())) out[key.toLowerCase()] = value;
  return out;
}

async function overFetch(testCase, chunks, drive) {
  const { response } = testCase;
  let request;
  const originalFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    const body = typeof init?.body === "string" ? init.body : null;
    request = { url: String(url), method: init?.method, headers: kept(new Headers(init?.headers ?? {})), body };
    const stream = new ReadableStream({
      start(controller) {
        for (const part of chunks) controller.enqueue(new Uint8Array(part));
        controller.close();
      },
    });
    return new Response(stream, {
      status: response.status ?? 200,
      statusText: response.statusText,
      headers: { "content-type": response.contentType ?? "text/event-stream" },
    });
  };
  try {
    await drive(testCase.model);
  } finally {
    globalThis.fetch = originalFetch;
  }
  return request;
}

async function overLoopback(testCase, chunks, drive) {
  const { response } = testCase;
  let request;
  const server = createServer(async (incoming, outgoing) => {
    const parts = [];
    for await (const part of incoming) parts.push(part);
    const headers = [];
    for (let i = 0; i < incoming.rawHeaders.length; i += 2) headers.push([incoming.rawHeaders[i], incoming.rawHeaders[i + 1]]);
    request = { url: incoming.url, method: incoming.method, headers: kept(headers), body: Buffer.concat(parts).toString("utf8") };
    outgoing.writeHead(response.status ?? 200, {
      "content-type": response.contentType ?? "application/vnd.amazon.eventstream",
      ...response.headers,
    });
    for (const part of chunks) outgoing.write(part);
    outgoing.end();
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  try {
    await drive({ ...testCase.model, baseUrl: `http://127.0.0.1:${server.address().port}` });
  } finally {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  }
  return request;
}

async function run(testCase) {
  const { name, model, context, options = {}, env = {}, ambient = {}, response = {} } = testCase;
  recorded = [];
  const body = Buffer.isBuffer(response.body) ? response.body : Buffer.from(response.body ?? "", "utf8");
  const chunks = chunk(body, response.chunkSize ?? 31);
  Object.assign(process.env, ambient);
  let thrown;
  const drive = async (target) => {
    try {
      const stream = apis[model.api].streamSimple(target, normalizeContext(context), { ...options, env });
      for await (const _ of stream) {
        // Events are recorded at push time.
      }
    } catch (error) {
      thrown = error.message;
    }
  };
  let request;
  try {
    request = await (model.api === "bedrock-converse-stream" ? overLoopback : overFetch)(testCase, chunks, drive);
  } finally {
    for (const key of Object.keys(ambient)) delete process.env[key];
  }
  return {
    name,
    model,
    context,
    options,
    env,
    ambient,
    ...(request ? { request } : {}),
    ...(thrown === undefined ? {} : { thrown }),
    response: {
      status: response.status ?? 200,
      ...(response.headers ? { headers: response.headers } : {}),
      chunksBase64: request ? chunks.map((c) => Buffer.from(c).toString("base64")) : [],
    },
    events: recorded,
  };
}

const cases = [];
for (const testCase of [...mistralCases, ...azureCases, ...vertexCases, ...bedrockCases]) cases.push(await run(testCase));
rmSync(home, { recursive: true, force: true });
const path = writeFixture("provider-protocol", "cloud-golden.json", fileURLToPath(import.meta.url), {
  piAi: piVersion,
  now: NOW,
  eventStreams: awsEventStream(),
  cases,
});
console.log(`wrote ${path}: ${cases.length} cases`);
process.exit(0);
