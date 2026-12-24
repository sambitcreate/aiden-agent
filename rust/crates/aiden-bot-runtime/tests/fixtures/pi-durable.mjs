// Pi Durable itself, for the ignored test in tests/parity/electron_session.rs.
//   node pi-durable.mjs <node_modules> <session.sqlite> <words> [answer|tool]
// Opens the session as the Electron app does, reports what was left open, lets it finish, says <words>, and
// prints what the conversation then holds. The model answers "pi: <the last thing the person said>".
// With a last argument it says <words> to a new session and exits without closing it, while the answer is
// being written or a tool is still showing output, and prints the changes stored and what they add up to.
import { writeSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";
import * as path from "node:path";

const [modules, session, words, dieDuring] = process.argv.slice(2);
const load = (file) => import(pathToFileURL(path.join(modules, "@earendil-works", file)).href);
const { BACKGROUND_CONTEXT: ctx } = await load("chord/dist/context/index.js");
const { createModels } = await load("pi-ai/dist/index.js");
const { fauxAssistantMessage, fauxProvider, fauxText, fauxThinking, fauxToolCall } = await load("pi-ai/dist/providers/faux.js");
const { Harness, createRegistry, defineExtension, defineTool } = await load("pi-durable/dist/index.js");
const { SqliteStorage } = await load("pi-durable/dist/storage/sqlite/index.js");
const { openNodeSqliteDatabase } = await load("pi-durable/dist/storage/sqlite/node.js");

const textOf = (content) =>
  typeof content === "string"
    ? content
    : (content ?? []).map((block) => (block.type === "text" ? block.text : "")).join("");
const faux = fauxProvider({
  provider: "faux",
  ...(dieDuring === "answer" ? { tokensPerSecond: 100, tokenSize: { min: 1, max: 1 } } : {}),
  models: ["faux-1", "faux-model"].map((id) => ({ id, contextWindow: 200_000, maxTokens: 8_000 })),
});
faux.setResponses(
  Array.from({ length: 20 }, () => (context) => {
    // A character of two UTF-16 units ends every piece of four units the faux model streams.
    if (dieDuring === "answer")
      return fauxAssistantMessage([fauxThinking("né😀".repeat(8)), fauxText("né😀".repeat(1_000))]);
    if (dieDuring === "tool") return fauxAssistantMessage([fauxToolCall("send_mail", { to: "a" })], { stopReason: "toolUse" });
    const asked = context.messages.filter((message) => message.role === "user").at(-1);
    return fauxAssistantMessage(`pi: ${textOf(asked.content)}`);
  }),
);
const models = createModels();
models.setProvider(faux.provider);

let ran = 0;
const registry = createRegistry();
registry.install(
  defineExtension({
    name: "mail",
    setup: () => undefined,
    tools: [
      defineTool({
        name: "send_mail",
        description: "Send",
        parameters: { type: "object", properties: { to: { type: "string" } } },
        replay: "unsafe",
        outputLimits: { maxBytes: 200, retain: "tail" },
        execute: async (_args, api) => {
          ran += 1;
          for (let line = 0; dieDuring === "tool"; line += 1) {
            api.output(`${line} sent 😀 é\n`);
            await new Promise((resolve) => setTimeout(resolve, 15));
          }
          return { output: [{ type: "text", text: "sent by pi" }] };
        },
      }),
    ],
  }),
);

const reports = [];
const storage = await SqliteStorage.open(await openNodeSqliteDatabase(session));
const harness = await Harness.open(
  storage,
  {
    models,
    registry,
    settings: {
      restartLimit: Infinity,
      ...(dieDuring ? { progress: { partialIntervalMs: 10, outputIntervalMs: 10, persistWithinMs: 10 } } : {}),
    },
    onReport: (report) => reports.push(String(report.error)),
  },
  ctx,
);
const model = { provider: "faux", modelId: "faux-model" };
const root = await harness.root(ctx, dieDuring ? { agent: { model } } : undefined);
if (dieDuring) {
  const { apply } = await load("chord/dist/delta/index.js");
  const db = new DatabaseSync(session, { readOnly: true });
  const stored = db.prepare(
    `SELECT kind, content FROM document_revisions WHERE document_id =
       (SELECT id FROM documents WHERE kind = 'pi.live') ORDER BY seq`,
  );
  harness.resume();
  await root.submit({ type: "input", content: words, requestId: `pi-${words}` }, ctx);
  const deadline = Date.now() + 30_000;
  for (;;) {
    if (Date.now() > deadline) throw new Error("Too few changes were stored");
    await new Promise((resolve) => setTimeout(resolve, 5));
    const revisions = stored.all();
    const last = revisions.findLastIndex((revision) => revision.kind === "base");
    const changes = revisions.slice(last + 1).map((revision) => JSON.parse(revision.content));
    const verbs = changes.flat().map(([verb]) => verb);
    // Well past the answer's second block, or the first line its tail dropped.
    const reached = verbs.indexOf(dieDuring === "answer" ? "p" : "t");
    if (reached === -1 || verbs.length < reached + 6) continue;
    const live = changes.reduce(apply, JSON.parse(revisions[last].content));
    // Nothing else runs between the read above and the exit.
    writeSync(1, JSON.stringify({ verbs: [...new Set(verbs)], live }));
    process.exit(0);
  }
}
const before = await harness.inspect(ctx);
harness.resume();
await harness.waitForIdle(ctx);
const said = await root.submit({ type: "input", content: words, requestId: `pi-${words}` }, ctx);
const answered = await said.wait(ctx);
const { entries } = await root.context(ctx);
await harness.close(ctx);
process.stdout.write(
  JSON.stringify({
    open: before.submissions,
    tasks: before.tasks,
    answered: answered.status,
    ran,
    reports,
    texts: entries
      .flatMap((entry) => entry.model)
      .filter((message) => message.role !== "system")
      .map((message) => textOf(message.content)),
  }),
);
