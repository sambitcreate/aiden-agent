import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import { createRequire } from "node:module";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import type { JsonRpcMessage, McpTransport } from "@earendil-works/pi-mcp";
import { createInMemoryTransportPair } from "@earendil-works/pi-mcp/testing";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import type { Transport } from "@modelcontextprotocol/sdk/shared/transport.js";
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
  type JSONRPCMessage,
} from "@modelcontextprotocol/sdk/types.js";
import { McpConfigurationLeaseRegistry } from "./mcp-config-lease.js";
import type { McpOAuthSession } from "./mcp-oauth-session.js";
import { McpLiveStatusRegistry } from "./mcp-status-events.js";
import { createMcpStdioApprovalStore } from "./mcp-stdio-approvals.js";
import {
  MCP_TOOL_CATALOG_CACHE_FILENAME,
  McpToolCatalogCacheStore,
  mcpToolCatalogFingerprint,
  type McpCatalogToolInfo,
} from "./mcp-tool-catalog-cache-core.js";
import type { McpServer } from "./types.js";

const nodeRequire = createRequire(import.meta.url);
const SERVICES_DIR = path.dirname(fileURLToPath(import.meta.url));
const MAIN_DIR = path.dirname(SERVICES_DIR);

interface LiveServerBehavior {
  tools: McpCatalogToolInfo[];
  instructions?: string;
  listChanged?: boolean;
  onServer?: (server: Server) => void;
  failConnect?: Error | (() => Error | undefined);
  failList?: Error | (() => Error | undefined);
  onCall?: (
    name: string,
    args: Record<string, unknown>,
  ) => { content: Array<{ type: "text"; text: string }> };
}

interface HarnessOptions {
  dir: string;
  servers: McpServer[];
  behaviors: Map<string, LiveServerBehavior>;
  oauthSessions?: Map<string, McpOAuthSession>;
}

async function withTempDir(run: (dir: string) => Promise<void>): Promise<void> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-mcp-manager-"));
  try {
    await run(dir);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
}

function makeServer(overrides: Partial<McpServer> = {}): McpServer {
  return {
    id: "docs-server",
    name: "Docs",
    enabled: true,
    transport: "http",
    url: "https://docs.example.test/mcp",
    ...overrides,
  };
}

function makeTool(overrides: Partial<McpCatalogToolInfo> = {}): McpCatalogToolInfo {
  return {
    name: "search_docs",
    title: "Search Docs",
    description: "Search documentation pages",
    inputSchema: {
      type: "object",
      properties: { query: { type: "string" } },
      required: ["query"],
    },
    annotations: { readOnlyHint: true },
    ...overrides,
  };
}

function createSdkTransport(
  behavior: LiveServerBehavior,
  counters: { connects: number; lists: number; calls: number },
): McpTransport {
  const { client, server: serverSide } = createInMemoryTransportPair();
  let sdkServer: Server | undefined;
  return {
    async start() {
      counters.connects += 1;
      const connectError =
        typeof behavior.failConnect === "function" ? behavior.failConnect() : behavior.failConnect;
      if (connectError) throw connectError;
      sdkServer = new Server(
        { name: "test-mcp", version: "1.0.0" },
        {
          capabilities: { tools: behavior.listChanged ? { listChanged: true } : {} },
          ...(behavior.instructions !== undefined ? { instructions: behavior.instructions } : {}),
        },
      );
      behavior.onServer?.(sdkServer);
      sdkServer.setRequestHandler(ListToolsRequestSchema, async () => {
        counters.lists += 1;
        const listError =
          typeof behavior.failList === "function" ? behavior.failList() : behavior.failList;
        if (listError) throw listError;
        return {
          tools: behavior.tools as unknown as Array<{
            name: string;
            inputSchema: { type: "object"; properties?: Record<string, object> };
          }>,
        };
      });
      sdkServer.setRequestHandler(CallToolRequestSchema, async (req) => {
        counters.calls += 1;
        const args = (req.params.arguments ?? {}) as Record<string, unknown>;
        if (behavior.onCall) return behavior.onCall(req.params.name, args);
        return {
          content: [{ type: "text", text: `ok:${req.params.name}:${String(args.query ?? "")}` }],
        };
      });
      const bridge: Transport = {
        start: () => serverSide.start(),
        send: (message) => serverSide.send(message as JsonRpcMessage),
        close: () => serverSide.close(),
      };
      serverSide.onMessage((message) => bridge.onmessage?.(message as JSONRPCMessage));
      serverSide.onError((error) => bridge.onerror?.(error));
      serverSide.onClose(() => bridge.onclose?.());
      await sdkServer.connect(bridge);
      await client.start();
    },
    send: (message) => client.send(message),
    close: async () => {
      await client.close();
      await sdkServer?.close().catch(() => undefined);
    },
    onMessage: (listener) => client.onMessage(listener),
    onError: (listener) => client.onError(listener),
    onClose: (listener) => client.onClose(listener),
  };
}

