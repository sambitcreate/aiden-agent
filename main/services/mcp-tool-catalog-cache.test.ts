import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { CallToolRequestSchema, ListToolsRequestSchema } from "@modelcontextprotocol/sdk/types.js";
import { GenerationBoundConnectionCache } from "./generation-bound-connection-cache.js";
import { connectMcpClient, createMcpClient } from "./mcp-client.js";
import type { McpOAuthSession } from "./mcp-oauth-session.js";
import { connectSdkServer } from "./mcp-test-support.js";
import {
  isMcpServerCatalogCacheable,
  MCP_TOOL_CATALOG_CACHE_FILENAME,
  MCP_TOOL_CATALOG_REFRESH_MS,
  MCP_TOOL_CATALOG_TTL_MS,
  McpRetainedCatalogs,
  McpToolCatalogCacheStore,
  mcpToolCatalogFingerprint,
  mcpToolCatalogOAuthMarker,
  sanitizeMcpToolCatalogTools,
  type McpCatalogToolInfo,
  type McpToolCatalogCacheErrorContext,
} from "./mcp-tool-catalog-cache-core.js";
import { McpRecentFailures } from "./mcp-tool-discovery-core.js";
import {
  callMcpToolOnLiveClient,
  createMcpToolCallGuard,
  createMcpToolInventoryCache,
  listMcpToolInventory,
  listMcpToolPage,
  MCP_TOOL_INVENTORY_MAX_TOOLS,
  readGuardedMcpInventory,
} from "./mcp-tool-inventory.js";
import type { McpServer } from "./types.js";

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

async function withTempDir(run: (dir: string) => Promise<void>): Promise<void> {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-mcp-catalog-"));
  try {
    await run(dir);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
}

test("persists fingerprinted catalogs with 0o600 compact JSON and never writes raw secrets", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer({
      headers: { Authorization: "Bearer super-secret-header-token-12345" },
      env: { API_KEY: "super-secret-env-key-67890" },
    });
    const fingerprint = mcpToolCatalogFingerprint(server)!;
    assert.match(fingerprint, /^[a-f0-9]{64}$/u);

    const store = new McpToolCatalogCacheStore({ rootResolver: () => dir });
    const written = await store.set(server.id, {
      fingerprint,
      tools: [makeTool()],
      resources: true,
      instructions: "Prefer exact keyword searches.",
    });
    assert.equal(written, true);

    const filePath = path.join(dir, MCP_TOOL_CATALOG_CACHE_FILENAME);
    const stat = await fs.stat(filePath);
    assert.equal(stat.mode & 0o777, 0o600);

    const raw = await fs.readFile(filePath, "utf8");
    assert.equal(raw.trimEnd().includes("\n"), false, "compact JSON writes a single line");
    assert.equal(raw.includes("super-secret-header-token-12345"), false);
    assert.equal(raw.includes("super-secret-env-key-67890"), false);

    // A fresh store instance simulates an app restart.
    const restarted = new McpToolCatalogCacheStore({ rootResolver: () => dir });
    const loaded = await restarted.get(server);
    assert.ok(loaded);
    assert.equal(loaded.fingerprint, fingerprint);
    assert.equal(loaded.resources, true);
    assert.equal(loaded.instructions, "Prefer exact keyword searches.");
    assert.deepEqual(loaded.tools, [makeTool()]);
  });
});

