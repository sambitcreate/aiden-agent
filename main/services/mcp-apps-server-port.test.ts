import assert from "node:assert/strict";
import test from "node:test";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
  ReadResourceRequestSchema,
} from "@modelcontextprotocol/sdk/types.js";
import { MCP_APP_MIME_TYPE } from "../../renderer/shared/mcp-apps.js";
import { createMcpClient, type McpRequester } from "./mcp-client.js";
import { connectSdkServer } from "./mcp-test-support.js";
import { createMcpToolCallGuard } from "./mcp-tool-inventory.js";
import { mcpAgentToolNames } from "./mcp-tool-identity.js";
import { createMcpAppServerPort } from "./mcp-apps-server-port.js";

const URI = "ui://weather/forecast";
const TOOLS = [
  {
    name: "get_forecast",
    inputSchema: { type: "object" as const },
    _meta: { ui: { resourceUri: URI } },
  },
  {
    name: "book",
    inputSchema: {
      type: "object" as const,
      properties: { party: { type: "number" } },
      required: ["party"],
    },
    _meta: { ui: { resourceUri: URI, visibility: ["app"] } },
  },
];

async function connected(t: test.TestContext) {
  const server = new Server(
    { name: "weather", version: "1" },
    { capabilities: { tools: {}, resources: {} } },
  );
  const calls: string[] = [];
  server.setRequestHandler(ListToolsRequestSchema, async () => ({ tools: TOOLS }));
  server.setRequestHandler(CallToolRequestSchema, async ({ params }) => {
    calls.push(`${params.name}:${JSON.stringify(params.arguments ?? {})}`);
    return { content: [{ type: "text", text: "ok" }] };
  });
  server.setRequestHandler(ReadResourceRequestSchema, async ({ params }) => ({
    contents: [{ uri: params.uri, mimeType: MCP_APP_MIME_TYPE, text: "<p>app</p>" }],
  }));
  const client = createMcpClient("aiden-test", undefined, { apps: true });
  await client.connect(await connectSdkServer(server));
  t.after(async () => {
    await client.close();
    await server.close();
  });
  return { client: client as McpRequester, calls };
}

function port(
  client: McpRequester,
  options: { signal?: AbortSignal; current?: () => boolean; lives?: string[] } = {},
) {
  const server = { id: "server-a", name: "Weather" };
  const configured = [server, { id: "server-b", name: "Calendar" }];
  return createMcpAppServerPort({
    server,
    configured,
    tools: TOOLS,
    guard: createMcpToolCallGuard(TOOLS),
    withLive: (run) => {
      options.lives?.push("live");
      return run(client);
    },
    signal: options.signal ?? new AbortController().signal,
    assertCurrent: () => {
      if (options.current && !options.current()) throw new Error("The connector changed.");
    },
  });
}

test("the app server port calls and reads through the live connection, guarded", async (t) => {
  const { client, calls } = await connected(t);
  const lives: string[] = [];
  const appPort = port(client, { lives });
  assert.equal(appPort.tool("book")?.name, "book");
  assert.equal(appPort.tool("missing"), undefined);
  // Hooks and approval rules see the same name the model's tool has.
  const modelNames = mcpAgentToolNames(
    { id: "server-a", name: "Weather" },
    [
      { id: "server-a", name: "Weather" },
      { id: "server-b", name: "Calendar" },
    ],
    TOOLS.map((tool) => tool.name),
  );
  assert.equal(appPort.agentToolName("book"), modelNames.get("book"));
  assert.match(appPort.agentToolName("book"), /__book$/u);

  const result = (await appPort.call("book", { party: 2 })) as { content?: unknown[] };
  assert.equal(result.content?.length, 1);
  assert.deepEqual(calls, ['book:{"party":2}']);
  const read = (await appPort.read(URI)) as { contents: Array<{ text?: string }> };
  assert.equal(read.contents[0]?.text, "<p>app</p>");
  assert.deepEqual(lives, ["live", "live"]);

  // A tool the server never listed is refused before anything is sent.
  await assert.rejects(appPort.call("drop_tables", {}));
  assert.deepEqual(calls, ['book:{"party":2}']);
});

test("the app server port stops when the request is cancelled or the connector changed", async (t) => {
  const { client, calls } = await connected(t);
  const aborted = new AbortController();
  aborted.abort();
  await assert.rejects(port(client, { signal: aborted.signal }).call("book", { party: 1 }));
  let current = true;
  const changing = port(client, { current: () => current });
  current = false;
  await assert.rejects(changing.call("book", { party: 1 }), /connector changed/u);
  await assert.rejects(changing.read(URI), /connector changed/u);
  assert.deepEqual(calls, []);
});
