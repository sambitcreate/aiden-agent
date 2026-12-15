import assert from "node:assert/strict";
import test from "node:test";
import type { McpServer } from "../types.js";
import { createSubagentAuthorityV2 } from "./authority-v2.js";
import type { SubagentMcpMutationHostV2 } from "./subagent-mcp-mutation.js";
import { createSubagentMcpMutationHost } from "./subagent-mcp-mutation-host-core.js";
import { buildProductionSubagentChildTools } from "./subagent-tool-assembly.js";
import {
  inspectSubagentMcpServer,
  type SubagentMcpClientPort,
  type SubagentMcpReadHost,
  type SubagentMcpRemoteTool,
} from "./subagent-mcp-read.js";
import { SubagentNetworkBudgetV2 } from "./network-budget-v2.js";
import { SubagentWebProxyHost } from "./subagent-web-proxy.js";

const server: McpServer = {
  id: "docs",
  name: "Docs",
  transport: "http",
  url: "https://mcp.example.test/read",
  enabled: true,
};
const remoteTool: SubagentMcpRemoteTool = {
  name: "lookup",
  inputSchema: {
    type: "object",
    properties: { query: { type: "string" } },
    required: ["query"],
  },
  annotations: { readOnlyHint: true, destructiveHint: false },
};
const remoteMutationTool: SubagentMcpRemoteTool = {
  name: "publish",
  inputSchema: {
    type: "object",
    properties: { document: { type: "string" } },
    required: ["document"],
  },
  annotations: { readOnlyHint: false, destructiveHint: true },
};

function mcpHost(
  calls: string[],
  tools: readonly SubagentMcpRemoteTool[] = [remoteTool],
): SubagentMcpReadHost {
  return {
    resolveServer: async (serverId) => (serverId === server.id ? server : undefined),
    withClient: async (_server, _signal, operation) =>
      operation({
        credentialRevision: "c".repeat(64),
        credentialRevisionIsCurrent: async () => true,
        redactCredentialText: (text) => text,
        listTools: async () => tools,
        callTool: async (name, _args, _signal, beforeEffect) => {
          beforeEffect?.();
          calls.push(name);
          return { content: [{ type: "text", text: "evidence" }] };
        },
      } satisfies SubagentMcpClientPort),
  };
}

function assemblyAuthority(
  inspected: Awaited<ReturnType<typeof inspectSubagentMcpServer>>,
  overrides: {
    expiresAt?: number;
    maxNetworkOperations?: number;
    writeOnly?: boolean;
    shellOnly?: boolean;
    mcpEffects?: "read" | "mutation" | "all";
  } = {},
) {
  return createSubagentAuthorityV2({
    grantId: "grant-assembly",
    treeRootId: "tree-assembly",
    runId: "run-assembly",
    depth: 1,
    authorityRevision: 1,
    generationId: "generation-assembly",
    chatId: "chat-assembly",
    workspaceId: "workspace-assembly",
    workspaceRevision: "workspace-revision",
    ownerDocumentId: "document-assembly",
    providerFingerprint: "provider-assembly",
    modelFingerprint: "model-assembly",
    contextRevision: "context-assembly",
    execution: "foreground",
    context: "fresh",
    thinkingLevel: "medium",
    capabilities: {
      workspaceRead: false,
      workspaceWrite: overrides.writeOnly === true,
      shell: overrides.shellOnly === true,
      web: overrides.writeOnly !== true && overrides.shellOnly !== true,
      delegation: false,
      mcp:
        overrides.writeOnly === true || overrides.shellOnly === true
          ? []
          : [
              {
                serverId: inspected.serverId,
                connectionFingerprint: inspected.connectionFingerprint,
                tools: inspected.tools.filter((tool) =>
                  overrides.mcpEffects === "all"
                    ? true
                    : overrides.mcpEffects === "mutation"
                      ? tool.effect === "mutating"
                      : tool.effect === "read",
                ),
              },
            ],
    },
    budgets: {
      deadlineMs: 60_000,
      maxTurns: 4,
      maxToolCalls: 4,
      maxOutputChars: 4_000,
      maxTokens: 4_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: overrides.maxNetworkOperations ?? 1,
    },
    expiresAt: overrides.expiresAt ?? 60_000,
  });
}