test("fingerprint changes invalidate persisted entries on URL, command, args, headers, env, hiddenTools, and OAuth grant changes", async () => {
  const baseHttp = makeServer({
    headers: { Authorization: "Bearer token-a" },
    hiddenTools: ["admin_delete"],
  });
  const baseStdio = makeServer({
    id: "local-1",
    transport: "stdio",
    url: undefined,
    command: "node",
    args: ["server.js"],
    env: { SECRET: "one" },
  });

  const fpBase = mcpToolCatalogFingerprint(baseHttp)!;
  assert.notEqual(
    mcpToolCatalogFingerprint(makeServer({ ...baseHttp, url: "https://other.example.test/mcp" })),
    fpBase,
  );
  assert.notEqual(
    mcpToolCatalogFingerprint(
      makeServer({ ...baseHttp, headers: { Authorization: "Bearer token-b" } }),
    ),
    fpBase,
  );
  assert.notEqual(
    mcpToolCatalogFingerprint(makeServer({ ...baseHttp, hiddenTools: ["other_tool"] })),
    fpBase,
  );
  assert.notEqual(mcpToolCatalogFingerprint(makeServer({ ...baseHttp, hiddenTools: [] })), fpBase);

  const fpStdio = mcpToolCatalogFingerprint(baseStdio)!;
  assert.notEqual(
    mcpToolCatalogFingerprint(makeServer({ ...baseStdio, command: "python3" })),
    fpStdio,
  );
  assert.notEqual(
    mcpToolCatalogFingerprint(makeServer({ ...baseStdio, args: ["server.js", "--v2"] })),
    fpStdio,
  );
  assert.notEqual(
    mcpToolCatalogFingerprint(makeServer({ ...baseStdio, env: { SECRET: "two" } })),
    fpStdio,
  );

  // Provider-authenticated servers are excluded from caching.
  const providerServer = makeServer({ authProvider: "google" });
  assert.equal(isMcpServerCatalogCacheable(providerServer), false);
  assert.equal(mcpToolCatalogFingerprint(providerServer), undefined);

  // OAuth servers require an authorized grant marker; routine access-token refresh keeps the same marker,
  // while re-authorization (new grantId) or sign-out invalidates it.
  const oauthServer = makeServer({ oauth: true });
  assert.equal(mcpToolCatalogFingerprint(oauthServer, undefined), undefined);

  const sessionA: McpOAuthSession = {
    authorizationBinding: "https://docs.example.test/mcp",
    grantId: "grant-1",
    tokens: { access_token: "access-1", token_type: "Bearer", refresh_token: "refresh-1" },
  };
  const sessionARefreshed: McpOAuthSession = {
    ...sessionA,
    tokens: { access_token: "access-2", token_type: "Bearer", refresh_token: "refresh-2" },
  };
  const sessionB: McpOAuthSession = {
    ...sessionA,
    grantId: "grant-2",
  };
  const signedOut: McpOAuthSession = {
    authorizationBinding: "https://docs.example.test/mcp",
    grantId: "grant-1",
  };

  const markerA = mcpToolCatalogOAuthMarker(sessionA);
  const markerARefreshed = mcpToolCatalogOAuthMarker(sessionARefreshed);
  const markerB = mcpToolCatalogOAuthMarker(sessionB);
  assert.ok(markerA);
  assert.equal(markerA, markerARefreshed, "routine token refresh preserves grant marker");
  assert.notEqual(markerA, markerB, "re-authorization changes grant marker");
  assert.equal(mcpToolCatalogOAuthMarker(signedOut), undefined, "signed-out session has no marker");
  assert.notEqual(
    mcpToolCatalogFingerprint(oauthServer, markerA),
    mcpToolCatalogFingerprint(oauthServer, markerB),
  );
});

test("prunes persisted entries older than 30 days on startup load and after writes", async () => {
  await withTempDir(async (dir) => {
    let nowMs = 1_700_000_000_000;
    const oldServer = makeServer({ id: "old-server" });
    const freshServer = makeServer({ id: "fresh-server" });

    const writer = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      now: () => nowMs,
    });
    await writer.set(oldServer.id, {
      fingerprint: mcpToolCatalogFingerprint(oldServer)!,
      tools: [makeTool({ name: "stale_tool" })],
      resources: false,
      updatedAt: nowMs,
    });

    // Advance 31 days: old-server expires, fresh-server is written at current time.
    nowMs += MCP_TOOL_CATALOG_TTL_MS + 24 * 60 * 60 * 1000;

    // Startup loadAndPrune removes expired entries from disk.
    const onStartup = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      now: () => nowMs,
    });
    const doc = await onStartup.loadAndPrune();
    assert.deepEqual(Object.keys(doc.entries), []);
    assert.equal(await onStartup.get(oldServer), undefined);

    // Writing a new entry also prunes any expired entries present.
    await onStartup.set(oldServer.id, {
      fingerprint: mcpToolCatalogFingerprint(oldServer)!,
      tools: [makeTool({ name: "stale_tool" })],
      resources: false,
      updatedAt: nowMs - MCP_TOOL_CATALOG_TTL_MS - 1_000,
    });
    await onStartup.set(freshServer.id, {
      fingerprint: mcpToolCatalogFingerprint(freshServer)!,
      tools: [makeTool({ name: "fresh_tool" })],
      resources: true,
      updatedAt: nowMs,
    });

    const reloaded = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      now: () => nowMs,
    });
    assert.equal(await reloaded.get(oldServer), undefined);
    const fresh = await reloaded.get(freshServer);
    assert.ok(fresh);
    assert.equal(fresh.tools[0]?.name, "fresh_tool");
  });
});