let cachedBundle: string | undefined;

async function buildMcpBundle(): Promise<string> {
  if (cachedBundle) return cachedBundle;
  const entry = path.join(SERVICES_DIR, "mcp.ts");
  const stubbedFiles = new Set([
    path.join(MAIN_DIR, "platform.ts"),
    path.join(MAIN_DIR, "loaded-subsystems.ts"),
    path.join(SERVICES_DIR, "config-store.ts"),
    path.join(SERVICES_DIR, "secrets.ts"),
    path.join(SERVICES_DIR, "mcp-credential-cleanup.ts"),
    path.join(SERVICES_DIR, "mcp-oauth.ts"),
    path.join(SERVICES_DIR, "mcp-oauth-store.ts"),
    path.join(SERVICES_DIR, "mcp-provider-auth.ts"),
    path.join(SERVICES_DIR, "mcp-failure-diagnostics.ts"),
    path.join(SERVICES_DIR, "mcp-mac-apps.ts"),
    path.join(SERVICES_DIR, "imcp-launcher-path.ts"),
    path.join(SERVICES_DIR, "mcp-remote-transport.ts"),
    path.join(SERVICES_DIR, "mcp-stdio-transport.ts"),
    path.join(SERVICES_DIR, "mcp-apps-ledger.ts"),
    path.join(SERVICES_DIR, "mcp-config-lease.ts"),
    path.join(SERVICES_DIR, "mcp-status-events.ts"),
    path.join(SERVICES_DIR, "mcp-field-secrets.ts"),
    path.join(SERVICES_DIR, "mcp-tool-catalog-cache.ts"),
    path.join(SERVICES_DIR, "subagents", "subagent-mcp-credential-production.ts"),
    path.join(SERVICES_DIR, "subagents", "subagent-mcp-bounded-fetch.ts"),
  ]);
  const bundle = await build({
    entryPoints: [entry],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    plugins: [
      {
        name: "mcp-manager-test-ports",
        setup(builder) {
          builder.onResolve({ filter: /.*/ }, (args) => {
            if (args.path === "electron") {
              return { path: "__port__/electron", external: true };
            }
            if (!args.path.startsWith(".")) return undefined;
            const resolved = path.resolve(path.dirname(args.importer), args.path);
            const tsPath = resolved.endsWith(".js")
              ? `${resolved.slice(0, -3)}.ts`
              : `${resolved}.ts`;
            if (stubbedFiles.has(tsPath)) {
              const rel = path.relative(MAIN_DIR, tsPath).replace(/\\/gu, "/");
              return { path: `__port__/${rel}`, external: true };
            }
            return undefined;
          });
        },
      },
    ],
  });
  cachedBundle = bundle.outputFiles[0]!.text;
  return cachedBundle;
}

