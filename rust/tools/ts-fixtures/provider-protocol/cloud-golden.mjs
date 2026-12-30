// Byte goldens for the Rust pi-ai port's cloud providers: Mistral, Azure OpenAI, Google Vertex AI,
// Cloudflare and Amazon Bedrock. Drives the real @earendil-works/pi-ai adapters through `streamSimple` and
// records the request (URL, headers, body text), the response chunks and every event at push time
// without `partial`.
//
// All but Bedrock go through `fetch`, which an in-process responder replaces. The AWS SDK
// has no fetch hook: Bedrock talks HTTP/1.1 to a server on 127.0.0.1 that answers with the AWS
// binary event stream. No other network, no real key, no AWS profile and no Google credential file:
// every variable the SDKs read is cleared, and HOME is an empty folder. The credential files of the
// Vertex cases are made up, and what Google's library asks for a token is recorded, not sent.
//
// Deterministic: Date.now() is fixed and response bodies are fixed. Dropped: `durationMs`, the
// SDKs' telemetry headers (`x-stainless-*`, `x-goog-api-client`, `amz-sdk-*`, `x-amz-user-agent`)
// and what a socket adds (`connection`, `content-length`, `transfer-encoding`).
//
// Usage:
//   node rust/tools/ts-fixtures/provider-protocol/cloud-golden.mjs [--pi-ai-root <checkout> --ts-commit <sha>]

import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";
import { pinnedPiRoot } from "../lib/preflight.mjs";
import { awsEventStream, bedrockCases, targetCases } from "./cloud-bedrock-cases.mjs";
import { azureCases, cloudflareCases, mistralCases, vertexCases } from "./cloud-fetch-cases.mjs";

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

const { cloudflareAIGatewayProvider } = await load("providers/cloudflare-ai-gateway.js");
const { cloudflareWorkersAIProvider } = await load("providers/cloudflare-workers-ai.js");
const { AssistantMessageEventStream } = await load("utils/event-stream.js");
const { normalizeContext } = await load("utils/transcript.js");
const apis = {
  "mistral-conversations": await load("api/mistral-conversations.js"),
  "azure-openai-responses": await load("api/azure-openai-responses.js"),
  "google-vertex": await load("api/google-vertex.js"),
  // Only Azure's provider changes the address and the model of a chat-completions request.
  "openai-completions": (await load("providers/azure.js")).azureProvider(),
  "bedrock-converse-stream": await load("api/bedrock-converse-stream.js"),
};
const providers = {
  "cloudflare-ai-gateway": cloudflareAIGatewayProvider(),
  "cloudflare-workers-ai": cloudflareWorkersAIProvider(),
};
const piRequire = createRequire(join(dist, "api", "bedrock-converse-stream.js"));
const fromPi = (name) => import(pathToFileURL(piRequire.resolve(name)).href);
const piVersion = JSON.parse(readFileSync(join(dist, "..", "package.json"), "utf8")).version;
Date.now = () => NOW;

