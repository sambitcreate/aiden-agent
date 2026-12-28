// Writes the chats in this folder with main's own `aiden serve` code. Not part of any test run.
//
// It needs a checkout of main at f50cd3847e whose packages/cli is installed and built (its
// README, "Development"):
//
//   node generate.mjs <checkout>/packages/cli <an empty scratch folder>
//
// The provider is a server on 127.0.0.1 and the profile is a new folder in the scratch folder.
// For each chat it writes three files here:
//   <chat>.jsonl       the session journal as main left it
//   <chat>.chat.json   the chat as main stored it
//   <chat>.next.json   the person's next message and the request main then sent
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const [cli, scratch] = process.argv.slice(2);
const here = dirname(fileURLToPath(import.meta.url));
const api = await import(join(cli, "dist/parity-test-api.js"));
const { callTools, chunk, hangAfter, reject, reply } = await import(
  join(cli, "tests/fixtures/fake-provider.mjs")
);

const FOLDER = "/npm-serve-work";
const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const dir = realpathSync(mkdtempSync(join(scratch, "profile-")));
const repo = join(dir, "work");
mkdirSync(join(repo, ".aiden"), { recursive: true });
writeFileSync(join(repo, "notes.txt"), "Water the beds on Mondays.\n");
writeFileSync(join(repo, "dot.png"), Buffer.from(PNG, "base64"));

const steps = [];
const requests = [];
const server = createServer(async (request, response) => {
  let body = "";
  for await (const part of request) body += part;
  requests.push(JSON.parse(body));
  const step = steps.shift() ?? reply("Done");
  if (step !== reject && step !== unavailable)
    response.writeHead(200, { "content-type": "text/event-stream" });
  step(response);
});
/** A failure the session tries again after. */
function unavailable(response) {
  response.writeHead(503, { "content-type": "application/json" });
  response.end(JSON.stringify({ error: { message: "Overloaded" } }));
}
/** A reply that says it filled the context, so the turn ends with a compaction. */
const replyAt = (text, tokens) => (response) => {
  response.write(chunk({ role: "assistant", content: text }));
  response.write(chunk({}, "stop"));
  const usage = { prompt_tokens: tokens, completion_tokens: 4, total_tokens: tokens + 4 };
  response.write(
    `data: ${JSON.stringify({ id: "test", object: "chat.completion.chunk", choices: [], usage })}\n\n`,
  );
  response.end("data: [DONE]\n\n");
};
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));

const model = (id) => ({
  id,
  name: id,
  reasoning: true,
  input: ["text", "image"],
  contextWindow: 32_000,
  maxTokens: 4_096,
  cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
});
api.atomicJson(join(dir, "models.json"), {
  providers: {
    "cli-test": {
      api: "openai-completions",
      baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
      apiKey: "test-only",
      models: [model("test"), model("other")],
    },
  },
});
api.atomicJson(join(dir, "settings.json"), {
  compaction: { keepRecentTokens: 1 },
  retry: { enabled: true, maxRetries: 2, baseDelayMs: 1 },
});
const workspace = await api.workspaceCommand(dir, ["add", repo]);
await api.workspaceCommand(dir, ["access", workspace.id, "full"]);

const context = JSON.stringify({
  hookSpecificOutput: { hookEventName: "UserPromptSubmit", additionalContext: "ticket: OPS-12" },
});
writeFileSync(
  join(repo, ".aiden", "hooks.json"),
  JSON.stringify({
    hooks: {
      UserPromptSubmit: [
        { hooks: [{ type: "command", command: `grep -q HOOKED && printf '%s' '${context}' || true` }] },
      ],
    },
  }),
);
for (const { id, digest } of (await api.hooksAdminCommand(dir, ["list"])).hooks)
  await api.hooksAdminCommand(dir, ["approve", id, digest], { isInteractive: () => true });
await api.startCliHooks(dir);

