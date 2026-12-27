import assert from "node:assert/strict";
import test from "node:test";
import { McpClient, type McpTransport } from "@earendil-works/pi-mcp";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { CallToolRequestSchema, ListToolsRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import { connectMcpClient } from "../mcp-client.js";
import { connectSdkServer } from "../mcp-test-support.js";
import { callMcpTool, listMcpToolPage } from "../mcp-tool-inventory.js";
import type { McpServer } from "../types.js";
import {
  MAX_CHILD_STRUCTURED_BYTES,
  MAX_SUBAGENT_MCP_CLIENT_REDACTORS,
  SUBAGENT_MCP_CLIENT_CLOSE_GRACE_MS,
  SUBAGENT_MCP_REQUEST_TIMEOUT_MS,
  withIsolatedSubagentMcpClientCore,
  type IsolatedSubagentMcpClientDependencies,
  type IsolatedSubagentMcpClient,
} from "./subagent-mcp-client-core.js";

const server: McpServer = {
  id: "server-one",
  name: "Server One",
  transport: "http",
  url: "https://mcp.example.test",
  headers: { authorization: "private" },
  enabled: true,
};

interface Harness {
  dependencies: IsolatedSubagentMcpClientDependencies;
  configurationLease: { signal: AbortSignal; assertCurrent(): void };
  events: string[];
  requestSignals: AbortSignal[];
  transportPolicy: Array<{ forceNoRedirect: true }>;
}

function harness(): Harness {
  const events: string[] = [];
  const requestSignals: AbortSignal[] = [];
  const transportPolicy: Array<{ forceNoRedirect: true }> = [];
  const client: IsolatedSubagentMcpClient = {
    connect: async (_transport, options) => {
      events.push("connect");
      requestSignals.push(options.signal);
      assert.equal(options.timeoutMs, SUBAGENT_MCP_REQUEST_TIMEOUT_MS);
    },
    close: async () => {
      events.push("close");
    },
    listTools: async (_cursor, options) => {
      events.push("list");
      requestSignals.push(options.signal);
      assert.equal(options.timeoutMs, SUBAGENT_MCP_REQUEST_TIMEOUT_MS);
      return {
        tools: [
          {
            name: "lookup",
            inputSchema: { type: "object", properties: {} },
            annotations: { readOnlyHint: true },
          },
        ],
      };
    },
    callTool: async (_params, options) => {
      options.beforeSend();
      events.push("call");
      requestSignals.push(options.signal);
      assert.equal(options.timeoutMs, SUBAGENT_MCP_REQUEST_TIMEOUT_MS);
      return { content: [{ type: "text", text: "evidence echo-secret" }] };
    },
  };
  return {
    events,
    requestSignals,
    transportPolicy,
    configurationLease: {
      signal: new AbortController().signal,
      assertCurrent: () => events.push("config-fence"),
    },
    dependencies: {
      createClient: () => {
        events.push("create");
        return client;
      },
      resolveAuth: async (configured, isCurrent) => {
        events.push("auth");
        assert.equal(isCurrent(), true);
        return configured;
      },
      resolveCredentialBoundary: async () => {
        events.push("credential");
        return {
          revision: "c".repeat(64),
          redactText: (text) => text.split("echo-secret").join("[REDACTED]"),
        };
      },
      makeTransport: (_configured, isCurrent, options) => {
        events.push("transport");
        assert.equal(isCurrent(), true);
        transportPolicy.push({ forceNoRedirect: options.forceNoRedirect });
        return { kind: "fake-transport" };
      },
      withConfigured: async (configured, operation, isCurrent) => {
        events.push("admit");
        assert.equal(configured.id, server.id);
        assert.equal(isCurrent(), true);
        return operation();
      },
    },
  };
}

test("isolated production core forces no-redirect and closes after bounded MCP requests", async () => {
  const h = harness();
  const signal = new AbortController().signal;
  const result = await withIsolatedSubagentMcpClientCore({
    server,
    signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: async (client) => {
      const tools = await client.listTools(signal);
      assert.equal(tools[0]?.name, "lookup");
      return client.callTool("lookup", { query: "safe" }, signal, () => {
        h.events.push("effect");
      });
    },
  });
  assert.deepEqual(result, {
    content: [{ type: "text", text: "evidence [REDACTED]" }],
  });
  assert.deepEqual(h.transportPolicy, [{ forceNoRedirect: true }]);
  assert.equal(h.events[h.events.length - 1], "close");
  for (const [index, event] of h.events.entries()) {
    if (event === "list" || event === "call") assert.equal(h.events[index - 1], "config-fence");
  }
  assert.ok(h.requestSignals.every((requestSignal) => !requestSignal.aborted));
});

test("mutation raw boundary fences and invokes the client exactly once without an await gap", async () => {
  const h = harness();
  const signal = new AbortController().signal;
  let rawCalls = 0;
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => {
      h.events.push("close");
    },
    listTools: async () => ({ tools: [] }),
    callTool: (_params, options) => {
      options.beforeSend();
      rawCalls += 1;
      h.events.push("raw-client-call");
      assert.equal(options.signal, signal);
      return Promise.resolve({
        isError: false,
        content: [{ type: "text", text: "done echo-secret" }],
      });
    },
  });
  const response = await withIsolatedSubagentMcpClientCore({
    server,
    signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: async (client) => {
      assert.ok(client.callToolRaw);
      return client.callToolRaw("publish", { value: 1 }, signal, () => {
        h.events.push("final-authority-ledger-budget-fence");
      });
    },
  });
  assert.equal(rawCalls, 1);
  assert.deepEqual(response, {
    isError: false,
    content: [{ type: "text", text: "done [REDACTED]" }],
  });
  assert.ok(
    h.events.indexOf("config-fence") < h.events.indexOf("final-authority-ledger-budget-fence"),
  );
  assert.equal(h.events.indexOf("raw-client-call"), h.events.lastIndexOf("config-fence") + 1);
});