async function createMcpManagerHarness(options: HarnessOptions) {
  const code = await buildMcpBundle();
  const warnings: string[] = [];
  const leases = new McpConfigurationLeaseRegistry();
  const liveStatus = new McpLiveStatusRegistry();
  const approvals = createMcpStdioApprovalStore(async () =>
    path.join(options.dir, "mcp-stdio-approvals.json"),
  );
  const catalogCache = new McpToolCatalogCacheStore({
    rootResolver: () => options.dir,
    onError: ({ operation, serverId, error }) => {
      warnings.push(
        `catalog-cache:${operation}:${serverId ?? ""}:${error instanceof Error ? error.message : String(error)}`,
      );
    },
  });
  leases.onInvalidate((serverId) => {
    void catalogCache.evict(serverId);
  });

  const counters = new Map<string, { connects: number; lists: number; calls: number }>();
  const counterFor = (id: string) => {
    let entry = counters.get(id);
    if (!entry) {
      entry = { connects: 0, lists: 0, calls: 0 };
      counters.set(id, entry);
    }
    return entry;
  };
  const oauthSessions = options.oauthSessions ?? new Map<string, McpOAuthSession>();
  const resolveOAuthMarker = async (server: McpServer) => {
    if (!server.oauth) return undefined;
    const session = oauthSessions.get(server.id);
    const { mcpToolCatalogOAuthMarker } = await import("./mcp-tool-catalog-cache-core.js");
    return mcpToolCatalogOAuthMarker(session);
  };

  const ports: Record<string, unknown> = {
    "__port__/electron": {},
    "__port__/platform.ts": {
      app: { getPath: () => options.dir },
      logger: {
        debug: () => undefined,
        info: () => undefined,
        warn: (_scope: string, message: string) => warnings.push(String(message)),
        error: (_scope: string, message: string) => warnings.push(String(message)),
      },
    },
    "__port__/loaded-subsystems.ts": {
      registerLoadedSubsystem: () => undefined,
    },
    "__port__/services/config-store.ts": {
      configStore: {
        listMcpServers: async () => options.servers.map((server) => structuredClone(server)),
      },
    },
    "__port__/services/secrets.ts": {
      secrets: {
        getOrBindLegacyProviderKey: async () => null,
        getProviderKey: async () => null,
      },
    },
    "__port__/services/mcp-credential-cleanup.ts": {
      reconcilePendingMcpCredentialCleanup: async () => undefined,
      withConfiguredMcp: async (
        _id: string,
        _expected: unknown,
        operation: () => Promise<unknown>,
        _isCurrent: () => boolean,
        onAdmitted?: () => void,
      ) => {
        onAdmitted?.();
        return operation();
      },
    },
    "__port__/services/mcp-oauth.ts": {
      oauthProviderFor: () => undefined,
    },
    "__port__/services/mcp-oauth-store.ts": {
      mcpOAuthStore: {
        get: async (id: string) => oauthSessions.get(id),
      },
    },
    "__port__/services/mcp-provider-auth.ts": {
      mcpProviderAuthenticatedFetch: () => {
        throw new Error("provider auth unused in test");
      },
    },
    "__port__/services/mcp-failure-diagnostics.ts": {
      mcpDiagnostics: {
        degraded: () => undefined,
        recovered: () => undefined,
        shutdown: () => undefined,
      },
    },
    "__port__/services/mcp-mac-apps.ts": {
      desktopStdioLaunch: (server: McpServer) => ({
        command: server.command ?? "node",
        args: server.args ?? [],
        env: server.env,
      }),
      isMcpMacAppOpen: async () => true,
    },
    "__port__/services/imcp-launcher-path.ts": {
      imcpLauncherPath: async () => "/nonexistent",
    },
    "__port__/services/mcp-remote-transport.ts": {
      createMcpRemoteTransport: (input: { serviceUrl: string }) => {
        const server = options.servers.find((entry) => entry.url === input.serviceUrl);
        if (!server) throw new Error(`Unknown remote server URL: ${input.serviceUrl}`);
        const behavior = options.behaviors.get(server.id);
        if (!behavior) throw new Error(`Missing test behavior for ${server.id}`);
        return createSdkTransport(behavior, counterFor(server.id));
      },
    },
    "__port__/services/mcp-stdio-transport.ts": {
      createMcpStdioTransport: (input: { command: string; args?: string[] }) => {
        const server = options.servers.find(
          (entry) => entry.transport === "stdio" && entry.command === input.command,
        );
        if (!server) throw new Error(`Unknown stdio server command: ${input.command}`);
        const behavior = options.behaviors.get(server.id);
        if (!behavior) throw new Error(`Missing test behavior for ${server.id}`);
        return createSdkTransport(behavior, counterFor(server.id));
      },
    },
    "__port__/services/mcp-apps-ledger.ts": {
      MCP_APP_CAPTURE_DETAIL: "mcpAppCapture",
      recordMcpAppCall: () => "capture-token",
    },
    "__port__/services/mcp-config-lease.ts": {
      mcpConfigurationLeases: leases,
    },
    "__port__/services/mcp-status-events.ts": {
      mcpLiveStatus: liveStatus,
      recordMcpConnectionLifecycle: (
        serverId: string,
        event:
          | { type: "connecting" }
          | { type: "connected" }
          | { type: "failed"; error: unknown }
          | { type: "closed" },
      ) => {
        if (event.type === "connecting") liveStatus.connecting(serverId);
        else if (event.type === "connected") liveStatus.connected(serverId);
        else if (event.type === "failed") liveStatus.failed(serverId, event.error);
        else liveStatus.closed(serverId);
      },
    },
    "__port__/services/mcp-field-secrets.ts": {
      mcpStdioApprovals: approvals,
      resolveStoredMcpFieldSecrets: async (server: McpServer) => server,
    },
    "__port__/services/mcp-tool-catalog-cache.ts": {
      mcpToolCatalogCache: catalogCache,
      resolveMcpOAuthCatalogMarker: resolveOAuthMarker,
      resolveMcpToolCatalogFingerprint: async (server: McpServer) =>
        mcpToolCatalogFingerprint(server, await resolveOAuthMarker(server)),
    },
    "__port__/services/subagents/subagent-mcp-credential-production.ts": {
      resolveProductionSubagentMcpCredentialBoundary: async () => ({}),
    },
    "__port__/services/subagents/subagent-mcp-bounded-fetch.ts": {
      createBoundedSubagentMcpFetch: (send: unknown) => send,
    },
  };

  const mod = { exports: {} as Record<string, unknown> };
  new Function("require", "module", "exports", code)(
    (id: string) => ports[id] ?? nodeRequire(id),
    mod,
    mod.exports,
  );
  const exports = mod.exports as typeof import("./mcp.js");
  return {
    ...exports,
    leases,
    liveStatus,
    approvals,
    catalogCache,
    warnings,
    counterFor,
  };
}

