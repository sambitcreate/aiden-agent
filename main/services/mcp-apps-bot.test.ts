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
import {
  createMcpAppBotPolicy,
  mcpAppBotAllowsServer,
  mcpAppBotToolFacts,
  mcpAppBotToolFinished,
  mcpAppOwnerExists,
} from "./mcp-apps-bot.js";
import type { BotRuntimeMcpToolAuthority } from "./bot-runtime-authority.js";
import { botMcpLiveToolGrantFacts } from "./bot-tool-authority.js";
import { mcpRemoteToolDescriptor } from "./mcp-agent-tool-descriptor.js";
import { botSurfaceHooks } from "./agent-surface-hooks.js";
import type { HookDispatcher } from "./hooks/hook-types.js";
import { ApprovalRuleBook, memoryApprovalRuleStore } from "./approval-rules/store.js";
import { createBotRuleStore } from "./bot-rules/store.js";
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
function appTool(name: string, reads: string[] = []): AgentTool {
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
        readResource: async () => {
          reads.push(URI);
          return { contents: [{ uri: URI, mimeType: MCP_APP_MIME_TYPE, text: "<p>Sunny</p>" }] };
        },
      });
      return {
        content: [{ type: "text", text: "Sunny" }],
        details: { [MCP_APP_CAPTURE_DETAIL]: token },
      };
    },
  };
}

/**
 * One Bot turn calling an app's tool, with the runtime's real `toolFinished`
 * wiring (`mcpAppBotToolFinished`, as bot-session-main passes it).
 */
async function botTurn(t: test.TestContext, requestId: string) {
  const store = await tempStore(t);
  const changed: string[] = [];
  const presented: Promise<unknown>[] = [];
  const reads: string[] = [];
  const fauxModels = createFauxModels([
    fauxAssistantMessage([fauxToolCall("weather__get_forecast", { city: "Paris" })], {
      stopReason: "toolUse",
    }),
    fauxAssistantMessage("Here it is."),
  ]);
  const deps = {
    ...recordingDeps({
      tools: [{ tool: appTool("weather__get_forecast", reads), replay: "unsafe" }],
    }),
    toolFinished: mcpAppBotToolFinished((botId, callId, details, { attended }) => {
      presented.push(
        presentBotMcpApp(presenter(store, changed), {
          botId,
          callId,
          details,
          attended,
          now: 5_000,
        }),
      );
    }),
  };
  const { root } = await openBotHarness({ botId: BOT, deps, fauxModels, ctx, t });
  await (await root.submit({ type: "input", content: "Weather?", requestId }, ctx)).wait(ctx);
  await waitFor(() => presented.length === 1);
  await Promise.all(presented);
  const [result] = await botToolResults(root, ctx);
  return { store, changed, reads, result: result! };
}

test("a Bot turn the person sent at the desk stores its app, read now, under the call id", async (t) => {
  const { store, changed, reads, result } = await botTurn(t, crypto.randomUUID());
  const apps = await store.list(CHAT);
  assert.equal(apps.length, 1);
  assert.equal(apps[0]!.toolCallId, result.toolCallId);
  assert.match(apps[0]!.generationId, /^bot-turn-5000-\d+$/u);
  assert.equal(apps[0]!.unattended, undefined);
  assert.deepEqual(reads, [URI]);
  assert.equal((await store.get(CHAT, apps[0]!.id)).html, "<p>Sunny</p>");
  assert.deepEqual(changed, [CHAT]);
  // The model read the tool's own result, not the app.
  assert.deepEqual(result.content, [{ type: "text", text: "Sunny" }]);
});

test("a routine, Telegram, peer or Remote turn's app is kept unread and marked unattended", async (t) => {
  for (const requestId of ["routine:r1", "tg:1:2", "peer:p1", "remote:phone:k1"]) {
    const { store, reads } = await botTurn(t, requestId);
    const [app] = await store.list(CHAT);
    assert.equal(app?.unattended, true, requestId);
    assert.deepEqual(reads, [], `${requestId}: the server is not asked for the app`);
    assert.equal((await store.get(CHAT, app!.id)).html, undefined);
  }
});

test("two apps taken in the same millisecond get their own generation ids", async (t) => {
  const store = await tempStore(t);
  const take = () =>
    presentBotMcpApp(presenter(store), {
      botId: BOT,
      callId: "call_0",
      attended: true,
      now: 9_000,
      details: {
        [MCP_APP_CAPTURE_DETAIL]: recordMcpAppCall({
          serverId: "server-a",
          serverName: "Weather",
          resourceUri: URI,
          tool: { name: "get_forecast" },
          args: {},
          result: { content: [] },
          readResource: async () => ({
            contents: [{ uri: URI, mimeType: MCP_APP_MIME_TYPE, text: "<p>x</p>" }],
          }),
        }),
      },
    });
  const first = await take();
  const second = await take();
  assert.notEqual(first!.generationId, second!.generationId);
  assert.equal((await store.list(CHAT)).length, 2, "the second never replaced the first");
});