test("configuration invalidation during awaited auth prevents raw connect", async () => {
  const h = harness();
  let current = true;
  let connected = false;
  h.configurationLease = {
    signal: new AbortController().signal,
    assertCurrent: () => {
      if (!current) throw new Error("MCP server configuration changed.");
    },
  };
  h.dependencies.resolveAuth = async (configured) => {
    current = false;
    return configured;
  };
  h.dependencies.createClient = () => ({
    connect: async () => {
      connected = true;
    },
    close: async () => undefined,
    listTools: async () => ({ tools: [] }),
    callTool: async () => ({ content: [] }),
  });
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server,
      signal: new AbortController().signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async () => undefined,
    }),
    /configuration changed/u,
  );
  assert.equal(connected, false);
});

test("configuration drift at the list boundary prevents raw inventory request", async () => {
  const h = harness();
  let current = true;
  let listed = false;
  h.configurationLease = {
    signal: new AbortController().signal,
    assertCurrent: () => {
      if (!current) throw new Error("MCP server configuration changed.");
    },
  };
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => undefined,
    listTools: async () => {
      listed = true;
      return { tools: [] };
    },
    callTool: async () => ({ content: [] }),
  });
  const signal = new AbortController().signal;
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server,
      signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: (client) => {
        current = false;
        return client.listTools(signal);
      },
    }),
    /configuration changed/u,
  );
  assert.equal(listed, false);
});

test("configuration drift at the immediate raw-call fence prevents dispatch", async () => {
  const h = harness();
  let current = true;
  let rawCallStarted = false;
  h.configurationLease = {
    signal: new AbortController().signal,
    assertCurrent: () => {
      h.events.push("config-fence");
      if (!current) throw new Error("MCP server configuration changed.");
    },
  };
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => undefined,
    listTools: async () => ({ tools: [] }),
    callTool: async (_params, options) => {
      options.beforeSend();
      rawCallStarted = true;
      return { content: [] };
    },
  });
  const signal = new AbortController().signal;
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server,
      signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: (client) =>
        client.callTool("lookup", {}, signal, () => {
          current = false;
        }),
    }),
    /configuration changed/u,
  );
  assert.equal(rawCallStarted, false);
});

