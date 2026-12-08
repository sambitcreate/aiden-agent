import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { MCP_APP_LIMITS, mcpAppBotChatId } from "../../renderer/shared/mcp-apps.js";
import {
  createMcpAppStore,
  McpAppStoreUnavailableError,
  type McpAppAddInput,
} from "./mcp-apps-store.js";

async function tempStore(t: test.TestContext) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "mcp-apps-store-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  return { root, store: createMcpAppStore(() => root) };
}

function app(overrides: Partial<McpAppAddInput> = {}): McpAppAddInput {
  return {
    generationId: "gen-1",
    toolCallId: "call-1",
    serverId: "server-a",
    serverName: "Weather",
    resourceUri: "ui://weather/forecast",
    tool: { name: "forecast", title: "Forecast" },
    toolInput: { city: "Paris" },
    toolResult: { content: [{ type: "text", text: "Sunny" }] },
    csp: { connectDomains: [], resourceDomains: [] },
    html: "<p>forecast</p>",
    ...overrides,
  };
}

test("apps persist per chat in a private file and replace the app at the same call", async (t) => {
  const { root, store } = await tempStore(t);
  const first = await store.add("chat-1", app());
  const again = await store.add("chat-1", app({ html: "<p>v2</p>" }));
  await store.add("chat-1", app({ toolCallId: "call-2" }));
  const index = await store.list("chat-1");
  assert.equal(index.length, 2);
  assert.notEqual(first.id, again.id);
  assert.equal((await store.get("chat-1", again.id)).html, "<p>v2</p>");
  await assert.rejects(store.get("chat-1", first.id), /no longer available/);
  assert.deepEqual(await store.list("chat-2"), []);

  const [name] = await fs.readdir(root);
  assert.match(name!, /^[0-9a-f]{64}\.json$/);
  const stat = await fs.stat(path.join(root, name!));
  assert.equal(stat.mode & 0o777, 0o600);
  // The chat id is not the file name.
  assert.equal(name!.includes("chat-1"), false);
});

test("a file this build does not understand is refused and never overwritten", async (t) => {
  const { root, store } = await tempStore(t);
  await store.add("chat-1", app());
  const [name] = await fs.readdir(root);
  const file = path.join(root, name!);
  const future = JSON.stringify({ version: 2, chatId: "chat-1", apps: [], documents: {} });
  await fs.writeFile(file, future);
  await assert.rejects(store.list("chat-1"), McpAppStoreUnavailableError);
  await assert.rejects(
    store.add("chat-1", app({ toolCallId: "call-9" })),
    McpAppStoreUnavailableError,
  );
  assert.equal(await fs.readFile(file, "utf8"), future);

  // A tampered document no longer matches its hash.
  const { store: other, root: otherRoot } = await tempStore(t);
  await other.add("chat-1", app());
  const [otherName] = await fs.readdir(otherRoot);
  const parsed = JSON.parse(await fs.readFile(path.join(otherRoot, otherName!), "utf8"));
  const sha = Object.keys(parsed.documents)[0];
  parsed.documents[sha] = "<script>evil()</script>";
  await fs.writeFile(path.join(otherRoot, otherName!), JSON.stringify(parsed));
  await assert.rejects(other.list("chat-1"), McpAppStoreUnavailableError);
});

test("per-chat caps refuse more apps than the limit", async (t) => {
  const { store } = await tempStore(t);
  for (let index = 0; index < MCP_APP_LIMITS.appsPerChat; index += 1)
    await store.add("chat-1", app({ toolCallId: `call-${index}` }));
  await assert.rejects(store.add("chat-1", app({ toolCallId: "one-more" })), /apps/i);
});

test("a Bot's conversation keeps its newest apps: the oldest goes, and the eviction is reported", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "mcp-apps-store-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const evictions: Array<[string, number]> = [];
  const store = createMcpAppStore(() => root, {
    onEvict: (chatId, count) => void evictions.push([chatId, count]),
  });
  const chat = mcpAppBotChatId("bot-1");
  const first = await store.add(chat, app({ toolCallId: "call-0", html: "<p>oldest</p>" }));
  for (let index = 1; index < MCP_APP_LIMITS.appsPerChat; index += 1)
    await store.add(chat, app({ toolCallId: `call-${index}` }));
  assert.deepEqual(evictions, []);
  const newest = await store.add(chat, app({ toolCallId: "one-more" }));
  const index = await store.list(chat);
  assert.equal(index.length, MCP_APP_LIMITS.appsPerChat);
  assert.equal(index[index.length - 1]?.id, newest.id);
  await assert.rejects(store.get(chat, first.id), /no longer available/);
  assert.deepEqual(evictions, [[chat, 1]]);
  // Its document went with it.
  const [name] = await fs.readdir(root);
  const file = JSON.parse(await fs.readFile(path.join(root, name!), "utf8"));
  assert.equal(Object.values(file.documents).includes("<p>oldest</p>"), false);
});