async function waitUntil(
  predicate: () => boolean | Promise<boolean>,
  timeoutMs = 3_000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!(await predicate())) {
    if (Date.now() > deadline) {
      throw new Error("Timed out waiting for condition.");
    }
    await new Promise((resolve) => setTimeout(resolve, 15));
  }
}

test("McpManager: recordLiveCatalog, dirty check, hydrateCatalogFromCache, lazy reconnect, and closeAll({ final })", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer();
    const tool = makeTool({ name: "lookup", description: "Look up docs" });
    const behaviors = new Map<string, LiveServerBehavior>([
      [server.id, { tools: [tool], instructions: "Prefer exact matches." }],
    ]);

    // Session 1: live discovery populates persisted catalog cache.
    const session1 = await createMcpManagerHarness({ dir, servers: [server], behaviors });
    const tools1 = await session1.collectMcpAgentTools([server]);
    assert.equal(tools1.length, 1);
    assert.equal(session1.counterFor(server.id).connects, 1);

    const cachePath = path.join(dir, MCP_TOOL_CATALOG_CACHE_FILENAME);
    await waitUntil(() => session1.liveStatus.get(server.id)?.state === "connected");
    // Flush async persistence by reading back through catalogCache.
    await waitUntil(async () => (await session1.catalogCache.get(server)) !== undefined);
    const persisted = await session1.catalogCache.get(server);
    assert.ok(persisted);
    assert.equal(persisted.instructions, "Prefer exact matches.");
    assert.equal(persisted.tools[0]?.name, "lookup");

    // Repeated turns and tool calls with unchanged catalog must NOT rewrite the file.
    const statBefore = await fs.stat(cachePath);
    const tools1Again = await session1.collectMcpAgentTools([server]);
    await tools1Again[0]!.execute("call-1", { query: "abc" }, new AbortController().signal);
    await tools1Again[0]!.execute("call-2", { query: "def" }, new AbortController().signal);
    await session1.catalogCache.get(server);
    const statAfter = await fs.stat(cachePath);
    assert.equal(
      statAfter.ino,
      statBefore.ino,
      "unchanged turns/calls must not rewrite disk cache",
    );

    // Final shutdown preserves persisted catalog on disk for next launch.
    await session1.mcpManager.closeAll({ final: true });
    assert.equal(session1.mcpManager.isShutDown, true);
    assert.ok(
      await session1.catalogCache.get(server),
      "closeAll({ final: true }) preserves disk cache",
    );

    // Session 2 (restart): hydrateCatalogFromCache populates closed status with 0 connections,
    // and collectMcpAgentTools serves cached tools and lazily reconnects on execute.
    const session2 = await createMcpManagerHarness({ dir, servers: [server], behaviors });
    await session2.hydrateMcpCatalogFromCache([server]);
    assert.equal(session2.counterFor(server.id).connects, 0);
    assert.equal(session2.liveStatus.get(server.id)?.state, "closed");
    assert.equal(session2.liveStatus.get(server.id)?.toolCount, 1);

    const resolved = await session2.mcpManager.resolveCachedCatalog(server);
    assert.ok(resolved);
    assert.equal(resolved.tools[0]?.name, "lookup");

    // Build agent tools directly from cache without connecting, then execute -> lazy reconnect!
    const gen = session2.mcpManager.connectionGeneration(server.id);
    const ctx = await session2.mcpManager.agentContextFor(server, gen, undefined, [server], {
      allowCachedCatalog: true,
    });
    assert.equal(ctx.fromCache, true);
    assert.equal(session2.counterFor(server.id).connects, 0);
    assert.equal(ctx.tools.length, 1);

    const result = await ctx.tools[0]!.execute(
      "call-lazy",
      { query: "hi" },
      new AbortController().signal,
    );
    assert.equal(session2.counterFor(server.id).connects, 1, "tool call lazily connected");
    assert.equal(session2.counterFor(server.id).calls, 1);
    assert.match(JSON.stringify(result), /ok:lookup:hi/u);

    // Non-final closeAll (Reset connections) clears both retained and persisted disk cache.
    await session2.mcpManager.closeAll();
    assert.equal(await session2.catalogCache.get(server), undefined);
    assert.equal(await session2.mcpManager.resolveCachedCatalog(server), undefined);
    await session2.mcpManager.closeAll({ final: true });
  });
});