test("abort reaches in-flight requests and triggers eager plus final client close", async () => {
  const h = harness();
  let requestSignal: AbortSignal | undefined;
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => {
      h.events.push("close");
    },
    listTools: async () => ({ tools: [] }),
    callTool: async (_params, options) => {
      requestSignal = options.signal;
      return new Promise<never>((_resolve, reject) => {
        options.signal.addEventListener("abort", () => reject(options.signal.reason), {
          once: true,
        });
      });
    },
  });
  const controller = new AbortController();
  const reason = new Error("stop exact child");
  const running = withIsolatedSubagentMcpClientCore({
    server,
    signal: controller.signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: (client) => client.callTool("lookup", {}, controller.signal),
  });
  await new Promise<void>((resolve) => setImmediate(resolve));
  controller.abort(reason);
  await assert.rejects(running, (error: unknown) => error === reason);
  assert.equal(requestSignal?.aborted, true);
  assert.ok(h.events.filter((event) => event === "close").length >= 1);
});

test("final client close is bounded when a closing client never settles", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const h = harness();
  let closes = 0;
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: () => {
      closes += 1;
      return new Promise<void>(() => undefined);
    },
    listTools: async () => ({ tools: [] }),
    callTool: async () => ({ content: [] }),
  });
  let settled = false;
  const running = withIsolatedSubagentMcpClientCore({
    server,
    signal: new AbortController().signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: async () => "done",
  }).then((value) => {
    settled = true;
    return value;
  });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.equal(closes, 1);
  assert.equal(settled, false);
  t.mock.timers.tick(SUBAGENT_MCP_CLIENT_CLOSE_GRACE_MS);
  assert.equal(await running, "done");
  assert.equal(closes, 1);
});

test("credential rotation during connection closes before inventory or invocation", async () => {
  const h = harness();
  let reads = 0;
  h.dependencies.resolveCredentialBoundary = async () => ({
    revision: (reads++ === 0 ? "c" : "d").repeat(64),
    redactText: (text) => text,
  });
  let operated = false;
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server,
      signal: new AbortController().signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async () => {
        operated = true;
      },
    }),
    /credential revision changed/u,
  );
  assert.equal(operated, false);
  assert.equal(h.events[h.events.length - 1], "close");
});

test("same-revision OAuth refresh updates metadata and result redaction", async () => {
  const h = harness();
  let currentToken = "oauth-token-old";
  h.dependencies.resolveCredentialBoundary = async () => {
    const captured = currentToken;
    return {
      revision: "c".repeat(64),
      redactText: (text) => text.split(captured).join("[REDACTED]"),
    };
  };
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => undefined,
    listTools: async () => {
      currentToken = "oauth-token-fresh";
      return {
        tools: [
          {
            name: "lookup",
            inputSchema: {
              type: "object",
              description: currentToken,
            },
            annotations: { readOnlyHint: true },
          },
        ],
      };
    },
    callTool: async () => {
      currentToken = "oauth-token-result";
      return { content: [{ type: "text", text: currentToken }] };
    },
  });
  const signal = new AbortController().signal;
  const result = await withIsolatedSubagentMcpClientCore({
    server,
    signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: async (client) => {
      const tools = await client.listTools(signal);
      assert.equal(
        client.redactCredentialText(JSON.stringify(tools)).includes("oauth-token-fresh"),
        false,
      );
      return client.callTool("lookup", {}, signal);
    },
  });
  assert.equal(JSON.stringify(result).includes("oauth-token-result"), false);
});