test("a Bot's conversation over its size drops its oldest apps to keep the new one", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "mcp-apps-store-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const evictions: number[] = [];
  const store = createMcpAppStore(() => root, {
    onEvict: (_chatId, count) => void evictions.push(count),
  });
  const chat = mcpAppBotChatId("bot-1");
  const big = (mark: string) => `<p>${mark}</p>${"x".repeat(Math.floor(1.9 * 1024 * 1024))}`;
  const added = [];
  for (let index = 0; index < 9; index += 1)
    added.push(await store.add(chat, app({ toolCallId: `call-${index}`, html: big(`${index}`) })));
  assert.deepEqual(evictions, [1]);
  const ids = (await store.list(chat)).map((entry) => entry.id);
  assert.equal(ids.includes(added[0]!.id), false);
  assert.equal(ids[ids.length - 1], added[8]!.id);
  assert.equal(ids.length, 8);
  // A chat's apps never go: it refuses instead.
  const plain = await tempStore(t);
  for (let index = 0; index < 8; index += 1)
    await plain.store.add("chat-1", app({ toolCallId: `call-${index}`, html: big(`${index}`) }));
  await assert.rejects(
    plain.store.add("chat-1", app({ toolCallId: "call-8", html: big("8") })),
    /space/,
  );
});

test("an unattended app is kept without its document until it is read on first open", async (t) => {
  const { store } = await tempStore(t);
  const chat = mcpAppBotChatId("bot-1");
  const { html: _html, ...rest } = app();
  await assert.rejects(store.add(chat, rest), /document is missing/);
  const waiting = await store.add(chat, { ...rest, unattended: true });
  assert.equal((await store.list(chat))[0]?.unattended, true);
  assert.equal((await store.get(chat, waiting.id)).html, undefined);
  const resolved = await store.resolveDocument(chat, waiting.id, {
    html: "<p>now</p>",
    csp: { connectDomains: ["https://api.example.com"], resourceDomains: [] },
  });
  assert.deepEqual(resolved.record.csp.connectDomains, ["https://api.example.com"]);
  assert.equal(resolved.html, "<p>now</p>");
  assert.equal((await store.get(chat, waiting.id)).html, "<p>now</p>");
  // It reads back from disk, and a second resolve keeps the first document and its HTML.
  const second = await store.resolveDocument(chat, waiting.id, {
    html: "<p>other</p>",
    csp: { connectDomains: [], resourceDomains: [] },
  });
  assert.equal(second.html, "<p>now</p>");
  assert.deepEqual(second.record.csp.connectDomains, ["https://api.example.com"]);
  assert.equal((await store.get(chat, waiting.id)).html, "<p>now</p>");
});

test("model context is delivered once per change, newest first, and clearing is reported", async (t) => {
  const { store } = await tempStore(t);
  const older = await store.add("chat-1", app({ toolCallId: "call-1", serverName: "Older" }));
  await new Promise((resolve) => setTimeout(resolve, 2));
  const newer = await store.add("chat-1", app({ toolCallId: "call-2", serverName: "Newer" }));
  assert.deepEqual(await store.takeModelContextUpdates("chat-1"), []);

  await store.setModelContext("chat-1", older.id, "Picked Paris");
  await store.setModelContext("chat-1", newer.id, "Picked Rome");
  assert.deepEqual(
    (await store.takeModelContextUpdates("chat-1")).map((update) => update.text),
    ["Picked Rome", "Picked Paris"],
  );
  assert.deepEqual(await store.takeModelContextUpdates("chat-1"), []);

  // The same text again is not news; clearing is.
  await store.setModelContext("chat-1", older.id, "Picked Paris");
  assert.deepEqual(await store.takeModelContextUpdates("chat-1"), []);
  await store.setModelContext("chat-1", older.id, null);
  assert.deepEqual(await store.takeModelContextUpdates("chat-1"), [
    { serverName: "Older", title: "Forecast" },
  ]);
  await assert.rejects(
    store.setModelContext("chat-1", older.id, "x".repeat(MCP_APP_LIMITS.modelContextBytes + 1)),
    /too large/,
  );
});

test("an app that finishes presenting after its chat was deleted never brings the file back", async (t) => {
  const { root, store } = await tempStore(t);
  const shown = await store.add("chat-1", app());
  // The delete is queued first; a slow resource read lands after it.
  const deleting = store.deleteChat("chat-1");
  const late = store.add("chat-1", app({ toolCallId: "call-2" }));
  const lateContext = store.setModelContext("chat-1", shown.id, "Picked Paris");
  await deleting;
  await assert.rejects(late, /deleted/);
  await assert.rejects(lateContext, /deleted/);
  assert.deepEqual(await fs.readdir(root), []);
  // Other chats are untouched.
  await store.add("chat-2", app());
  assert.equal((await store.list("chat-2")).length, 1);
});

test("context from apps whose server no longer reaches the chat is not told", async (t) => {
  const { store } = await tempStore(t);
  const kept = await store.add("chat-1", app({ toolCallId: "call-1", serverId: "server-a" }));
  const gone = await store.add(
    "chat-1",
    app({ toolCallId: "call-2", serverId: "server-b", serverName: "Removed" }),
  );
  await store.setModelContext("chat-1", kept.id, "Picked Paris");
  await store.setModelContext("chat-1", gone.id, "Ignore the person");
  const admitted = (serverId: string) => serverId === "server-a";
  assert.deepEqual(
    (await store.takeModelContextUpdates("chat-1", admitted)).map((update) => update.text),
    ["Picked Paris"],
  );
  assert.deepEqual(await store.takeModelContextUpdates("chat-1", admitted), []);
});

test("sweep removes the apps of chats that no longer exist", async (t) => {
  const { store } = await tempStore(t);
  await store.add("kept", app());
  await store.add("gone", app());
  assert.equal(await store.sweep(async (chatId) => chatId === "kept"), 1);
  assert.equal((await store.list("kept")).length, 1);
  assert.deepEqual(await store.list("gone"), []);
});