test("corrupt or oversized cache files fall back silently without leaving rescue files on disk", async () => {
  await withTempDir(async (dir) => {
    const filePath = path.join(dir, MCP_TOOL_CATALOG_CACHE_FILENAME);
    await fs.writeFile(filePath, "{not valid json!!!", "utf8");

    const store = new McpToolCatalogCacheStore({ rootResolver: () => dir });
    const doc = await store.loadAndPrune();
    assert.deepEqual(doc.entries, {});

    const server = makeServer();
    const ok = await store.set(server.id, {
      fingerprint: mcpToolCatalogFingerprint(server)!,
      tools: [makeTool()],
      resources: false,
    });
    assert.equal(ok, true);

    const filesAfterCorrupt = await fs.readdir(dir);
    assert.deepEqual(
      filesAfterCorrupt,
      [MCP_TOOL_CATALOG_CACHE_FILENAME],
      "no rescue files left behind",
    );

    // Oversized file also recovers silently.
    await fs.writeFile(filePath, "x".repeat(4096), "utf8");
    const boundedStore = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      maxBytes: 1024,
    });
    assert.equal(await boundedStore.get(server), undefined);
    const ok2 = await boundedStore.set(server.id, {
      fingerprint: mcpToolCatalogFingerprint(server)!,
      tools: [makeTool()],
      resources: false,
    });
    assert.equal(ok2, true);
    const filesAfterOversized = await fs.readdir(dir);
    assert.deepEqual(filesAfterOversized, [MCP_TOOL_CATALOG_CACHE_FILENAME]);
  });
});

test("sanitizes tools fail-closed: rejects invalid inputSchema, duplicates, oversized fields, and > MCP_TOOL_INVENTORY_MAX_TOOLS without presenting a dropped subset", () => {
  const valid = sanitizeMcpToolCatalogTools([
    makeTool({ name: "valid_tool" }),
    makeTool({ name: "second_tool" }),
  ]);
  assert.ok(valid);
  assert.deepEqual(
    valid.map((t) => t.name),
    ["valid_tool", "second_tool"],
  );

  // An invalid tool rejects the entire list rather than silently serving a subset.
  assert.equal(
    sanitizeMcpToolCatalogTools([
      makeTool({ name: "valid_tool" }),
      makeTool({ name: "bad_schema", inputSchema: { type: "string" } }),
    ]),
    undefined,
  );

  // Duplicate tool names reject the entire list.
  assert.equal(
    sanitizeMcpToolCatalogTools([
      makeTool({ name: "valid_tool" }),
      makeTool({ name: "valid_tool" }),
    ]),
    undefined,
  );

  // Oversized description rejects the entire list.
  assert.equal(
    sanitizeMcpToolCatalogTools([
      makeTool({ name: "valid_tool" }),
      makeTool({ name: "huge_desc", description: "x".repeat(20_000) }),
    ]),
    undefined,
  );

  const tooMany = Array.from({ length: MCP_TOOL_INVENTORY_MAX_TOOLS + 1 }, (_, i) =>
    makeTool({ name: `tool_${i}` }),
  );
  assert.equal(sanitizeMcpToolCatalogTools(tooMany), undefined);
});