const daemon = api.createDaemonChats(dir);
const owner = {
  id: 0,
  kind: "remote",
  documentId: "generator",
  isDestroyed: () => false,
  onInvalidated: () => () => {},
  send() {},
};
let streams = 0;
async function turn(chatId, text, options = {}) {
  const { attachments, model: chosen = "test", thinking, stop } = options;
  if (!(await daemon.chatStore.getMeta(chatId)))
    await daemon.chatStore.create({ id: chatId, title: chatId, workspaceId: workspace.id });
  const stream = `stream-${++streams}`;
  const lease = daemon.llmClient.beginChatTurn(chatId, stream, owner.documentId);
  await daemon.chatStore.appendMessage(chatId, { role: "user", content: text, attachments });
  lease.settleAsyncWork();
  const seen = requests.length;
  await daemon.llmClient.start(
    stream,
    {
      chatId,
      workspaceId: workspace.id,
      providerId: "cli-test",
      model: chosen,
      thinkingLevel: thinking,
      messages: [{ role: "user", content: text, attachments }],
    },
    owner,
    { usageSource: "chat" },
  );
  if (stop) {
    while (requests.length === seen) await new Promise((resolve) => setTimeout(resolve, 5));
    await new Promise((resolve) => setTimeout(resolve, 100));
    await daemon.llmClient.cancelChat(chatId);
  }
  await daemon.llmClient.waitForChatIdle(chatId);
}
const image = (id) => ({ id, name: "dot.png", mimeType: "image/png", kind: "image", size: 70, data: PNG });
/** No path of this Mac goes into a fixture. */
const neutral = (text) => text.replaceAll(repo, FOLDER).replaceAll(dir, "/npm-serve-profile").replaceAll(cli, "/npm");
const plain = (value) => neutral(JSON.stringify(value, null, 1));
const journal = (chatId) => readFileSync(daemon.sessionPath(chatId), "utf8");
const lines = (chatId) => journal(chatId).trimEnd().split("\n").map((line) => JSON.parse(line));

/** Keeps the chat as it is now, then goes on with it in main and keeps the request. */
async function record(chatId, name = chatId, options = {}) {
  const text = "What did we decide?";
  const before = journal(chatId);
  const chat = await daemon.chatStore.get(chatId);
  const first = requests.length;
  steps.length = 0;
  await turn(chatId, text, options);
  const { messages, model: asked, reasoning_effort: effort } = requests[first];
  writeFileSync(join(here, `${name}.jsonl`), neutral(before));
  writeFileSync(join(here, `${name}.chat.json`), `${plain(chat)}\n`);
  const conversation = messages.filter((message) => message.role !== "system" && message.role !== "developer");
  const next = { text, model: asked, reasoningEffort: effort, messages: conversation };
  writeFileSync(join(here, `${name}.next.json`), `${plain(next)}\n`);
  console.log(name, before.split("\n").length - 1, "lines,", conversation.length, "messages");
}

// Tool calls, an image the person sent, one a tool read, another model and another thinking level.
steps.push(callTools([["read_file", { path: "notes.txt" }]]), reply("On Mondays."));
await turn("tools", "When do we water?");
steps.push(callTools([["read_file", { path: "dot.png" }], ["list_files", { path: "." }]]), reply("Two dots."));
await turn("tools", "Compare this with dot.png", { attachments: [image("one")], model: "other", thinking: "high" });
await record("tools");

// A reply that failed and was tried again, one that was refused and one that was stopped.
steps.push(unavailable, reply("It worked the second time."));
await turn("failures", "Try this.");
steps.push(reject);
await turn("failures", "This is refused.");
steps.push(hangAfter("Half an ans"));
await turn("failures", "This is stopped.", { stop: true });
await record("failures");

// What a hook told the model beside the prompt.
steps.push(reply("I see the ticket."));
await turn("hooked", "HOOKED prompt");
await record("hooked");

// A compaction, and after it a second one.
steps.push(callTools([["read_file", { path: "notes.txt" }]]), reply("On Mondays."));
await turn("compacted", "When do we water?");
steps.push(replyAt("Tomatoes in bed two.", 30_000), reply("## Goal\nPlan the beds."));
await turn("compacted", "Where do the tomatoes go?");
await record("compacted");
steps.push(replyAt("Beans in bed three.", 30_000), reply("## Goal\nPlan the beds and the beans."));
await turn("compacted", "And the beans?");
steps.push(reply("Yes."));
await turn("compacted", "Is that all?");
await record("compacted", "compacted-twice");

