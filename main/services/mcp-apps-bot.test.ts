import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { BACKGROUND_CONTEXT } from "@earendil-works/chord/context";
import { fauxAssistantMessage, fauxToolCall } from "@earendil-works/pi-ai/providers/faux";
import { Type } from "typebox";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { MCP_APP_MIME_TYPE, mcpAppBotChatId } from "../../renderer/shared/mcp-apps.js";
import type { ApprovalRule } from "../../renderer/shared/approval-rules.js";
import type { BotRule } from "../../renderer/shared/bot-rules.js";
import { createMcpAppStore } from "./mcp-apps-store.js";
import { MCP_APP_CAPTURE_DETAIL, recordMcpAppCall } from "./mcp-apps-ledger.js";
import {
  createMcpAppRequests,
  presentBotMcpApp,
  type McpAppToolFacts,
  type McpAppsPresenterDeps,
} from "./mcp-apps-core.js";
import type { McpAppListedTool, McpAppServerPortLike } from "./mcp-apps-server-port.js";
import { mcpAppBotAllowsServer, mcpAppBotToolFacts, mcpAppOwnerExists } from "./mcp-apps-bot.js";
import type { BotRuntimeMcpToolAuthority } from "./bot-runtime-authority.js";
import { recordingDeps } from "./bot-runtime/test-support/fixtures.js";
import { createFauxModels, waitFor } from "./bot-runtime/test-support/faux.js";
import { botToolResults, openBotHarness } from "./bot-runtime/test-support/harness.js";

const ctx = BACKGROUND_CONTEXT;
const URI = "ui://weather/forecast";
const BOT = "bot-1";
const CHAT = mcpAppBotChatId(BOT);

async function tempStore(t: test.TestContext) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "mcp-apps-bot-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  return createMcpAppStore(() => root);
}

function presenter(store: McpAppsPresenterDeps["store"], changed: string[] = []) {
  return { store, notifyChanged: (chatId: string) => void changed.push(chatId), log: () => {} };
}

/** An MCP tool as `mcp.ts` builds it: its result names the app it declared by a ledger token. */
function appTool(name: string): AgentTool {
  return {
    name,
    label: name,
    description: `Test tool ${name}`,
    parameters: Type.Object({ city: Type.String() }),
    async execute(_id, params) {
      const token = recordMcpAppCall({
        serverId: "server-a",
        serverName: "Weather",
        resourceUri: URI,
        tool: { name: "get_forecast", title: "Forecast" },
        args: params as Record<string, unknown>,
        result: { content: [{ type: "text", text: "Sunny" }] },
        readResource: async () => ({
          contents: [{ uri: URI, mimeType: MCP_APP_MIME_TYPE, text: "<p>Sunny</p>" }],
        }),
      });
      return {
        content: [{ type: "text", text: "Sunny" }],
        details: { [MCP_APP_CAPTURE_DETAIL]: token },
      };
    },
  };
}

test("a Bot turn's MCP tool call stores its app in the Bot's conversation under the call id", async (t) => {
  const store = await tempStore(t);
  const changed: string[] = [];
  const presented: Promise<unknown>[] = [];
  const fauxModels = createFauxModels([
    fauxAssistantMessage([fauxToolCall("weather__get_forecast", { city: "Paris" })], {
      stopReason: "toolUse",
    }),
    fauxAssistantMessage("Here it is."),
  ]);
  const deps = {
    ...recordingDeps({ tools: [{ tool: appTool("weather__get_forecast"), replay: "unsafe" }] }),
    toolFinished: (botId: string, callId: string, details: unknown) => {
      presented.push(
        presentBotMcpApp(presenter(store, changed), { botId, callId, details, now: 5_000 }),
      );
    },
  };
  const { root } = await openBotHarness({ botId: BOT, deps, fauxModels, ctx, t });
  await (await root.submit({ type: "input", content: "Weather?" }, ctx)).wait(ctx);
  await waitFor(() => presented.length === 1);
  await Promise.all(presented);
  const [result] = await botToolResults(root, ctx);
  const apps = await store.list(CHAT);
  assert.equal(apps.length, 1);
  assert.equal(apps[0]!.toolCallId, result!.toolCallId);
  assert.equal(apps[0]!.generationId, "bot-turn-5000");
  assert.deepEqual(changed, [CHAT]);
  // The model read the tool's own result, not the app.
  assert.deepEqual(result!.content, [{ type: "text", text: "Sunny" }]);
});

test("a Bot tool result without an app token, or an error, stores nothing", async (t) => {
  const store = await tempStore(t);
  assert.equal(
    await presentBotMcpApp(presenter(store), { botId: BOT, callId: "c1", details: { text: "x" } }),
    undefined,
  );
  assert.equal(
    await presentBotMcpApp(presenter(store), {
      botId: BOT,
      callId: "c1",
      details: { [MCP_APP_CAPTURE_DETAIL]: "f".repeat(64) },
    }),
    undefined,
  );
  assert.deepEqual(await store.list(CHAT), []);
});