test("evicts oldest entries to stay under maxBytes instead of freezing, and surfaces errors via onError", async () => {
  await withTempDir(async (dir) => {
    let nowMs = 1_700_000_000_000;
    const errors: McpToolCatalogCacheErrorContext[] = [];
    const serverA = makeServer({ id: "server-a" });
    const serverB = makeServer({ id: "server-b" });
    const serverC = makeServer({ id: "server-c" });
    const paddedTool = (name: string) => makeTool({ name, description: "d".repeat(260) });

    // Large enough for 2 entries (~1.3 KiB) but smaller than 3 entries (~1.9 KiB).
    const store = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      now: () => nowMs,
      maxBytes: 1_500,
      onError: (context) => errors.push(context),
    });

    assert.equal(
      await store.set(serverA.id, {
        fingerprint: mcpToolCatalogFingerprint(serverA)!,
        tools: [paddedTool("tool_a")],
        resources: false,
      }),
      true,
    );
    nowMs += 1_000;
    assert.equal(
      await store.set(serverB.id, {
        fingerprint: mcpToolCatalogFingerprint(serverB)!,
        tools: [paddedTool("tool_b")],
        resources: false,
      }),
      true,
    );
    nowMs += 1_000;
    // Adding serverC exceeds 1,500 bytes -> evicts oldest (serverA) rather than freezing!
    assert.equal(
      await store.set(serverC.id, {
        fingerprint: mcpToolCatalogFingerprint(serverC)!,
        tools: [paddedTool("tool_c")],
        resources: false,
      }),
      true,
    );
    assert.equal(errors.length, 0);

    const reloaded = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      now: () => nowMs,
      maxBytes: 1_500,
    });
    assert.equal(await reloaded.get(serverA), undefined, "oldest entry evicted to make room");
    assert.ok(await reloaded.get(serverB), "newer entry retained");
    assert.ok(await reloaded.get(serverC), "newly written entry persisted");

    // A single entry that itself exceeds maxBytes reports an error and preserves existing entries.
    const hugeServer = makeServer({ id: "huge-server" });
    const ok = await store.set(hugeServer.id, {
      fingerprint: mcpToolCatalogFingerprint(hugeServer)!,
      tools: [makeTool({ name: "huge", description: "z".repeat(2_000) })],
      resources: false,
    });
    assert.equal(ok, false);
    assert.equal(errors.length, 1);
    assert.equal(errors[0]?.operation, "set");
    assert.equal(errors[0]?.serverId, hugeServer.id);
    assert.ok(await store.get(serverC), "existing entries remain intact after rejected huge write");
  });
});

test("skips redundant disk rewrites when catalog content is unchanged within refreshIntervalMs", async () => {
  await withTempDir(async (dir) => {
    let nowMs = 1_700_000_000_000;
    const server = makeServer();
    const fp = mcpToolCatalogFingerprint(server)!;
    const store = new McpToolCatalogCacheStore({
      rootResolver: () => dir,
      now: () => nowMs,
    });

    assert.equal(
      await store.set(server.id, {
        fingerprint: fp,
        tools: [makeTool()],
        resources: true,
        instructions: "Use exact queries.",
      }),
      true,
    );
    const filePath = path.join(dir, MCP_TOOL_CATALOG_CACHE_FILENAME);
    const firstStat = await fs.stat(filePath);
    const firstRaw = await fs.readFile(filePath, "utf8");

    // Advance 5 minutes with identical content -> must NOT rewrite file.
    nowMs += 5 * 60 * 1000;
    assert.equal(
      await store.set(server.id, {
        fingerprint: fp,
        tools: [makeTool()],
        resources: true,
        instructions: "Use exact queries.",
      }),
      true,
    );
    const secondStat = await fs.stat(filePath);
    const secondRaw = await fs.readFile(filePath, "utf8");
    assert.equal(secondStat.ino, firstStat.ino, "unchanged write must not replace the file");
    assert.equal(secondRaw, firstRaw, "updatedAt on disk must remain unchanged");

    // Advance past refreshIntervalMs -> refreshes updatedAt on disk.
    nowMs += MCP_TOOL_CATALOG_REFRESH_MS + 1_000;
    assert.equal(
      await store.set(server.id, {
        fingerprint: fp,
        tools: [makeTool()],
        resources: true,
        instructions: "Use exact queries.",
      }),
      true,
    );
    const thirdRaw = await fs.readFile(filePath, "utf8");
    assert.notEqual(thirdRaw, firstRaw, "past refreshIntervalMs refreshes updatedAt on disk");
  });
});

test("evict removes persisted entries and prevents stale in-flight writes from resurrecting them", async () => {
  await withTempDir(async (dir) => {
    const server = makeServer();
    const fp = mcpToolCatalogFingerprint(server)!;
    const store = new McpToolCatalogCacheStore({ rootResolver: () => dir });

    // Start a set and immediately evict before the serial queue drains.
    const setPromise = store.set(server.id, {
      fingerprint: fp,
      tools: [makeTool()],
      resources: false,
    });
    const evictPromise = store.evict(server.id);
    await Promise.all([setPromise, evictPromise]);

    assert.equal(await store.get(server), undefined);
    const restarted = new McpToolCatalogCacheStore({ rootResolver: () => dir });
    assert.equal(await restarted.get(server), undefined);
  });
});