test("a Bot tool result without an app token, or an error, stores nothing", async (t) => {
  const store = await tempStore(t);
  assert.equal(
    await presentBotMcpApp(presenter(store), {
      botId: BOT,
      callId: "c1",
      attended: true,
      details: { text: "x" },
    }),
    undefined,
  );
  assert.equal(
    await presentBotMcpApp(presenter(store), {
      botId: BOT,
      callId: "c1",
      attended: true,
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
    inputSchema: { type: "object", properties: { n: { type: "number" } } },
    _meta: { ui: { resourceUri: URI, visibility: ["app"] } },
  },
  {
    name: "send_note",
    description: "Send a note to a friend",
    _meta: { ui: { resourceUri: URI, visibility: ["app"] } },
  },
];

/** The grant the Bot was given for a tool as the server listed it then. */
function grantFor(tool: McpAppListedTool): BotRuntimeMcpToolAuthority {
  const facts = botMcpLiveToolGrantFacts(mcpRemoteToolDescriptor(tool));
  assert.ok(facts);
  return facts;
}

function grant(name: string, effect: "read" | "mutating"): BotRuntimeMcpToolAuthority {
  const facts = grantFor(TOOLS.find((tool) => tool.name === name)!);
  assert.equal(facts.effect, effect);
  return facts;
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
  /** The tools the server lists now (default `TOOLS`). */
  listed?: McpAppListedTool[];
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
    tool: (name) => (policy.listed ?? TOOLS).find((tool) => tool.name === name),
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
    const outcome = await requests.callTool(CHAT, app.id, { name, arguments: {} });
    assert.equal(outcome.status, "refused", JSON.stringify(policy));
    if (outcome.status === "refused") assert.match(outcome.notice, reason);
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
  const outcome = await requests.callTool(CHAT, app.id, {
    name: "send_note",
    arguments: { text: "hi" },
  });
  assert.deepEqual(Object.keys(outcome).sort(), ["notice", "status"]);
  assert.equal(outcome.status, "refused");
  if (outcome.status === "refused") assert.match(outcome.notice, /leave this to you/u);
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

test("a tool whose schema drifted from the Bot's grant is refused, as the Bot's own call would be", async (t) => {
  const drifted = TOOLS.map((tool) =>
    tool.name === "book"
      ? { ...tool, inputSchema: { type: "object", properties: { n: { type: "string" } } } }
      : tool,
  );
  const { requests, app, called } = await botRequests(t, { listed: drifted });
  await assert.rejects(
    requests.callTool(CHAT, app.id, { name: "book", arguments: { n: "2" } }),
    /changed since this Bot was given it/u,
  );
  // An effect that drifted (a read now declared a change) is refused too.
  const effect = TOOLS.map((tool) =>
    tool.name === "get_forecast" ? { ...tool, annotations: { readOnlyHint: false } } : tool,
  );
  const second = await botRequests(t, { listed: effect });
  await assert.rejects(
    second.requests.callTool(CHAT, second.app.id, { name: "get_forecast", arguments: {} }),
    /changed since/u,
  );
  assert.deepEqual([...called, ...second.called], []);
});

test("an unattended Bot app's document is read from its server only when the person opens it", async (t) => {
  const store = await tempStore(t);
  const app = await store.add(CHAT, {
    generationId: "bot-turn-1-1",
    toolCallId: "call-1",
    serverId: "server-a",
    serverName: "Weather",
    resourceUri: URI,
    tool: { name: "get_forecast" },
    toolInput: {},
    toolResult: { content: [] },
    csp: { connectDomains: [], resourceDomains: [] },
    unattended: true,
  });
  const reads: string[] = [];
  const requests = createMcpAppRequests({
    store,
    servers: async () => [{ id: "server-a", name: "Weather", enabled: true }],
    admitChat: async () => {},
    toolFacts: async () => assert.fail("no calls"),
    withServer: async (_server, _signal, use) =>
      use({
        tool: () => undefined,
        agentToolName: (name) => name,
        call: async () => assert.fail("no calls"),
        read: async (uri) => {
          reads.push(uri);
          return {
            contents: [
              {
                uri: URI,
                mimeType: MCP_APP_MIME_TYPE,
                text: "<p>Later</p>",
                _meta: { ui: { csp: { connectDomains: ["https://api.example.com"] } } },
              },
            ],
          };
        },
      }),
    log: () => {},
  });
  assert.deepEqual(reads, []);
  const opened = await requests.open(CHAT, app.id);
  assert.deepEqual(reads, [URI]);
  assert.deepEqual(opened.view.csp.connectDomains, ["https://api.example.com"]);
  assert.equal((await store.get(CHAT, app.id)).html, "<p>Later</p>");
  // Kept: a second open does not ask the server again.
  await requests.open(CHAT, app.id);
  assert.deepEqual(reads, [URI]);
});

test("the Bot's app policy reads its hooks, rules page and own rules under a fresh admission each call", async (t) => {
  const profileDir = await fs.mkdtemp(path.join(os.tmpdir(), "mcp-apps-bot-rules-"));
  t.after(() => fs.rm(profileDir, { recursive: true, force: true }));
  const book = new ApprovalRuleBook(memoryApprovalRuleStore());
  const ownRules = createBotRuleStore({ profileDir, knownBot: async () => true });
  const seen: Array<{ event: string; context: unknown }> = [];
  let answer: "deny" | "ask" | undefined;
  const dispatcher: HookDispatcher = {
    hasHooks: () => true,
    dispatch: async (event, _payload, context) => {
      seen.push({ event, context });
      return answer
        ? { ranHooks: ["guard"], decision: answer, reason: "RAW", reasonForModel: "no paying" }
        : { ranHooks: ["guard"] };
    },
  };
  let authority = { ...AUTHORITY, workingDirectory: "/bots/bot-1" };
  let admissions = 0;
  let unreadable = false;
  const policy = createMcpAppBotPolicy({
    withAuthority: async (botId, use) => {
      admissions += 1;
      assert.equal(botId, BOT);
      return use(authority as never);
    },
    hooks: (botId, folder) => botSurfaceHooks(botId, folder, () => dispatcher),
    approvalRules: async () => {
      if (unreadable) throw new Error("rules file does not parse");
      return book.list();
    },
    botRules: (botId) => ownRules.rules(botId),
  });
  const facts = (name: string, args: Record<string, unknown> = { n: 2 }) =>
    policy.toolFacts(BOT, {
      serverId: "server-a",
      remoteName: name,
      agentToolName: `weather__${name}`,
      tool: TOOLS.find((tool) => tool.name === name)!,
      args,
      signal: new AbortController().signal,
    });

  // A plain read: nothing asks, and the Bot's hooks ran in its folder with its scopes.
  const read = await facts("get_forecast");
  assert.deepEqual(read.hook, { kind: "none" });
  assert.equal(read.pageRule, undefined);
  assert.deepEqual(read.bot, { mutating: false, ruled: "allowed" });
  assert.equal(read.workspaceId, "bot-home");
  assert.equal(seen[0]?.event, "PreToolUse");
  assert.equal((seen[0]?.context as { cwd?: string }).cwd, "/bots/bot-1");
  assert.deepEqual((seen[0]?.context as { scopes?: unknown }).scopes, [
    { kind: "global" },
    { kind: "bot", botId: BOT },
  ]);

  // The hook's deny and ask, as the Bot's own call would meet them.
  answer = "deny";
  assert.equal((await facts("get_forecast")).hook.kind, "block");
  answer = "ask";
  assert.deepEqual((await facts("get_forecast")).hook, { kind: "ask" });
  answer = undefined;

  // Settings → Approvals: a site rule matches a tool call's url argument.
  await book.add({
    target: { kind: "site", host: "blocked.example" },
    decision: "block",
    owner: { kind: "mac" },
  });
  assert.equal(
    (await facts("get_forecast", { url: "https://blocked.example/account" })).pageRule,
    "block",
  );

  // Settings → Approvals: a rule for this connector tool, and Block words.
  await book.add({
    target: { kind: "connector-tool", serverId: "server-a", tool: "get_forecast" },
    decision: "block",
    owner: { kind: "mac" },
  });
  assert.equal((await facts("get_forecast")).pageRule, "block");
  await book.add({
    target: { kind: "text", text: "book a table" },
    decision: "block",
    owner: { kind: "mac" },
  });
  assert.equal((await facts("book")).bot?.ruled, "block");

  // The Bot's own rules: "Do it myself" hands the change to the person.
  const view = await ownRules.get(BOT);
  const added = await ownRules.update(BOT, view.revision, {
    type: "add_custom",
    text: "send a note",
    behavior: "hand_off",
  });
  assert.equal(added.ok, true);
  assert.equal((await facts("send_note")).bot?.ruled, "hand_off");

  // A rules book that can't be read asks for reads and mutating tools without throwing raw parse errors.
  unreadable = true;
  assert.equal((await facts("get_forecast")).pageRule, "unreadable");
  assert.equal((await facts("book")).pageRule, "unreadable");
  unreadable = false;

  // Every request is admitted afresh: access taken away meanwhile refuses the next.
  const before = admissions;
  assert.deepEqual([...(await policy.allowedServers(BOT, ["server-a", "server-b"]))], ["server-a"]);
  await policy.admit(BOT, "server-a");
  authority = { ...authority, connections: [] } as typeof authority;
  await assert.rejects(policy.admit(BOT, "server-a"), /isn't allowed/u);
  await assert.rejects(facts("get_forecast"), /isn't allowed/u);
  assert.deepEqual([...(await policy.allowedServers(BOT, ["server-a"]))], []);
  assert.equal(admissions - before, 5);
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