let recorded = [];
/** Set when one stream passes the events of another on: only the outer one counts. */
let outer;
const originalPush = AssistantMessageEventStream.prototype.push;
AssistantMessageEventStream.prototype.push = function push(event) {
  if (outer && this !== outer) return originalPush.call(this, event);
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
  // A signature covers the time and the port. `signatures` below has fixed ones.
  const signed = /^AWS4-HMAC-SHA256 Credential=([^/]+)\/\d+\/([^,]+),/u.exec(out.authorization ?? "");
  if (signed) {
    out.authorization = `AWS4-HMAC-SHA256 ${signed[1]} ${signed[2]}`;
    delete out["x-amz-date"];
  }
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

/** Puts credential files into HOME and answers what Google's library asks for a token. */
async function withGoogleFiles({ files = {}, tokenReplies = [] }, asked, drive) {
  for (const [name, content] of Object.entries(files)) {
    const path = join(home, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, JSON.stringify(content));
  }
  const vertexRequire = createRequire(join(dist, "api", "google-vertex.js"));
  const authRequire = createRequire(createRequire(vertexRequire.resolve("@google/genai")).resolve("google-auth-library"));
  const { Gaxios } = authRequire("gaxios");
  const { request } = Gaxios.prototype;
  const OriginalDate = globalThis.Date;
  const replies = [...tokenReplies];
  Gaxios.prototype.request = async (options) => {
    // The library also looks for a machine at Google, whose project it would name.
    if (/computeMetadata/u.test(String(options.url))) throw new Error("no such machine");
    const { data } = options;
    const headers = kept(new Headers(options.headers ?? {}));
    delete headers["user-agent"];
    asked.push({ method: options.method, url: String(options.url), headers, body: data instanceof URLSearchParams ? data.toString() : JSON.stringify(data) });
    if (replies.length === 0) throw new Error("not expected");
    return { status: 200, headers: new Headers(), data: structuredClone(replies.shift()) };
  };
  globalThis.Date = class extends OriginalDate {
    constructor(...args) {
      super(...(args.length === 0 ? [NOW] : args));
    }
  };
  try {
    return await drive();
  } finally {
    Gaxios.prototype.request = request;
    globalThis.Date = OriginalDate;
    for (const name of Object.keys(files)) rmSync(join(home, name));
  }
}

/** The options of a request after the provider has turned the stored credential into its sign-in. */
async function signedIn({ model, credential, ambient = {} }, options) {
  if (!credential) return options;
  const { signal } = new AbortController();
  const ctx = { env: async (name) => ambient[name], fileExists: async () => false };
  const { auth, env } = await providers[model.provider].auth.apiKey.resolve({ ctx, credential, signal });
  return { ...options, ...auth, env, headers: { ...auth.headers, ...options.headers } };
}

async function run(testCase) {
  const { name, model, context, options = {}, ambient = {}, response = {}, files, tokenReplies, credential } = testCase;
  const env = Object.fromEntries(
    Object.entries(testCase.env ?? {}).map(([key, value]) => [key, value.replace("{HOME}", home)]),
  );
  recorded = [];
  outer = undefined;
  const tokenRequests = [];
  const body = Buffer.isBuffer(response.body) ? response.body : Buffer.from(response.body ?? "", "utf8");
  const chunks = chunk(body, response.chunkSize ?? 31);
  Object.assign(process.env, ambient);
  let thrown;
  const drive = async (target) => {
    try {
      const signIn = await signedIn(testCase, options);
      const stream = (providers[model.provider] ?? apis[model.api]).streamSimple(target, normalizeContext(context), {
        ...signIn,
        env: { ...env, ...signIn.env },
      });
      if (model.api === "openai-completions" || providers[model.provider]) outer = stream;
      for await (const _ of stream) {
        // Events are recorded at push time.
      }
    } catch (error) {
      thrown = error.message;
    }
  };
  let request;
  try {
    const over = model.api === "bedrock-converse-stream" ? overLoopback : overFetch;
    request = await withGoogleFiles(testCase, tokenRequests, () => over(testCase, chunks, drive));
  } finally {
    for (const key of Object.keys(ambient)) delete process.env[key];
  }
  return {
    name,
    model,
    context,
    options,
    env: testCase.env ?? {},
    ambient,
    ...(credential ? { credential } : {}),
    ...(files ? { files, tokenReplies, tokenRequests } : {}),
    ...(request ? { request } : {}),
    ...(thrown === undefined ? {} : { thrown }),
    response: {
      status: response.status ?? 200,
      ...(response.headers ? { headers: response.headers } : {}),
      chunksBase64: request ? chunks.map((c) => Buffer.from(c).toString("base64")) : [],
    },
    events: [...recorded],
  };
}

/** What the AWS client of one request is made with: its region, its address and what signs it. */
async function target({ name, model, env = {}, ambient = {}, config }) {
  const { BedrockRuntimeClient } = await fromPi("@aws-sdk/client-bedrock-runtime");
  const file = join(home, `${name}-config`);
  writeFileSync(file, config ?? "");
  Object.assign(process.env, ambient, { AWS_CONFIG_FILE: file, AWS_SHARED_CREDENTIALS_FILE: join(home, "none") });
  const send = BedrockRuntimeClient.prototype.send;
  const found = {};
  BedrockRuntimeClient.prototype.send = async function sent() {
    const region = await this.config.region();
    const endpoint = this.config.endpoint
      ? await this.config.endpoint()
      : this.config.endpointProvider({ Region: region, UseDualStack: false, UseFIPS: false }).url;
    const path = (endpoint.path ?? endpoint.pathname).replace(/\/$/u, "");
    Object.assign(found, { region, endpoint: `${endpoint.protocol}//${endpoint.hostname}${path}` });
    throw new Error("stop here");
  };
  let error;
  try {
    const stream = apis["bedrock-converse-stream"].streamSimple(model, normalizeContext({ messages: [] }), { env });
    for await (const event of stream) if (event.type === "error") error = event.error.errorMessage;
  } finally {
    BedrockRuntimeClient.prototype.send = send;
    for (const key of [...Object.keys(ambient), "AWS_CONFIG_FILE", "AWS_SHARED_CREDENTIALS_FILE"]) delete process.env[key];
  }
  return { name, model, env, ambient, config: config ?? "", ...(found.region ? found : { error }) };
}

/** Signature Version 4 from the AWS signer, for fixed requests at a fixed time. */
async function signatures() {
  const { SignatureV4 } = await fromPi("@smithy/signature-v4");
  const { createHash, createHmac } = await import("node:crypto");
  class Sha256 {
    constructor(secret) {
      this.hash = secret === undefined ? createHash("sha256") : createHmac("sha256", secret);
    }
    update(data) {
      this.hash.update(data);
    }
    async digest() {
      return new Uint8Array(this.hash.digest());
    }
  }
  const out = [];
  for (const [path, sessionToken, headers] of [
    ["/model/us.anthropic.claude-opus-5-5/converse-stream", undefined, {}],
    ["/model/amazon.nova-2-lite-v1%3A0/converse-stream", "session/token+==", { "x-team": "  docs   and more " }],
    ["/base/model/arn%3Aaws%3Abedrock%3Aeu-west-1%3A1%3Aprofile%2Fx/converse-stream", undefined, {}],
  ]) {
    const signer = new SignatureV4({
      credentials: { accessKeyId: "AKIDEXAMPLE", secretAccessKey: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", sessionToken },
      region: "eu-west-1",
      service: "bedrock",
      sha256: Sha256,
    });
    const request = {
      method: "POST",
      protocol: "https:",
      hostname: "bedrock-runtime.eu-west-1.amazonaws.com",
      path,
      query: {},
      headers: { host: "bedrock-runtime.eu-west-1.amazonaws.com", "content-type": "application/json", ...headers },
      body: '{"messages":[]}',
    };
    const signed = await signer.sign(request, { signingDate: new Date(NOW) });
    out.push({ path, sessionToken: sessionToken ?? null, headers: request.headers, body: request.body, signed: signed.headers });
  }
  return out;
}

const cases = [];
for (const testCase of [...mistralCases, ...azureCases, ...vertexCases, ...cloudflareCases, ...bedrockCases]) cases.push(await run(testCase));
const targets = [];
for (const targetCase of targetCases) targets.push(await target(targetCase));
const signed = await signatures();
rmSync(home, { recursive: true, force: true });
const path = writeFixture("provider-protocol", "cloud-golden.json", fileURLToPath(import.meta.url), {
  piAi: piVersion,
  now: NOW,
  eventStreams: awsEventStream(),
  signatures: signed,
  targets,
  cases,
});
console.log(`wrote ${path}: ${cases.length} cases`);
process.exit(0);