function mutationHost(
  inspected: Awaited<ReturnType<typeof inspectSubagentMcpServer>>,
): SubagentMcpMutationHostV2 {
  const tool = inspected.tools.find((candidate) => candidate.effect === "mutating");
  assert.ok(tool && tool.effect === "mutating");
  return {
    async openFreshSession() {
      return {
        async inspect() {
          return {
            serverId: inspected.serverId,
            connectionFingerprint: inspected.connectionFingerprint,
            toolName: tool.toolName,
            schemaHash: tool.schemaHash,
            effectProfile: tool.effectProfile,
            inputSchema: remoteMutationTool.inputSchema as Record<string, unknown>,
          };
        },
        dispatchRaw() {
          throw new Error("assembly must not dispatch");
        },
        redactCredentialText: (text) => text,
        async close() {},
      };
    },
  };
}

test("production child assembly executes web and enforces one mixed web/MCP ceiling", async () => {
  const calls: string[] = [];
  const host = mcpHost(calls);
  const controller = new AbortController();
  const inspected = await inspectSubagentMcpServer({
    server,
    withClient: host.withClient,
    signal: controller.signal,
  });
  const authority = assemblyAuthority(inspected);
  const budget = new SubagentNetworkBudgetV2();
  let fetches = 0;
  const webHost = new SubagentWebProxyHost({
    search: async (_request, options) => {
      fetches += 1;
      const result = { providerId: "exa" as const, results: [], untrusted: true as const };
      if (options && !(options instanceof AbortSignal)) {
        await options.beforeProviderAttempt?.("exa");
        assert.equal(await options.revalidateAfterAttempt?.("exa", result), true);
      }
      return result;
    },
    webSearchAvailability: async () => ({
      ready: true,
      route: [{ providerId: "exa", ready: true, configurationStatus: "configured" }],
    }),
    now: () => 1_000,
    scheduleTimeout: () => () => undefined,
  });
  const assembly = await buildProductionSubagentChildTools(
    {
      workspaceRoot: "/tmp",
      permission: "none",
      role: "scout",
      inheritedCeiling: [],
      authority,
      currentAuthority: () => authority,
      consumeNetworkOperation: (current) => budget.consume(current),
      now: () => 1_000,
      signal: controller.signal,
    },
    { webHost, mcpHost: host },
  );
  assert.deepEqual(assembly.outboundApprovalBindings.map(({ kind }) => kind).sort(), [
    "mcp",
    "web",
  ]);
  assert.deepEqual(assembly.workspaceWriteApprovalBindings, []);
  const web = assembly.tools.find(({ name }) => name === "web_search");
  const mcp = assembly.tools.find(({ name }) => name !== "web_search");
  assert.ok(web);
  assert.ok(mcp);
  await web.execute("web-call", { query: "current docs", numResults: 1 }, controller.signal);
  assert.equal(fetches, 1);
  assert.equal(budget.used(authority), 1);
  await assert.rejects(
    mcp.execute("mcp-call", { query: "one" }, controller.signal),
    /failed|budget/u,
  );
  assert.deepEqual(calls, []);
  assert.equal(budget.used(authority), 1);
});

