// One chat with a PDF as each kind of model gets it: main's `chatMessageToPiMessage`,
// `projectMessagesForModel` and `withNativePdfDocumentStreams` around the real pi-ai adapters, with
// the global fetch replaced. Records each request's body text. No network: every request is refused
// in process.
//
// Usage (`main` is a checkout of main, and its own node_modules may be of another pi-ai release):
//   node --import tsx rust/tools/ts-fixtures/provider-protocol/pdf-chat.mjs \
//     --ts-root <main> --pi-ai-root <checkout with the pinned pi-ai> --ts-commit <sha>

import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { zstdDecompressSync } from "node:zlib";
import { writeFixture } from "../lib/fixture.mjs";
import { pinnedPiRoot, tsRootFor } from "../lib/preflight.mjs";

const NOW = 1_767_225_600_000;
Date.now = () => NOW;

const main = tsRootFor(["tsx"]);
const dist = join(pinnedPiRoot(["openai", "@anthropic-ai/sdk", "@google/genai"]), "node_modules/@earendil-works/pi-ai/dist");
const load = (path) => import(pathToFileURL(path).href);
const { chatMessageToPiMessage } = await load(join(main, "main/services/generation-messages.ts"));
const { projectMessagesForModel } = await load(join(main, "main/services/generation-context.ts"));
const { withNativePdfDocumentStreams } = await load(join(main, "main/services/pi-provider-compatibility.ts"));
const { normalizeContext } = await load(join(dist, "utils/transcript.js"));

/** A PDF of one page that says `text`. */
function pdf(text) {
  const stream = `BT /F1 12 Tf 72 720 Td (${text}) Tj ET`;
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
    `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  let body = "%PDF-1.4\n";
  const offsets = objects.map((object, index) => {
    const at = body.length;
    body += `${index + 1} 0 obj\n${object}\nendobj\n`;
    return at;
  });
  const xref = body.length;
  body += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const at of offsets) body += `${String(at).padStart(10, "0")} 00000 n \n`;
  body += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(body, "latin1");
}

const file = (id, name, bytes) => ({
  id, name, mimeType: "application/pdf", kind: "document", size: bytes.length, data: bytes.toString("base64"),
});
const pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const first = {
  id: "m1", role: "user", content: "Compare these.", createdAt: 1,
  attachments: [
    { id: "note", name: "note.txt", mimeType: "text/plain", kind: "text", size: 9, text: "Q3 was 20" },
    file("q4", "q4-earnings.pdf", pdf("Quarterly earnings grew 24%.")),
    { id: "photo", name: "photo.png", mimeType: "image/png", kind: "image", size: 70, data: pixel },
    file("q3", "q3 \"final\".pdf", pdf("Quarterly earnings grew by 20%.")),
    { id: "gone", name: "gone.pdf", mimeType: "application/pdf", kind: "document", size: 9 },
  ],
};
const usage = { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } };
const next = { id: "m3", role: "user", content: "And the total?", createdAt: 3 };

const codexToken = ["{}", JSON.stringify({ "https://api.openai.com/auth": { chatgpt_account_id: "account" } }), "s"]
  .map((part) => Buffer.from(part).toString("base64url"))
  .join(".");
const model = (api, provider, input = ["text", "image", "pdf"]) => ({
  id: "test-model", name: "Test model", api, provider, baseUrl: "https://offline.invalid/v1", reasoning: false, input,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }, contextWindow: 200_000, maxTokens: 8_192,
});
const models = [
  model("anthropic-messages", "anthropic"),
  model("openai-responses", "openai"),
  model("openai-codex-responses", "openai-codex"),
  model("google-generative-ai", "google"),
  model("openai-completions", "test"),
  model("openai-completions", "text-only", ["text"]),
];

async function requestBody(model, context) {
  const streams = await load(join(dist, `api/${model.api}.js`));
  const streamSimple = withNativePdfDocumentStreams(streams.streamSimple);
  let body;
  const original = globalThis.fetch;
  globalThis.fetch = async (_url, init) => {
    // Codex compresses its requests.
    body ??= typeof init?.body === "string" ? init.body : zstdDecompressSync(init.body).toString("utf8");
    return new Response("{}", { status: 400, headers: { "content-type": "application/json" } });
  };
  try {
    const apiKey = model.provider === "openai-codex" ? codexToken : "key";
    const stream = streamSimple(model, normalizeContext(context), { apiKey, transport: "sse", maxRetries: 0 });
    for await (const _ of stream) {
      // The refusal ends the stream.
    }
  } finally {
    globalThis.fetch = original;
  }
  return body;
}

const cases = [];
for (const target of models) {
  const images = target.input.includes("image");
  const native = images && target.api !== "openai-completions";
  // The turn with the files, then a later one that replays the journal, which keeps every file.
  const sent = [chatMessageToPiMessage(first, target, images, undefined, native)];
  const reply = {
    role: "assistant", content: [{ type: "text", text: "Q4 was better." }], api: target.api, provider: target.provider,
    model: target.id, usage, stopReason: "stop", timestamp: 2,
  };
  const journal = [
    chatMessageToPiMessage(first, target, true, undefined, true), reply,
    chatMessageToPiMessage(next, target, true, undefined, true),
  ];
  const later = projectMessagesForModel(journal, images, native);
  for (const [turn, messages] of [["first", sent], ["later", later]]) {
    cases.push({ name: `${target.provider}-${turn}`, turn, model: target, body: await requestBody(target, { messages }) });
  }
}
const codexKey = codexToken;
const path = writeFixture("provider-protocol", "pdf-chat.json", fileURLToPath(import.meta.url), { now: NOW, codexKey, first, next, cases });
console.log(`wrote ${path} (${cases.length} cases)`);
process.exit(0);