// The person went back and asked again: two branches, a note on the way back, a name, a label and
// what keeping the cache warm cost.
steps.push(reply("Left behind."));
await turn("branched", "Plan the garden.");
steps.push(reply("Left behind too."));
await turn("branched", "First way.");
{
  const file = daemon.sessionPath("branched");
  const manager = api.SessionManager.open(file, dirname(file), repo);
  const first = manager.getEntries().find((entry) => entry.message?.role === "assistant");
  manager.branchWithSummary(first.id, "They tried a first way.", { readFiles: ["notes.txt"], modifiedFiles: [] });
  manager.appendMessage({ role: "user", content: [{ type: "text", text: "Second way." }], timestamp: 1_788_253_200_000 });
  const { usage, ...rest } = first.message;
  const second = manager.appendMessage({ ...rest, usage, content: [{ type: "text", text: "Kept.  A long table." }] });
  manager.appendContextEdit(second, { content: "Kept." });
  manager.appendUsage("cache_warm", "cli-test", "test", { ...usage, cacheRead: 900, totalTokens: 900 });
  manager.appendLabelChange(first.id, "start");
  manager.appendSessionInfo("Garden");
}
await record("branched");

// A fork, whose journal main writes from the messages the person sees.
const forks = api.createCliChatForks(daemon, {
  configStore: { getWorkspace: async () => ({ id: workspace.id }) },
  mutationGate: { admit: () => ({ signal: { aborted: false }, release() {} }) },
});
const last = (await daemon.chatStore.get("tools")).messages.findLast((message) => message.role === "assistant");
const fork = await forks.service.fork(
  { chatId: "tools", forkAt: { messageId: last.id, position: "after" } },
  forks,
);
await record(fork.id, "forked");

// The server died while a tool ran: a call without its result, and half a line.
{
  const chatId = "interrupted";
  await daemon.chatStore.create({ id: chatId, title: chatId, workspaceId: workspace.id });
  await daemon.chatStore.appendMessage(chatId, { role: "user", content: "When do we water?" });
  const source = lines("tools");
  const call = source.findIndex((entry) => entry.message?.stopReason === "toolUse");
  const kept = source.slice(0, call + 1).map((entry) => `${JSON.stringify(entry)}\n`);
  writeFileSync(daemon.sessionPath(chatId), `${kept.join("")}${JSON.stringify(source[call + 1]).slice(0, 90)}`);
  await record(chatId);
}

// The formats before version 3, which main brings up to date when it opens them.
for (const version of [1, 2]) {
  const chatId = `version-${version}`;
  await daemon.chatStore.create({ id: chatId, title: chatId, workspaceId: workspace.id });
  const source = lines("compacted").filter((entry) => entry.message?.role !== "system");
  // A journal that old holds no system message.
  for (const [at, entry] of source.entries()) if (at > 1) entry.parentId = source[at - 1].id;
  const index = new Map(source.map((entry, at) => [entry.id, at]));
  const old = source.map(({ systemMessage: _, ...entry }) => {
    if (entry.type === "session") return { ...entry, version: version === 1 ? undefined : version };
    if (version === 2) return entry;
    const { id: _id, parentId: _parent, firstKeptEntryId, ...rest } = entry;
    const kept = index.get(firstKeptEntryId);
    return rest.type === "compaction" ? { ...rest, firstKeptEntryIndex: kept } : rest;
  });
  const hook = { role: "hookMessage", customType: "note", content: "An old note.", display: true, timestamp: 1_788_253_200_000 };
  const tail = { type: "message", timestamp: "2026-09-01T10:00:00.000Z", message: hook };
  if (version === 2) Object.assign(tail, { id: "0000beef", parentId: old.at(-1).id });
  old.push(tail);
  writeFileSync(daemon.sessionPath(chatId), old.map((entry) => `${JSON.stringify(entry)}\n`).join(""));
  await record(chatId);
}

await daemon.stop();
server.closeAllConnections();
server.close();
process.exit(0);