test("MCP execution requires exact true budget consent and rechecks slow expiry first", async () => {
  const calls: string[] = [];
  const host = mcpHost(calls);
  const controller = new AbortController();
  const inspected = await inspectSubagentMcpServer({
    server,
    withClient: host.withClient,
    signal: controller.signal,
  });
  const webHost = new SubagentWebProxyHost({
    search: async () => ({ providerId: "exa", results: [], untrusted: true }),
    webSearchAvailability: async () => ({
      ready: true,
      route: [{ providerId: "exa", ready: true, configurationStatus: "configured" }],
    }),
    now: () => 1_000,
    scheduleTimeout: () => () => undefined,
  });
  const build = async (input: {
    authority: ReturnType<typeof assemblyAuthority>;
    now: () => number;
    consume: () => boolean;
  }) => {
    const assembly = await buildProductionSubagentChildTools(
      {
        workspaceRoot: "/tmp",
        permission: "none",
        role: "scout",
        inheritedCeiling: [],
        authority: input.authority,
        currentAuthority: () => input.authority,
        consumeNetworkOperation: input.consume,
        now: input.now,
        signal: controller.signal,
      },
      { webHost, mcpHost: host },
    );
    const binding = assembly.outboundApprovalBindings.find(({ kind }) => kind === "mcp");
    const tool = assembly.tools.find(({ name }) => name === binding?.toolName);
    assert.ok(tool);
    return tool;
  };

  let falseBudgetCalls = 0;
  const falseBudgetTool = await build({
    authority: assemblyAuthority(inspected),
    now: () => 1_000,
    consume: () => {
      falseBudgetCalls += 1;
      return false;
    },
  });
  await assert.rejects(
    falseBudgetTool.execute("mcp-false", { query: "one" }, controller.signal),
    /failed|budget/u,
  );
  assert.equal(falseBudgetCalls, 1);
  assert.deepEqual(calls, []);

  let clock = 1_000;
  let expiredBudgetCalls = 0;
  const expiringAuthority = assemblyAuthority(inspected, { expiresAt: 1_500 });
  const expiringTool = await build({
    authority: expiringAuthority,
    now: () => clock,
    consume: () => {
      expiredBudgetCalls += 1;
      return true;
    },
  });
  clock = 1_500;
  await assert.rejects(
    expiringTool.execute("mcp-expired", { query: "two" }, controller.signal),
    /failed|revoked/u,
  );
  assert.equal(expiredBudgetCalls, 0);
  assert.deepEqual(calls, []);
});

test("production child assembly withholds ambient and privileged tools without exact V2 authority", async () => {
  const assembly = await buildProductionSubagentChildTools(
    {
      workspaceRoot: "/tmp",
      permission: "none",
      role: "reviewer",
      inheritedCeiling: [],
    },
    {
      webHost: { toolForAuthority: () => null },
      mcpHost: mcpHost([]),
    },
  );
  assert.deepEqual(assembly.tools, []);
  assert.deepEqual(assembly.outboundApprovalBindings, []);
  assert.deepEqual(assembly.workspaceWriteApprovalBindings, []);
  assert.deepEqual(assembly.mcpMutationApprovalBindings, []);
});

test("production assembly separates read-only, mutation-only, and mixed MCP tools", async () => {
  const controller = new AbortController();
  const calls: string[] = [];
  const host = mcpHost(calls, [remoteTool, remoteMutationTool]);
  const inspected = await inspectSubagentMcpServer({
    server,
    withClient: host.withClient,
    signal: controller.signal,
  });
  const webHost = { toolForAuthority: () => null };
  const build = (effects: "read" | "mutation" | "all", enabled = true) => {
    const authority = assemblyAuthority(inspected, { mcpEffects: effects });
    return buildProductionSubagentChildTools(
      {
        workspaceRoot: "/tmp",
        permission: "none",
        role: "reviewer",
        inheritedCeiling: [],
        authority,
        currentAuthority: () => authority,
        consumeNetworkOperation: () => true,
        mcpMutationsEnabled: enabled,
        signal: controller.signal,
      },
      { webHost, mcpHost: host, mcpMutationHost: mutationHost(inspected) },
    );
  };

  const read = await build("read");
  assert.equal(read.outboundApprovalBindings.length, 1);
  assert.equal(read.mcpMutationApprovalBindings.length, 0);
  const mutation = await build("mutation");
  assert.equal(mutation.outboundApprovalBindings.length, 0);
  assert.equal(mutation.mcpMutationApprovalBindings.length, 1);
  assert.deepEqual(
    mutation.tools.map(({ name }) => name),
    mutation.mcpMutationApprovalBindings.map(({ childAgentToolName }) => childAgentToolName),
  );
  const mixed = await build("all");
  assert.equal(mixed.outboundApprovalBindings.length, 1);
  assert.equal(mixed.mcpMutationApprovalBindings.length, 1);
  assert.deepEqual(
    mixed.tools.map(({ name }) => name).sort(),
    [
      mixed.outboundApprovalBindings[0]!.toolName,
      mixed.mcpMutationApprovalBindings[0]!.childAgentToolName,
    ].sort(),
  );
  await assert.rejects(build("mutation", false), /mutation tool assembly is unavailable/u);
  assert.deepEqual(calls, []);
});