test("McpManager: real lease invalidation evicts retained, built, and persisted catalogs", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer();
    const behaviors = new Map<string, LiveServerBehavior>([[server.id, { tools: [makeTool()] }]]);
    const harness = await createMcpManagerHarness({ dir, servers: [server], behaviors });

    await harness.collectMcpAgentTools([server]);
    await waitUntil(async () => (await harness.catalogCache.get(server)) !== undefined);
    assert.ok(await harness.mcpManager.resolveCachedCatalog(server));
    assert.equal(harness.mcpManager.peekBuiltTools([server.id]).length, 1);

    // Real McpManager constructor + mcp-tool-catalog-cache lease listener evicts everything.
    harness.leases.invalidate(server.id);
    assert.equal(harness.mcpManager.peekBuiltTools([server.id]).length, 0);
    await waitUntil(async () => (await harness.catalogCache.get(server)) === undefined);
    assert.equal(await harness.mcpManager.resolveCachedCatalog(server), undefined);
    await harness.mcpManager.closeAll({ final: true });
  });
});

test("McpManager: stdio approval revocation blocks cached catalog in resolveCachedCatalog, hydrateCatalogFromCache, and agentContextFor", async () => {
  await withTempDir(async (dir) => {
    const stdioServer = makeServer({
      id: "local-cli",
      name: "Local CLI",
      transport: "stdio",
      url: undefined,
      command: "local-mcp-bin",
      args: ["--serve"],
    });
    const behaviors = new Map<string, LiveServerBehavior>([
      [stdioServer.id, { tools: [makeTool({ name: "local_tool" })] }],
    ]);
    const harness = await createMcpManagerHarness({ dir, servers: [stdioServer], behaviors });

    // Approve stdio launch -> live discovery succeeds and caches catalog.
    await harness.approvals.approve(stdioServer);
    const liveTools = await harness.collectMcpAgentTools([stdioServer], { strict: true });
    assert.equal(liveTools.length, 1);
    await waitUntil(async () => (await harness.catalogCache.get(stdioServer)) !== undefined);

    // Close idle/restart simulation without revoking approval -> cached catalog is served.
    await harness.mcpManager.closeAll({ final: true });
    const restarted = await createMcpManagerHarness({ dir, servers: [stdioServer], behaviors });
    assert.ok(await restarted.mcpManager.resolveCachedCatalog(stdioServer));

    // Revoke stdio approval -> cached catalog MUST NOT be served or hydrated!
    await restarted.approvals.forget(stdioServer.id);
    assert.equal(await restarted.mcpManager.resolveCachedCatalog(stdioServer), undefined);

    await restarted.hydrateMcpCatalogFromCache([stdioServer]);
    assert.equal(
      restarted.liveStatus.get(stdioServer.id),
      undefined,
      "unapproved stdio server must not hydrate cached tools into live status",
    );

    await assert.rejects(
      () =>
        restarted.mcpManager.agentContextFor(
          stdioServer,
          restarted.mcpManager.connectionGeneration(stdioServer.id),
          undefined,
          [stdioServer],
          { allowCachedCatalog: true },
        ),
      (error: unknown) =>
        error instanceof Error &&
        (error as { code?: string }).code === "mcp-stdio-approval-required" &&
        /Approve it in Settings → Skills & Connectors → Connectors/u.test(error.message),
    );
    assert.equal(restarted.counterFor(stdioServer.id).connects, 0);
    await restarted.mcpManager.closeAll({ final: true });
  });
});