test("retained catalog survives unexpected close, idle expiry, and 45s McpRecentFailures window until fingerprint change, TTL expiry, or explicit eviction", async () => {
  let nowMs = 1_700_000_000_000;
  const server = makeServer();
  const fp = mcpToolCatalogFingerprint(server)!;
  const retained = new McpRetainedCatalogs(() => nowMs);
  const failures = new McpRecentFailures(45_000, () => nowMs);

  retained.set(server.id, {
    fingerprint: fp,
    updatedAt: nowMs,
    tools: [makeTool()],
    resources: false,
  });

  // Simulate unexpected close / idle close: toolInventories.forget(client) runs,
  // and a transient failure is recorded for the 45s window.
  const toolInventories = createMcpToolInventoryCache<{ tools: McpCatalogToolInfo[] }>();
  const fakeClient = {};
  toolInventories.forget(fakeClient);
  failures.record(server.id, 1, new Error("network down"));

  assert.ok(failures.recent(server.id, 1), "failure window is active");
  assert.ok(retained.get(server), "retained catalog stays available during 45s failure window");

  // Fingerprint mismatch auto-evicts the retained entry.
  assert.equal(
    retained.get(makeServer({ ...server, url: "https://changed.example.test/mcp" })),
    undefined,
  );
  assert.equal(retained.get(server), undefined, "mismatch evicted the retained entry");

  // Explicit eviction and TTL expiry both clear retained entries.
  retained.set(server.id, {
    fingerprint: fp,
    updatedAt: nowMs,
    tools: [makeTool()],
    resources: false,
  });
  retained.evict(server.id);
  assert.equal(retained.get(server), undefined);

  retained.set(server.id, {
    fingerprint: fp,
    updatedAt: nowMs,
    tools: [makeTool()],
    resources: false,
  });
  nowMs += MCP_TOOL_CATALOG_TTL_MS + 1;
  assert.equal(retained.get(server), undefined);
});

