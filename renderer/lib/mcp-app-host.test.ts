import assert from "node:assert/strict";
import test from "node:test";
import { MCP_APP_LIMITS, MCP_APP_PROTOCOL_VERSION } from "../shared/mcp-apps";
import { createMcpAppHost, MCP_APP_ERROR, type McpAppHostOptions } from "./mcp-app-host";

type Posted = Record<string, unknown> & {
  id?: unknown;
  method?: string;
  params?: unknown;
  result?: Record<string, unknown>;
  error?: { code: number; message: string };
};

function harness(overrides: Partial<McpAppHostOptions> = {}) {
  const posted: Posted[] = [];
  let theme = "light";
  const calls: string[] = [];
  const host = createMcpAppHost({
    view: {
      toolInput: { city: "Paris" },
      toolResult: { content: [{ type: "text", text: "Sunny" }] },
      csp: { connectDomains: ["https://api.example.com"], resourceDomains: [] },
    },
    hostVersion: "1.2.3",
    post: (message) => posted.push(message as Posted),
    hostContext: () => ({ theme, displayMode: "inline" }),
    callTool: async (name) => {
      calls.push(`tool:${name}`);
      return { content: [] };
    },
    readResource: async () => ({ contents: [] }),
    openLink: async (url) => void calls.push(`link:${url}`),
    sendMessage: async (text) => void calls.push(`message:${text}`),
    updateModelContext: async () => void calls.push("context"),
    requestDisplayMode: async (mode) => {
      calls.push(`mode:${mode}`);
      return "inline";
    },
    downloadFile: async () => void calls.push("download"),
    onSize: (size) => calls.push(`size:${size.height}`),
    onRequestTeardown: () => calls.push("teardown"),
    ...overrides,
  });
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  const request = async (id: number, method: string, params: unknown = {}) => {
    host.receive({ jsonrpc: "2.0", id, method, params });
    await settle();
    return posted.find((message) => message.id === id);
  };
  const initialize = async () => {
    const reply = await request(0, "ui/initialize", {
      appCapabilities: { availableDisplayModes: ["inline", "fullscreen"] },
    });
    host.receive({ jsonrpc: "2.0", method: "ui/notifications/initialized" });
    return reply;
  };
  return {
    host,
    posted,
    calls,
    request,
    initialize,
    settle,
    setTheme: (next: string) => (theme = next),
  };
}

test("nothing but the handshake is answered before ui/initialize", async () => {
  const { request, calls } = harness();
  const reply = await request(1, "tools/call", { name: "book", arguments: {} });
  assert.equal(reply?.error?.code, MCP_APP_ERROR.invalidRequest);
  assert.deepEqual(calls, []);
  const ping = await request(2, "ping");
  assert.deepEqual(ping?.result, {});
});

test("the handshake reports Aiden's capabilities, then sends input and result once", async () => {
  const { initialize, posted, host } = harness();
  const reply = await initialize();
  assert.equal(reply?.result?.protocolVersion, MCP_APP_PROTOCOL_VERSION);
  const capabilities = reply?.result?.hostCapabilities as Record<string, unknown>;
  assert.deepEqual(capabilities.sandbox, {
    csp: { connectDomains: ["https://api.example.com"], resourceDomains: [] },
    permissions: {},
  });
  const methods = posted.map((message) => message.method).filter(Boolean);
  assert.deepEqual(methods, ["ui/notifications/tool-input", "ui/notifications/tool-result"]);
  assert.deepEqual(posted.find((m) => m.method === "ui/notifications/tool-input")?.params, {
    arguments: { city: "Paris" },
  });
  // A second initialized notification does not replay them.
  host.receive({ jsonrpc: "2.0", method: "ui/notifications/initialized" });
  assert.equal(posted.filter((m) => m.method === "ui/notifications/tool-input").length, 1);
});

test("requests reach Aiden only through checked parameters", async () => {
  const { initialize, request, calls } = harness();
  await initialize();
  assert.equal(
    (await request(1, "tools/call", { name: "", arguments: {} }))?.error?.code,
    MCP_APP_ERROR.invalidParams,
  );
  assert.ok((await request(2, "tools/call", { name: "book", arguments: { n: 1 } }))?.result);
  assert.equal(
    (await request(3, "ui/open-link", { url: "javascript:alert(1)" }))?.error?.code,
    MCP_APP_ERROR.invalidParams,
  );
  assert.ok((await request(4, "ui/open-link", { url: "https://example.com/" }))?.result);
  assert.equal(
    (await request(5, "ui/message", { role: "assistant", content: [{ type: "text", text: "x" }] }))
      ?.error?.code,
    MCP_APP_ERROR.invalidParams,
  );
  assert.equal(
    (await request(6, "sampling/createMessage"))?.error?.code,
    MCP_APP_ERROR.methodNotFound,
  );
  assert.deepEqual(calls, ["tool:book", "link:https://example.com/"]);
});