test("McpManager: _meta visibility filters cached app-only tools and _meta drift fails closed on lazy reconnect", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer();
    const visibleTool = makeTool({
      name: "show_widget",
      _meta: { ui: { resourceUri: "ui://widget/v1", visibility: ["model", "app"] } },
    });
    const appOnlyTool = makeTool({
      name: "internal_refresh",
      _meta: { ui: { resourceUri: "ui://widget/v1", visibility: ["app"] } },
    });
    const behavior: LiveServerBehavior = { tools: [visibleTool, appOnlyTool] };
    const behaviors = new Map<string, LiveServerBehavior>([[server.id, behavior]]);

    // Session 1: persist catalog containing both model-visible and app-only tools.
    const session1 = await createMcpManagerHarness({ dir, servers: [server], behaviors });
    await session1.collectMcpAgentTools([server]);
    await waitUntil(async () => (await session1.catalogCache.get(server)) !== undefined);
    await session1.mcpManager.closeAll({ final: true });

    // Session 2: build tools from cache. App-only tool must be filtered out; model tool is offered.
    const session2 = await createMcpManagerHarness({ dir, servers: [server], behaviors });
    const gen = session2.mcpManager.connectionGeneration(server.id);
    const cachedCtx = await session2.mcpManager.agentContextFor(server, gen, undefined, [server], {
      allowCachedCatalog: true,
    });
    assert.equal(cachedCtx.fromCache, true);
    assert.equal(cachedCtx.tools.length, 1, "app-only cached tool must not be offered to model");
    assert.match(cachedCtx.tools[0]!.name, /show_widget/u);

    // Before lazy reconnect executes, live server changes show_widget to app-only!
    behavior.tools = [
      {
        ...visibleTool,
        _meta: { ui: { resourceUri: "ui://widget/v1", visibility: ["app"] } },
      },
      appOnlyTool,
    ];
    await assert.rejects(
      () =>
        cachedCtx.tools[0]!.execute(
          "call-drift",
          { query: "blocked" },
          new AbortController().signal,
        ),
      /changed\. Refresh the connection/u,
    );
    assert.equal(
      session2.counterFor(server.id).calls,
      0,
      "tools/call must never execute when live _meta became app-only",
    );
    // Wait for background recordLiveCatalog write from live reconnect before cleanup.
    await waitUntil(async () => {
      const entry = await session2.catalogCache.get(server);
      const meta = entry?.tools[0]?._meta as { ui?: { visibility?: string[] } } | undefined;
      return meta?.ui?.visibility?.length === 1 && meta.ui.visibility[0] === "app";
    });
    await session2.mcpManager.closeAll({ final: true });
  });
});