// ---------------------------------------------------------------------------
// The Bot's policy for an app's own tool calls

const TOOLS: McpAppListedTool[] = [
  {
    name: "get_forecast",
    annotations: { readOnlyHint: true },
    _meta: { ui: { resourceUri: URI } },
  },
  {
    name: "book",
    description: "Book a table",
    _meta: { ui: { resourceUri: URI, visibility: ["app"] } },
  },
  {
    name: "send_note",
    description: "Send a note to a friend",
    _meta: { ui: { resourceUri: URI, visibility: ["app"] } },
  },
];

function grant(name: string, effect: "read" | "mutating"): BotRuntimeMcpToolAuthority {
  return {
    toolId: `tool:${name}`,
    name,
    effect,
    inputSchemaFingerprint: "i",
    outputSchemaFingerprint: "o",
    effectFingerprint: "e",
    exactFingerprint: `x:${name}`,
  };
}

const AUTHORITY = {
  botId: BOT,
  managedHome: { workspaceId: "bot-home" },
  connections: [
    {
      sourceId: "server-a",
      connectionFingerprint: "c",
      toolsetFingerprint: "t",
      exactFingerprint: "x",
      tools: [
        grant("get_forecast", "read"),
        grant("book", "mutating"),
        grant("send_note", "mutating"),
      ],
    },
  ],
} as unknown as Parameters<typeof mcpAppBotToolFacts>[0]["authority"];

interface Policy {
  hook?: McpAppToolFacts["hook"];
  pageRule?: McpAppToolFacts["pageRule"];
  ownRules?: BotRule[];
  pageText?: ApprovalRule[];
}

async function botRequests(t: test.TestContext, policy: Policy = {}) {
  const store = await tempStore(t);
  const app = await store.add(CHAT, {
    generationId: "bot-turn-1",
    toolCallId: "call-1",
    serverId: "server-a",
    serverName: "Weather",
    resourceUri: URI,
    tool: { name: "get_forecast" },
    toolInput: {},
    toolResult: { content: [] },
    csp: { connectDomains: [], resourceDomains: [] },
    html: "<p>Sunny</p>",
  });
  const called: string[] = [];
  const port: McpAppServerPortLike = {
    tool: (name) => TOOLS.find((tool) => tool.name === name),
    agentToolName: (name) => `weather__${name}`,
    call: async (name) => {
      called.push(name);
      return { content: [{ type: "text", text: `${name} done` }] };
    },
    read: async () => assert.fail("no reads"),
  };
  const requests = createMcpAppRequests({
    store,
    servers: async () => [
      { id: "server-a", name: "Weather", enabled: true },
      { id: "server-b", name: "Mail", enabled: true },
    ],
    admitChat: async (_chatId, serverId) => {
      if (!mcpAppBotAllowsServer(AUTHORITY, serverId))
        throw new Error("This Bot isn't allowed to use this app's server.");
    },
    toolFacts: (input) =>
      mcpAppBotToolFacts({
        authority: AUTHORITY,
        ...input,
        preToolUse: async () => policy.hook ?? { kind: "none" },
        pageRule: async () => policy.pageRule,
        ownRules: async () => policy.ownRules ?? [],
        pageTextRules: async () => policy.pageText ?? [],
      }),
    withServer: async (_server, _signal, use) => use(port),
    log: () => {},
  });
  return { requests, app, called, store };
}

test("an app in a Bot's conversation runs a granted read without a card", async (t) => {
  const { requests, app, called } = await botRequests(t);
  const outcome = await requests.callTool(CHAT, app.id, { name: "get_forecast", arguments: {} });
  assert.equal(outcome.status, "result");
  assert.deepEqual(called, ["get_forecast"]);
});

test("an app's change in a Bot's conversation shows the card to the person", async (t) => {
  const { requests, app, called } = await botRequests(t);
  const outcome = await requests.callTool(CHAT, app.id, { name: "book", arguments: { n: 2 } });
  assert.equal(outcome.status, "approval");
  assert.deepEqual(called, []);
  if (outcome.status !== "approval") return;
  const ran = await requests.confirmTool(CHAT, app.id, outcome.approval.approvalId);
  assert.equal(ran.status, "result");
  assert.deepEqual(called, ["book"]);
});

test("a hook's Ask or a rules page Ask makes even a Bot's read show the card; a hook's Allow does not skip it for a change", async (t) => {
  for (const policy of [{ hook: { kind: "ask" } }, { pageRule: "ask" }] as Policy[]) {
    const { requests, app, called } = await botRequests(t, policy);
    const outcome = await requests.callTool(CHAT, app.id, { name: "get_forecast", arguments: {} });
    assert.equal(outcome.status, "approval", JSON.stringify(policy));
    assert.deepEqual(called, []);
  }
  const { requests, app } = await botRequests(t, { hook: { kind: "allow" } });
  const outcome = await requests.callTool(CHAT, app.id, { name: "book", arguments: {} });
  assert.equal(outcome.status, "approval");
});