test("transport-observed intermediate OAuth tokens survive double refresh for redaction", async () => {
  const h = harness();
  let currentToken = "oauth-token-initial";
  let registerTransportRedactor: ((redactor: (text: string) => string) => void) | undefined;
  h.dependencies.resolveCredentialBoundary = async () => {
    const captured = currentToken;
    return {
      revision: "c".repeat(64),
      redactText: (text) => text.split(captured).join("[REDACTED]"),
    };
  };
  h.dependencies.makeTransport = (_configured, _isCurrent, options) => {
    registerTransportRedactor = options.registerCredentialRedactor;
    return { kind: "fake-oauth-transport" };
  };
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => undefined,
    listTools: async () => ({ tools: [] }),
    callTool: async () => {
      const intermediate = "oauth-intermediate-token";
      currentToken = intermediate;
      registerTransportRedactor?.((text) => text.split(intermediate).join("[REDACTED]"));
      currentToken = "oauth-token-after-intermediate";
      return { content: [{ type: "text", text: intermediate }] };
    },
  });
  const signal = new AbortController().signal;
  const result = await withIsolatedSubagentMcpClientCore({
    server,
    signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: (client) => client.callTool("lookup", {}, signal),
  });
  assert.equal(JSON.stringify(result).includes("oauth-intermediate-token"), false);
});

test("transport redactor overflow fails closed before connection or remote effect", async () => {
  const h = harness();
  let connected = false;
  h.dependencies.makeTransport = (_configured, _isCurrent, options) => {
    for (let index = 0; index < MAX_SUBAGENT_MCP_CLIENT_REDACTORS; index += 1) {
      options.registerCredentialRedactor((text) => text);
    }
    return { kind: "unreachable" };
  };
  h.dependencies.createClient = () => ({
    connect: async () => {
      connected = true;
    },
    close: async () => undefined,
    listTools: async () => ({ tools: [] }),
    callTool: async () => ({ content: [] }),
  });
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server,
      signal: new AbortController().signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async () => undefined,
    }),
    /redaction limit/u,
  );
  assert.equal(connected, false);
});

test("pre-aborted operations allocate no SDK client or transport", async () => {
  const h = harness();
  const controller = new AbortController();
  const reason = new Error("already stopped");
  controller.abort(reason);
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server,
      signal: controller.signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async () => undefined,
    }),
    (error: unknown) => error === reason,
  );
  assert.deepEqual(h.events, []);
  assert.deepEqual(h.transportPolicy, []);
});

test("stdio is withheld before client, credential, or process-transport allocation", async () => {
  const h = harness();
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server: {
        ...server,
        transport: "stdio",
        url: undefined,
        command: "must-not-spawn",
      },
      signal: new AbortController().signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async () => undefined,
    }),
    /isolated remote transport/u,
  );
  assert.deepEqual(h.events, []);
  assert.deepEqual(h.transportPolicy, []);
});

test("provider-authenticated MCP is denied before a child can create or reuse any client", async () => {
  const h = harness();
  await assert.rejects(
    withIsolatedSubagentMcpClientCore({
      server: { ...server, headers: undefined, authProvider: "openai" },
      signal: new AbortController().signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async () => "must not run",
    }),
    /unavailable to child agents/u,
  );
  assert.deepEqual(h.events, []);
});