test("a refused effect answers the app with an error, not silence", async () => {
  const { initialize, request } = harness({
    callTool: async () => {
      throw new Error("The person declined.");
    },
  });
  await initialize();
  const reply = await request(1, "tools/call", { name: "book", arguments: {} });
  assert.deepEqual(reply?.error, { code: MCP_APP_ERROR.refused, message: "The person declined." });
});

test("requests in flight are capped", async () => {
  const { initialize, host, posted, settle } = harness({ callTool: () => new Promise(() => {}) });
  await initialize();
  for (let id = 1; id <= MCP_APP_LIMITS.pendingRequests + 1; id += 1)
    host.receive({ jsonrpc: "2.0", id, method: "tools/call", params: { name: "slow" } });
  await settle();
  const last = posted.find((message) => message.id === MCP_APP_LIMITS.pendingRequests + 1);
  assert.equal(last?.error?.message, "Too many requests in flight.");
});

test("tool calls are rate limited per app over a sliding window", async () => {
  let clock = 0;
  const { initialize, request, calls } = harness({ now: () => clock });
  await initialize();
  for (let id = 1; id <= MCP_APP_LIMITS.toolCalls; id += 1)
    assert.ok((await request(id, "tools/call", { name: "look", arguments: {} }))?.result);
  const refused = await request(100, "tools/call", { name: "look", arguments: {} });
  assert.equal(refused?.error?.code, MCP_APP_ERROR.refused);
  assert.equal(calls.filter((call) => call === "tool:look").length, MCP_APP_LIMITS.toolCalls);
  clock += MCP_APP_LIMITS.toolCallWindowMs;
  assert.ok((await request(101, "tools/call", { name: "look", arguments: {} }))?.result);
});

test("model context updates are rate limited and collapse into the latest write", async () => {
  let clock = 0;
  const written: unknown[] = [];
  let release: (() => void) | undefined;
  const { initialize, host, posted, settle } = harness({
    now: () => clock,
    updateModelContext: (params) => {
      written.push(params.text);
      return new Promise<void>((resolve) => (release = resolve));
    },
  });
  await initialize();
  for (let id = 1; id <= 4; id += 1)
    host.receive({
      jsonrpc: "2.0",
      id,
      method: "ui/update-model-context",
      params: { text: `v${id}` },
    });
  await settle();
  // The first write runs; v2 and v3 are superseded by v4 and never written.
  assert.deepEqual(written, ["v1"]);
  release?.();
  await settle();
  assert.deepEqual(written, ["v1", "v4"]);
  release?.();
  await settle();
  for (let id = 1; id <= 4; id += 1)
    assert.ok(posted.find((message) => message.id === id)?.result, `update ${id} answered`);

  for (let id = 5; id <= MCP_APP_LIMITS.toolCalls; id += 1) {
    host.receive({ jsonrpc: "2.0", id, method: "ui/update-model-context", params: { text: "x" } });
    await settle();
    release?.();
    await settle();
  }
  host.receive({ jsonrpc: "2.0", id: 99, method: "ui/update-model-context", params: {} });
  await settle();
  assert.equal(posted.find((message) => message.id === 99)?.error?.code, MCP_APP_ERROR.refused);
  clock += MCP_APP_LIMITS.toolCallWindowMs;
  host.receive({ jsonrpc: "2.0", id: 100, method: "ui/update-model-context", params: {} });
  await settle();
  release?.();
  await settle();
  assert.ok(posted.find((message) => message.id === 100)?.result);
});

test("display modes outside what the app declared are answered with the current mode", async () => {
  const { initialize, request, calls } = harness();
  await initialize();
  assert.deepEqual((await request(1, "ui/request-display-mode", { mode: "pip" }))?.result, {
    mode: "inline",
  });
  assert.deepEqual((await request(2, "ui/request-display-mode", { mode: "fullscreen" }))?.result, {
    mode: "inline",
  });
  assert.deepEqual(calls, ["mode:fullscreen"]);
});

test("host context sends only what changed; size and teardown requests reach the frame", async () => {
  const { initialize, host, posted, setTheme, calls } = harness();
  await initialize();
  setTheme("dark");
  host.updateHostContext();
  host.updateHostContext();
  const changes = posted.filter((m) => m.method === "ui/notifications/host-context-changed");
  assert.deepEqual(
    changes.map((m) => m.params),
    [{ theme: "dark" }],
  );
  host.receive({
    jsonrpc: "2.0",
    method: "ui/notifications/size-changed",
    params: { height: 500 },
  });
  host.receive({ jsonrpc: "2.0", method: "ui/notifications/request-teardown" });
  assert.deepEqual(calls, ["size:500", "teardown"]);
});

test("teardown waits for the app's answer, then the session goes quiet", async () => {
  const { initialize, host, posted } = harness();
  await initialize();
  const done = host.teardown();
  const teardown = posted.find((m) => m.method === "ui/resource-teardown");
  assert.ok(teardown);
  host.receive({ jsonrpc: "2.0", id: teardown.id, result: {} });
  await done;
  const before = posted.length;
  host.receive({ jsonrpc: "2.0", id: 9, method: "ping" });
  assert.equal(posted.length, before);
});