test("production child assembly exposes only attended write/edit tools for exact write authority", async () => {
  const host = mcpHost([]);
  const controller = new AbortController();
  const inspected = await inspectSubagentMcpServer({
    server,
    withClient: host.withClient,
    signal: controller.signal,
  });
  const authority = assemblyAuthority(inspected, { writeOnly: true });
  const assembly = await buildProductionSubagentChildTools(
    {
      workspaceRoot: "/tmp",
      permission: "ask",
      role: "reviewer",
      inheritedCeiling: [],
      authority,
      currentAuthority: () => authority,
    },
    {
      webHost: { toolForAuthority: () => null },
      mcpHost: host,
    },
  );
  assert.deepEqual(
    assembly.tools.map(({ name }) => name),
    ["write_file", "edit_file"],
  );
  assert.deepEqual(assembly.outboundApprovalBindings, []);
  assert.deepEqual(assembly.workspaceWriteApprovalBindings, [
    { toolName: "write_file", operation: "write" },
    { toolName: "edit_file", operation: "edit" },
  ]);
  assert.deepEqual(
    Object.keys((assembly.tools[0]!.parameters as { properties: object }).properties).sort(),
    ["content", "path"],
  );
  assert.deepEqual(
    Object.keys((assembly.tools[1]!.parameters as { properties: object }).properties).sort(),
    ["new_string", "old_string", "path"],
  );
});

test("production child assembly exposes exact run_command only behind positive shell activation", async () => {
  const host = mcpHost([]);
  const controller = new AbortController();
  const inspected = await inspectSubagentMcpServer({
    server,
    withClient: host.withClient,
    signal: controller.signal,
  });
  const authority = assemblyAuthority(inspected, { shellOnly: true });
  const build = (shellEnabled: boolean) =>
    buildProductionSubagentChildTools(
      {
        workspaceRoot: "/tmp",
        permission: "ask",
        role: "reviewer",
        inheritedCeiling: [],
        authority,
        currentAuthority: () => authority,
        shellEnabled,
      },
      { webHost: { toolForAuthority: () => null }, mcpHost: host },
    );
  const assembly = await build(true);
  assert.deepEqual(
    assembly.tools.map(({ name }) => name),
    ["run_command"],
  );
  assert.deepEqual(assembly.shellApprovalBindings, [{ toolName: "run_command" }]);
  await assert.rejects(build(false), /shell tool assembly is unavailable/u);
});