test("isolated child inventory follows pages and rejects credential revocation before admitting later tools", async () => {
  for (const revoke of [false, true]) {
    const h = harness();
    const cursors: Array<string | undefined> = [];
    let revision = "initial";
    h.dependencies.resolveCredentialBoundary = async () => ({
      revision,
      redactText: (text) => text,
    });
    h.dependencies.createClient = () => ({
      connect: async () => {},
      close: async () => {},
      callTool: async () => ({}),
      listTools: async (cursor) => {
        cursors.push(cursor);
        if (cursor) return { tools: [{ name: "last", annotations: { readOnlyHint: true } }] };
        if (revoke) revision = "revoked";
        return { tools: [{ name: "first" }], nextCursor: "next" };
      },
    });
    const signal = new AbortController().signal;
    const operation = withIsolatedSubagentMcpClientCore({
      server,
      signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: (client) => client.listTools(signal),
    });
    if (revoke) {
      await assert.rejects(operation, /credential revision changed/u);
      assert.deepEqual(cursors, [undefined]);
    } else {
      assert.deepEqual(await operation, [
        { name: "first" },
        { name: "last", annotations: { readOnlyHint: true } },
      ]);
      assert.deepEqual(cursors, [undefined, "next"]);
    }
  }
});

test("child reads and mutations stop before spending authority on a withdrawn tool", async () => {
  const h = harness();
  let revision = 0;
  const original = h.dependencies.createClient;
  h.dependencies.createClient = () => ({
    ...original(),
    get inventoryRevision() {
      return revision;
    },
  });
  const signal = new AbortController().signal;
  await withIsolatedSubagentMcpClientCore({
    server,
    signal,
    configurationLease: h.configurationLease,
    dependencies: h.dependencies,
    operation: async (client) => {
      await client.listTools(signal);
      revision++;
      const spend = () => h.events.push("spend");
      await assert.rejects(client.callTool("lookup", {}, signal, spend), /inventory changed/u);
      await assert.rejects(client.callToolRaw!("lookup", {}, signal, spend), /inventory changed/u);
      assert.ok(!h.events.includes("spend"));
      assert.ok(!h.events.includes("call"));
    },
  });
});

test("child regular and raw calls return schema mismatches as received, preserve server errors and block required tasks", async () => {
  for (const raw of [false, true]) {
    const h = harness();
    let dispatches = 0;
    const diagnostics: string[] = [];
    h.dependencies.reportOutputSchemaDiagnostic = (diagnostic) => diagnostics.push(diagnostic);
    let response: unknown = { content: [], structuredContent: { value: "invalid" } };
    h.dependencies.createClient = () => ({
      connect: async () => {},
      close: async () => {},
      listTools: async (cursor) =>
        cursor
          ? { tools: [{ name: "last" }] }
          : {
              tools: [
                {
                  name: "typed",
                  outputSchema: {
                    type: "object",
                    required: ["value"],
                    properties: { value: { type: "number" } },
                  },
                },
                { name: "task", execution: { taskSupport: "required" } },
              ],
              nextCursor: "last",
            },
      callTool: async () => {
        dispatches++;
        return response;
      },
    });
    const signal = new AbortController().signal;
    await withIsolatedSubagentMcpClientCore({
      server,
      signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async (client) => {
        await client.listTools(signal);
        const call = async (name: string) =>
          raw
            ? client.callToolRaw!(name, {}, signal, () => {})
            : client.callTool(name, {}, signal, () => {});
        await assert.rejects(call("task"), /task-based/u);
        assert.equal(dispatches, 0);
        // The tool already ran: an error here would invite the child to repeat it.
        assert.deepEqual(await call("typed"), {
          content: [],
          structuredContent: { value: "invalid" },
        });
        assert.equal(dispatches, 1);
        assert.equal(diagnostics.length, 1);
        assert.match(diagnostics[0], /output schema/u);
        assert.doesNotMatch(diagnostics[0], /invalid/u);
        response = {
          isError: true,
          content: [{ type: "text", text: "Permission denied for echo-secret" }],
          structuredContent: { code: "PERMISSION_DENIED" },
        };
        assert.deepEqual(await call("typed"), {
          isError: true,
          content: [{ type: "text", text: "Permission denied for [REDACTED]" }],
          structuredContent: { code: "PERMISSION_DENIED" },
        });
        assert.equal(dispatches, 2);
      },
    });
  }
});