test("Block stays blocked in a Bot's conversation: a hook's deny, a Block rule, a Block in words", async (t) => {
  const cases: [Policy, string, RegExp][] = [
    [{ hook: { kind: "block", reason: "Blocked by hook guard." } }, "get_forecast", /guard/u],
    [{ pageRule: "block" }, "get_forecast", /Block rule/u],
    [
      {
        pageText: [
          {
            id: "words",
            target: { kind: "text", text: "book a table" },
            decision: "block",
            owner: { kind: "bot", botId: BOT },
            createdAt: "2026-12-01T00:00:00.000Z",
          } as ApprovalRule,
        ],
      },
      "book",
      /Block rule/u,
    ],
  ];
  for (const [policy, name, reason] of cases) {
    const { requests, app, called } = await botRequests(t, policy);
    await assert.rejects(
      requests.callTool(CHAT, app.id, { name, arguments: {} }),
      reason,
      JSON.stringify(policy),
    );
    assert.deepEqual(called, []);
  }
});

test("a change the Bot's rules hand off to the person is refused, not carded", async (t) => {
  const handOff: BotRule = {
    id: "custom.notes",
    text: "send a note",
    behavior: "hand_off",
    locked: false,
  };
  const { requests, app, called } = await botRequests(t, { ownRules: [handOff] });
  await assert.rejects(
    requests.callTool(CHAT, app.id, { name: "send_note", arguments: { text: "hi" } }),
    /leave this to you/u,
  );
  assert.deepEqual(called, []);
});

test("an app reaches only servers and tools the Bot is allowed to use", async (t) => {
  const { requests, app, store, called } = await botRequests(t);
  // A tool the server offers but the Bot's grant does not list.
  const unlisted = { ...AUTHORITY, connections: [{ ...AUTHORITY.connections[0]!, tools: [] }] };
  assert.equal(mcpAppBotAllowsServer(unlisted, "server-a"), true);
  await assert.rejects(
    mcpAppBotToolFacts({
      authority: unlisted,
      serverId: "server-a",
      remoteName: "get_forecast",
      agentToolName: "weather__get_forecast",
      tool: TOOLS[0]!,
      args: {},
      preToolUse: async () => ({ kind: "none" }),
      pageRule: async () => undefined,
      ownRules: async () => [],
      pageTextRules: async () => [],
    }),
    /isn't allowed to use that tool/u,
  );
  // An app whose server the Bot may not use can't open or call at all.
  const other = await store.add(CHAT, {
    generationId: "bot-turn-2",
    toolCallId: "call-2",
    serverId: "server-b",
    serverName: "Mail",
    resourceUri: "ui://mail/inbox",
    tool: { name: "inbox" },
    toolInput: {},
    toolResult: { content: [] },
    csp: { connectDomains: [], resourceDomains: [] },
    html: "<p>Mail</p>",
  });
  await assert.rejects(
    requests.callTool(CHAT, other.id, { name: "get_forecast", arguments: {} }),
    /isn't allowed/u,
  );
  await assert.rejects(requests.open(CHAT, other.id), /isn't allowed/u);
  assert.deepEqual(called, []);
  assert.ok(app.id);
});

// ---------------------------------------------------------------------------
// Delete

test("deleting a Bot removes its conversation's apps, and a late app can't land after", async (t) => {
  const { store, app } = await botRequests(t);
  await store.deleteChat(CHAT);
  assert.deepEqual(await store.list(CHAT), []);
  await assert.rejects(store.get(CHAT, app.id));
  await assert.rejects(
    store.add(CHAT, {
      generationId: "bot-turn-3",
      toolCallId: "late",
      serverId: "server-a",
      serverName: "Weather",
      resourceUri: URI,
      tool: { name: "get_forecast" },
      toolInput: {},
      toolResult: { content: [] },
      csp: { connectDomains: [], resourceDomains: [] },
      html: "<p>Late</p>",
    }),
  );
});

test("the sweep after a crash removes a deleted Bot's apps and keeps a live Bot's and chats'", async (t) => {
  const store = await tempStore(t);
  const add = (chatId: string) =>
    store.add(chatId, {
      generationId: "g",
      toolCallId: "c",
      serverId: "server-a",
      serverName: "Weather",
      resourceUri: URI,
      tool: { name: "get_forecast" },
      toolInput: {},
      toolResult: { content: [] },
      csp: { connectDomains: [], resourceDomains: [] },
      html: "<p>x</p>",
    });
  await add(mcpAppBotChatId("gone"));
  await add(mcpAppBotChatId("kept"));
  await add("chat-1");
  const removed = await store.sweep((chatId) =>
    mcpAppOwnerExists(chatId, {
      chat: async (id) => id === "chat-1",
      bot: async (id) => id === "kept",
    }),
  );
  assert.equal(removed, 1);
  assert.equal((await store.list(mcpAppBotChatId("gone"))).length, 0);
  assert.equal((await store.list(mcpAppBotChatId("kept"))).length, 1);
  assert.equal((await store.list("chat-1")).length, 1);
});