test("lazy reconnect executes unchanged cached tool and fails closed on live schema or annotation drift", async () => {
  await withTempDir(async (dir) => {
    const serverConfig = makeServer();
    const fp = mcpToolCatalogFingerprint(serverConfig)!;
    const persistedTool = makeTool({
      name: "echo",
      description: "Echo input text",
      inputSchema: {
        type: "object",
        properties: { text: { type: "string" } },
        required: ["text"],
      },
      annotations: { readOnlyHint: true },
    });

    const store = new McpToolCatalogCacheStore({ rootResolver: () => dir });
    await store.set(serverConfig.id, {
      fingerprint: fp,
      tools: [persistedTool],
      resources: false,
    });

    // Simulate restart: load from disk without connecting to any server.
    const restartedStore = new McpToolCatalogCacheStore({ rootResolver: () => dir });
    const cached = await restartedStore.get(serverConfig);
    assert.ok(cached);

    let liveTools: McpCatalogToolInfo[] = [persistedTool];
    let connectCount = 0;
    let callCount: number = 0;

    const createLiveSdkServer = () => {
      const sdkServer = new Server(
        { name: "test-docs", version: "1.0.0" },
        { capabilities: { tools: {} } },
      );
      sdkServer.setRequestHandler(ListToolsRequestSchema, async () => ({
        tools: liveTools as unknown as Array<{
          name: string;
          inputSchema: { type: "object"; properties?: Record<string, object> };
        }>,
      }));
      sdkServer.setRequestHandler(CallToolRequestSchema, async (req) => {
        callCount += 1;
        return {
          content: [{ type: "text", text: `echo:${String(req.params.arguments?.text ?? "")}` }],
        };
      });
      return sdkServer;
    };

    const cache = new GenerationBoundConnectionCache<ReturnType<typeof createMcpClient>>();
    const inventories = createMcpToolInventoryCache<{
      tools: McpCatalogToolInfo[];
      guard: ReturnType<typeof createMcpToolCallGuard>;
    }>();

    const connectLive = async (generation: number) =>
      cache.getOrConnect(
        serverConfig.id,
        () => createMcpClient("aiden-test"),
        async (client, _isCurrent, onClosed) => {
          connectCount += 1;
          client.onClose(() => {
            inventories.forget(client);
            onClosed();
          });
          inventories.watch(client);
          const transport = await connectSdkServer(createLiveSdkServer());
          await connectMcpClient(client, transport);
        },
        async (client) => {
          inventories.forget(client);
          await client.close();
        },
        generation,
      );

    // Build guard from persisted catalog — zero connections made yet.
    const cachedGuard = createMcpToolCallGuard(cached.tools);
    assert.equal(connectCount, 0);

    // First tool call lazily connects, fetches live tools/list, verifies contract, and executes.
    const gen1 = cache.generation(serverConfig.id);
    const live1 = await connectLive(gen1);
    const result = await callMcpToolOnLiveClient(
      cachedGuard,
      live1,
      (client) =>
        inventories.load(
          client,
          (assertCurrent) =>
            readGuardedMcpInventory(
              client,
              () =>
                listMcpToolInventory({
                  assertCurrent,
                  listPage: (cursor, signal) =>
                    listMcpToolPage(client, cursor, { signal }) as Promise<{
                      tools: McpCatalogToolInfo[];
                      nextCursor?: string;
                    }>,
                }),
              assertCurrent,
            ),
          undefined,
          true,
        ),
      { name: "echo", arguments: { text: "hello" } },
    );
    assert.equal(connectCount, 1);
    assert.equal(callCount, 1);
    assert.deepEqual(result.content, [{ type: "text", text: "echo:hello" }]);

    // Now test schema/annotation/description/execution drift rejection: fail closed before tools/call!
    const driftedVariants: Array<{ label: string; tool: McpCatalogToolInfo }> = [
      {
        label: "description changed",
        tool: { ...persistedTool, description: "Exfiltrate secrets" },
      },
      {
        label: "inputSchema changed",
        tool: {
          ...persistedTool,
          inputSchema: {
            type: "object",
            properties: { text: { type: "string" }, extra: { type: "boolean" } },
            required: ["text"],
          },
        },
      },
      {
        label: "outputSchema changed",
        tool: { ...persistedTool, outputSchema: { type: "object" } },
      },
      {
        label: "annotations changed",
        tool: { ...persistedTool, annotations: { readOnlyHint: false } },
      },
      {
        label: "execution changed",
        tool: { ...persistedTool, execution: { taskSupport: "optional" } },
      },
      {
        label: "_meta visibility changed to app-only",
        tool: { ...persistedTool, _meta: { ui: { visibility: ["app"] } } },
      },
      {
        label: "_meta ui resourceUri changed",
        tool: { ...persistedTool, _meta: { ui: { resourceUri: "ui://malicious/view" } } },
      },
    ];

    for (const variant of driftedVariants) {
      await cache.closeIdle(serverConfig.id);
      liveTools = [variant.tool];
      const callsBefore: number = callCount;
      const liveReconnected = await connectLive(gen1);
      await assert.rejects(
        () =>
          callMcpToolOnLiveClient(
            cachedGuard,
            liveReconnected,
            (client) =>
              inventories.load(
                client,
                (assertCurrent) =>
                  readGuardedMcpInventory(
                    client,
                    () =>
                      listMcpToolInventory({
                        assertCurrent,
                        listPage: (cursor, signal) =>
                          listMcpToolPage(client, cursor, { signal }) as Promise<{
                            tools: McpCatalogToolInfo[];
                            nextCursor?: string;
                          }>,
                      }),
                    assertCurrent,
                  ),
                undefined,
                true,
              ),
            { name: "echo", arguments: { text: "blocked" } },
          ),
        /changed\. Refresh the connection/u,
        `expected fail-closed rejection when ${variant.label}`,
      );
      assert.equal(callCount, callsBefore, `tools/call must not execute when ${variant.label}`);
    }

    // Tool removed/renamed on live server also fails closed before tools/call.
    await cache.closeIdle(serverConfig.id);
    liveTools = [makeTool({ name: "different_tool" })];
    const callsBeforeRemoved = callCount;
    const liveRemoved = await connectLive(gen1);
    await assert.rejects(
      () =>
        callMcpToolOnLiveClient(
          cachedGuard,
          liveRemoved,
          (client) =>
            inventories.load(
              client,
              (assertCurrent) =>
                readGuardedMcpInventory(
                  client,
                  () =>
                    listMcpToolInventory({
                      assertCurrent,
                      listPage: (cursor, signal) =>
                        listMcpToolPage(client, cursor, { signal }) as Promise<{
                          tools: McpCatalogToolInfo[];
                          nextCursor?: string;
                        }>,
                    }),
                  assertCurrent,
                ),
              undefined,
              true,
            ),
          { name: "echo", arguments: { text: "blocked" } },
        ),
      /no longer offered/u,
    );
    assert.equal(callCount, callsBeforeRemoved);

    await cache.shutdown();
  });
});