test("McpManager: live failure cache fallback triggers forceLive prewarm reconnect instead of being gated by a fallback failure record", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer();
    const initialTool = makeTool({ name: "v1_tool" });
    const updatedTool = makeTool({ name: "v2_tool" });
    let activeSdkServer: Server | undefined;
    let failNextList = false;
    const behavior: LiveServerBehavior = {
      tools: [initialTool],
      listChanged: true,
      onServer: (sdk) => {
        activeSdkServer = sdk;
      },
      failList: () => {
        if (failNextList) {
          failNextList = false;
          return new Error("transient list error");
        }
        return undefined;
      },
    };
    const harness = await createMcpManagerHarness({
      dir,
      servers: [server],
      behaviors: new Map([[server.id, behavior]]),
    });

    // 1. Live discovery connects and caches v1_tool.
    const tools1 = await harness.collectMcpAgentTools([server]);
    assert.equal(tools1.length, 1);
    assert.match(tools1[0]!.name, /v1_tool/u);
    assert.equal(harness.counterFor(server.id).lists, 1);
    await waitUntil(async () => (await harness.catalogCache.get(server)) !== undefined);

    // 2. Server announces list_changed (drops in-memory toolInventories while client stays connected).
    // Next live tools/list fails once, triggering the failed-live -> cached-catalog fallback branch!
    behavior.tools = [updatedTool];
    failNextList = true;
    await activeSdkServer!.sendToolListChanged();
    await new Promise((resolve) => setTimeout(resolve, 25));

    // Turn falls back to cached v1_tool, must NOT record a blocking recentFailure,
    // and triggers background forceLive prewarm which succeeds and refreshes to v2_tool!
    const fallbackTools = await harness.collectMcpAgentTools([server]);
    assert.equal(fallbackTools.length, 1);
    assert.match(fallbackTools[0]!.name, /v1_tool/u);
    assert.equal(
      harness.mcpManager.recentFailure(server.id),
      undefined,
      "cache fallback must not gate the triggered forceLive prewarm",
    );

    await waitUntil(() => harness.counterFor(server.id).lists >= 3);
    await waitUntil(async () => {
      const entry = await harness.mcpManager.resolveCachedCatalog(server);
      return entry?.tools[0]?.name === "v2_tool";
    });
    assert.equal(harness.liveStatus.get(server.id)?.state, "connected");
    await harness.mcpManager.closeAll({ final: true });

    // 3. When a background forceLive prewarm itself fails, the 45s recentFailure backoff
    // gates subsequent prewarms while cached fallback remains available.
    const h2 = await createMcpManagerHarness({
      dir,
      servers: [server],
      behaviors: new Map([
        [
          server.id,
          {
            tools: [updatedTool],
            failConnect: () => {
              if (h2.counterFor(server.id).connects === 1) {
                return new Error("server unreachable");
              }
              return undefined;
            },
          },
        ],
      ]),
    });
    h2.prewarmMcpServers([server]);
    await waitUntil(() => h2.mcpManager.recentFailure(server.id) !== undefined);
    assert.equal(h2.counterFor(server.id).connects, 1);

    const duringBackoff = await h2.collectMcpAgentTools([server]);
    assert.equal(duringBackoff.length, 1);
    await new Promise((resolve) => setTimeout(resolve, 40));
    assert.equal(
      h2.counterFor(server.id).connects,
      1,
      "recentFailure backoff gates repeated prewarms",
    );

    // Once backoff clears, the next cached turn triggers forceLive prewarm and reconnects.
    h2.mcpManager.clearFailure(server.id);
    await h2.collectMcpAgentTools([server]);
    await waitUntil(() => h2.counterFor(server.id).connects >= 2);
    await waitUntil(() => h2.liveStatus.get(server.id)?.state === "connected");
    await h2.mcpManager.closeAll({ final: true });
  });
});

test("McpManager: uncacheable live inventory evicts stale cached catalog and logs warning instead of serving a subset", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer();
    const behavior: LiveServerBehavior = { tools: [makeTool({ name: "good_tool" })] };
    const behaviors = new Map<string, LiveServerBehavior>([[server.id, behavior]]);
    const harness = await createMcpManagerHarness({ dir, servers: [server], behaviors });

    // Persist initial good catalog.
    await harness.collectMcpAgentTools([server]);
    await waitUntil(async () => (await harness.catalogCache.get(server)) !== undefined);

    // Server now adds a tool whose description exceeds MAX_TOOL_DESCRIPTION_CHARS (16,384).
    behavior.tools = [
      makeTool({ name: "good_tool" }),
      makeTool({ name: "oversized_tool", description: "x".repeat(20_000) }),
    ];
    // Reconnect to force fresh live discovery (disconnect clears previous client).
    await harness.mcpManager.disconnect(server.id);
    // Re-seed an old entry on disk to verify recordLiveCatalog explicitly evicts stale entries.
    await harness.catalogCache.set(server.id, {
      fingerprint: mcpToolCatalogFingerprint(server)!,
      tools: [makeTool({ name: "stale_tool" })],
      resources: false,
    });
    assert.ok(await harness.catalogCache.get(server));

    // Live strict discovery sees the oversized tool -> must evict stale entry and warn.
    const liveTools = await harness.collectMcpAgentTools([server], { strict: true });
    assert.equal(liveTools.length, 2, "live turn still gets both tools");
    await waitUntil(() => harness.warnings.some((w) => w.includes("exceeded cache bounds")));
    await waitUntil(async () => (await harness.catalogCache.get(server)) === undefined);
    assert.equal(await harness.mcpManager.resolveCachedCatalog(server), undefined);
    await harness.mcpManager.closeAll({ final: true });
  });
});