test("buildProductionSubagentChildTools inspects 3 mixed servers concurrently in 1 session per server and preserves deterministic order", async () => {
  const serverIds = ["alpha", "beta", "gamma"] as const;
  const servers = new Map<string, McpServer>(
    serverIds.map((id) => [
      id,
      {
        id,
        name: id,
        transport: "http",
        url: `https://${id}.example.test/mcp`,
        enabled: true,
      },
    ]),
  );
  const toolsByServer = new Map<string, SubagentMcpRemoteTool[]>(
    serverIds.map((id) => [
      id,
      [
        {
          name: `${id}_read_a`,
          inputSchema: { type: "object", properties: { q: { type: "string" } } },
          annotations: { readOnlyHint: true, destructiveHint: false },
        },
        {
          name: `${id}_read_b`,
          inputSchema: { type: "object", properties: { q: { type: "string" } } },
          annotations: { readOnlyHint: true, destructiveHint: false },
        },
        {
          name: `${id}_mut_a`,
          inputSchema: { type: "object", properties: { x: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: false },
        },
        {
          name: `${id}_mut_b`,
          inputSchema: { type: "object", properties: { y: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: true },
        },
        {
          name: `${id}_mut_c`,
          inputSchema: { type: "object", properties: { z: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: false },
        },
      ],
    ]),
  );

  const bootstrapHost: SubagentMcpReadHost = {
    resolveServer: async (id) => servers.get(id),
    withClient: async (srv, _signal, op) =>
      op({
        credentialRevision: "e".repeat(64),
        credentialRevisionIsCurrent: async () => true,
        redactCredentialText: (text) => text,
        listTools: async () => toolsByServer.get(srv.id) ?? [],
        callTool: async () => {
          throw new Error("unexpected callTool");
        },
      }),
  };

  const inspectedScopes = await Promise.all(
    serverIds.map((id) =>
      inspectSubagentMcpServer({
        server: servers.get(id)!,
        withClient: bootstrapHost.withClient,
        signal: new AbortController().signal,
      }),
    ),
  );

  const authority = createSubagentAuthorityV2({
    grantId: "grant-mixed-3",
    treeRootId: "tree-mixed-3",
    runId: "run-mixed-3",
    depth: 1,
    authorityRevision: 1,
    generationId: "generation-mixed-3",
    chatId: "chat-mixed-3",
    workspaceId: "workspace-mixed-3",
    workspaceRevision: "workspace-revision",
    ownerDocumentId: "document-mixed-3",
    providerFingerprint: "provider-mixed-3",
    modelFingerprint: "model-mixed-3",
    contextRevision: "context-mixed-3",
    execution: "foreground",
    context: "fresh",
    thinkingLevel: "medium",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: true,
      shell: true,
      web: true,
      delegation: false,
      mcp: inspectedScopes.map((inspected) => ({
        serverId: inspected.serverId,
        connectionFingerprint: inspected.connectionFingerprint,
        tools: [...inspected.tools],
      })),
    },
    budgets: {
      deadlineMs: 60_000,
      maxTurns: 4,
      maxToolCalls: 8,
      maxOutputChars: 4_000,
      maxTokens: 4_000,
      maxLaunches: 1,
      maxDepth: 1,
      maxActive: 1,
      maxQueued: 1,
      maxNetworkOperations: 10,
    },
    expiresAt: 60_000,
  });

  let inFlight = 0;
  let maxInFlight = 0;
  let totalSessions = 0;
  let listToolsCalls = 0;
  let toolCallCount = 0;
  const resolvers = new Map<string, () => void>();
  let releaseAll!: () => void;
  const allEntered = new Promise<void>((resolve) => {
    releaseAll = resolve;
  });

  const readHost: SubagentMcpReadHost = {
    resolveServer: async (id) => servers.get(id),
    withClient: async (srv, _signal, op) => {
      totalSessions += 1;
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      try {
        return await op({
          credentialRevision: "e".repeat(64),
          credentialRevisionIsCurrent: async () => true,
          redactCredentialText: (text) => text,
          listTools: async () => {
            listToolsCalls += 1;
            await new Promise<void>((resolve) => {
              resolvers.set(srv.id, resolve);
              if (resolvers.size === 3) releaseAll();
            });
            return toolsByServer.get(srv.id) ?? [];
          },
          callTool: async () => {
            toolCallCount += 1;
            throw new Error("assembly must not dispatch tools/call");
          },
        });
      } finally {
        inFlight -= 1;
      }
    },
  };
  const sharedMutationHost = createSubagentMcpMutationHost(readHost);
  const webHost = new SubagentWebProxyHost({
    search: async () => ({ providerId: "exa", results: [], untrusted: true }),
    webSearchAvailability: async () => ({
      ready: true,
      route: [{ providerId: "exa", ready: true, configurationStatus: "configured" }],
    }),
    now: () => 1_000,
    scheduleTimeout: () => () => undefined,
  });

  const assemblyPromise = buildProductionSubagentChildTools(
    {
      workspaceRoot: "/tmp",
      permission: "ask",
      role: "implementer",
      inheritedCeiling: ["read_file"],
      authority,
      currentAuthority: () => authority,
      consumeNetworkOperation: () => true,
      mcpMutationsEnabled: true,
      shellEnabled: true,
      now: () => 1_000,
      signal: new AbortController().signal,
    },
    { webHost, mcpHost: readHost, mcpMutationHost: sharedMutationHost },
  );

  await allEntered;
  // Finish in reverse order (gamma -> beta -> alpha) to verify deterministic order.
  resolvers.get("gamma")!();
  await new Promise((resolve) => setTimeout(resolve, 5));
  resolvers.get("beta")!();
  await new Promise((resolve) => setTimeout(resolve, 5));
  resolvers.get("alpha")!();

  const assembly = await assemblyPromise;
  assert.equal(totalSessions, 3);
  assert.equal(maxInFlight, 3);
  assert.equal(listToolsCalls, 3);
  assert.equal(toolCallCount, 0);
  assert.deepEqual(
    assembly.tools.map((tool) => tool.name),
    [
      "read_file",
      "web_search",
      "alpha__alpha_read_a",
      "alpha__alpha_read_b",
      "beta__beta_read_a",
      "beta__beta_read_b",
      "gamma__gamma_read_a",
      "gamma__gamma_read_b",
      "alpha__alpha_mut_a",
      "alpha__alpha_mut_b",
      "alpha__alpha_mut_c",
      "beta__beta_mut_a",
      "beta__beta_mut_b",
      "beta__beta_mut_c",
      "gamma__gamma_mut_a",
      "gamma__gamma_mut_b",
      "gamma__gamma_mut_c",
      "write_file",
      "edit_file",
      "run_command",
    ],
  );
  assert.deepEqual(
    assembly.outboundApprovalBindings.map((binding) => binding.toolName),
    [
      "web_search",
      "alpha__alpha_read_a",
      "alpha__alpha_read_b",
      "beta__beta_read_a",
      "beta__beta_read_b",
      "gamma__gamma_read_a",
      "gamma__gamma_read_b",
    ],
  );
  assert.deepEqual(
    assembly.mcpMutationApprovalBindings.map((binding) => binding.childAgentToolName),
    [
      "alpha__alpha_mut_a",
      "alpha__alpha_mut_b",
      "alpha__alpha_mut_c",
      "beta__beta_mut_a",
      "beta__beta_mut_b",
      "beta__beta_mut_c",
      "gamma__gamma_mut_a",
      "gamma__gamma_mut_b",
      "gamma__gamma_mut_c",
    ],
  );

  // Hidden mutating tool on beta fails closed before beta connects and aborts sibling inspections.
  let betaConnections = 0;
  const abortedSiblings: string[] = [];
  const hiddenReadHost: SubagentMcpReadHost = {
    resolveServer: async (id) => ({
      ...servers.get(id)!,
      hiddenTools: id === "beta" ? ["beta_mut_b"] : [],
    }),
    withClient: async (srv, _signal, op) => {
      if (srv.id === "beta") betaConnections += 1;
      return op({
        credentialRevision: "e".repeat(64),
        credentialRevisionIsCurrent: async () => true,
        redactCredentialText: (text) => text,
        listTools: async (signal) =>
          await new Promise<SubagentMcpRemoteTool[]>((_resolve, reject) => {
            const onAbort = () => {
              abortedSiblings.push(srv.id);
              reject(signal.reason ?? new Error("aborted"));
            };
            if (signal.aborted) onAbort();
            else signal.addEventListener("abort", onAbort, { once: true });
          }),
        callTool: async () => {
          throw new Error("unexpected callTool");
        },
      });
    },
  };
  await assert.rejects(
    buildProductionSubagentChildTools(
      {
        workspaceRoot: "/tmp",
        permission: "ask",
        role: "implementer",
        inheritedCeiling: [],
        authority,
        currentAuthority: () => authority,
        consumeNetworkOperation: () => true,
        mcpMutationsEnabled: true,
        shellEnabled: true,
        now: () => 1_000,
        signal: new AbortController().signal,
      },
      {
        webHost,
        mcpHost: hiddenReadHost,
        mcpMutationHost: createSubagentMcpMutationHost(hiddenReadHost),
      },
    ),
    (error: unknown) => error instanceof Error && error.message === "MCP mutation binding changed.",
  );
  assert.equal(betaConnections, 0);
  assert.deepEqual(abortedSiblings.sort(), ["alpha", "gamma"]);

  // A mutating tool reclassified as read-only after approval is not rewritten into a read failure.
  const reclassifiedReadHost: SubagentMcpReadHost = {
    resolveServer: async (id) => servers.get(id),
    withClient: async (srv, _signal, op) =>
      op({
        credentialRevision: "e".repeat(64),
        credentialRevisionIsCurrent: async () => true,
        redactCredentialText: (text) => text,
        listTools: async () => {
          const tools = toolsByServer.get(srv.id) ?? [];
          return srv.id === "beta"
            ? tools.map((tool) =>
                tool.name === "beta_mut_a"
                  ? {
                      ...tool,
                      annotations: { readOnlyHint: true, destructiveHint: false },
                    }
                  : tool,
              )
            : tools;
        },
        callTool: async () => {
          throw new Error("unexpected callTool");
        },
      }),
  };
  await assert.rejects(
    buildProductionSubagentChildTools(
      {
        workspaceRoot: "/tmp",
        permission: "ask",
        role: "implementer",
        inheritedCeiling: [],
        authority,
        currentAuthority: () => authority,
        consumeNetworkOperation: () => true,
        mcpMutationsEnabled: true,
        shellEnabled: true,
        now: () => 1_000,
        signal: new AbortController().signal,
      },
      {
        webHost,
        mcpHost: reclassifiedReadHost,
        mcpMutationHost: createSubagentMcpMutationHost(reclassifiedReadHost),
      },
    ),
    (error: unknown) => error instanceof Error && error.message === "MCP mutation binding changed.",
  );
});

test("unified MCP inspection requires the exact read-host identity; a wrapper falls back to two sessions", async () => {
  let sessions = 0;
  const readHost: SubagentMcpReadHost = {
    resolveServer: async (id) => (id === server.id ? server : undefined),
    withClient: async (_server, _signal, operation) => {
      sessions += 1;
      return operation({
        credentialRevision: "c".repeat(64),
        credentialRevisionIsCurrent: async () => true,
        redactCredentialText: (text) => text,
        listTools: async () => [remoteTool, remoteMutationTool],
        callTool: async () => ({ content: [{ type: "text", text: "evidence" }] }),
      });
    },
  };
  const inspected = await inspectSubagentMcpServer({
    server,
    withClient: readHost.withClient,
    signal: new AbortController().signal,
  });
  const authority = assemblyAuthority(inspected, { mcpEffects: "all" });
  const mutationHost = createSubagentMcpMutationHost(readHost);
  const wrapperReadHost: SubagentMcpReadHost = {
    resolveServer: (id, signal) => readHost.resolveServer(id, signal),
    withClient: (srv, signal, operation) => readHost.withClient(srv, signal, operation),
  };
  sessions = 0;
  const assembly = await buildProductionSubagentChildTools(
    {
      workspaceRoot: "/tmp",
      permission: "ask",
      role: "implementer",
      inheritedCeiling: [],
      authority,
      currentAuthority: () => authority,
      consumeNetworkOperation: () => true,
      mcpMutationsEnabled: true,
      shellEnabled: true,
      now: () => 1_000,
      signal: new AbortController().signal,
    },
    {
      webHost: { toolForAuthority: () => null },
      mcpHost: wrapperReadHost,
      mcpMutationHost: mutationHost,
    },
  );
  assert.equal(sessions, 2, "the wrapper read host disables unified one-session inspection");
  assert.equal(assembly.outboundApprovalBindings.length, 1);
  assert.equal(assembly.mcpMutationApprovalBindings.length, 1);
});