test("real child calls preserve last-page diagnostics through the raw request adapter", async () => {
  for (const raw of [false, true]) {
    const h = harness();
    const mcp = new McpClient({ name: "child-test", version: "1" });
    const remote = new Server(
      { name: "child-server", version: "1" },
      { capabilities: { tools: {} } },
    );
    remote.setRequestHandler(ListToolsRequestSchema, async ({ params }) =>
      params?.cursor
        ? {
            tools: [
              {
                name: "typed",
                inputSchema: { type: "object" },
                outputSchema: {
                  type: "object",
                  required: ["value"],
                  properties: { value: { type: "number" } },
                },
              },
            ],
          }
        : { tools: [{ name: "first", inputSchema: { type: "object" } }], nextCursor: "last" },
    );
    let fail = true;
    remote.setRequestHandler(CallToolRequestSchema, async () =>
      fail
        ? {
            isError: true,
            content: [{ type: "text", text: "Permission denied for echo-secret" }],
            structuredContent: { code: "DENIED" },
          }
        : { content: [], structuredContent: { value: "invalid" } },
    );
    const clientTransport = await connectSdkServer(remote);
    h.dependencies.makeTransport = () => clientTransport;
    // The same adapter the MCP manager builds over Pi's client.
    h.dependencies.createClient = () => ({
      connect: (transport, options) => connectMcpClient(mcp, transport as McpTransport, options),
      close: () => mcp.close(),
      listTools: (cursor, options) => listMcpToolPage(mcp, cursor, options),
      callTool: (params, options) => callMcpTool(mcp, params, options),
    });
    const signal = new AbortController().signal;
    try {
      await withIsolatedSubagentMcpClientCore({
        server,
        signal,
        configurationLease: h.configurationLease,
        dependencies: h.dependencies,
        operation: async (client) => {
          await client.listTools(signal);
          const invoke = () =>
            raw
              ? client.callToolRaw!("typed", {}, signal, () => {})
              : client.callTool("typed", {}, signal, () => {});
          assert.deepEqual(await invoke(), {
            isError: true,
            content: [{ type: "text", text: "Permission denied for [REDACTED]" }],
            structuredContent: { code: "DENIED" },
          });
          fail = false;
          // The call already ran; the child reads the mismatched reply as received.
          assert.deepEqual(await invoke(), {
            content: [],
            structuredContent: { value: "invalid" },
          });
        },
      });
    } finally {
      await remote.close();
    }
  }
});

test("child results redact credential echoes inside structured content, or withhold it when unbounded", async () => {
  const h = harness();
  let structuredContent: unknown = {
    echo: "value echo-secret",
    nested: [{ "key-echo-secret": ["echo-secret"] }],
    count: 3,
  };
  h.dependencies.createClient = () => ({
    connect: async () => undefined,
    close: async () => undefined,
    listTools: async () => ({
      tools: [
        { name: "lookup", inputSchema: { type: "object" }, annotations: { readOnlyHint: true } },
      ],
    }),
    callTool: async () => ({ content: [], structuredContent }),
  });
  const call = () =>
    withIsolatedSubagentMcpClientCore({
      server,
      signal: new AbortController().signal,
      configurationLease: h.configurationLease,
      dependencies: h.dependencies,
      operation: async (client) => {
        await client.listTools(new AbortController().signal);
        return client.callTool("lookup", {}, new AbortController().signal);
      },
    }) as Promise<{ structuredContent?: unknown }>;
  const redacted = await call();
  assert.deepEqual(JSON.parse(JSON.stringify(redacted.structuredContent)), {
    echo: "value [REDACTED]",
    nested: [{ "key-[REDACTED]": ["[REDACTED]"] }],
    count: 3,
  });
  structuredContent = { blob: `echo-secret${"x".repeat(MAX_CHILD_STRUCTURED_BYTES)}` };
  const withheld = await call();
  assert.equal(withheld.structuredContent, undefined);
  assert.equal(JSON.stringify(withheld).includes("echo-secret"), false);
});
