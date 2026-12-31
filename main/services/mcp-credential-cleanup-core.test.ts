import assert from "node:assert/strict";
import test from "node:test";
import {
  externalMcpRuntimeConfigChanged,
  mcpCredentialCleanupAfterConfig,
  mcpCredentialConnectionSnapshot,
  mcpRuntimeConnectionSnapshot,
  parsePendingMcpCredentialCleanup,
  pendingMcpCredentialCleanupForRemove,
  pendingMcpCredentialCleanupForSave,
  reconcileExternalMcpTransition,
  replaceMcpCredentialAfterDisconnect,
  sameMcpCredentialConnection,
  sameMcpRuntimeConnection,
} from "./mcp-credential-cleanup-core.js";
import { createLastSafeSnapshotReload } from "./portable-config-watch-core.js";
import {
  BOT_CONNECT_CARD_ENTRY_KIND,
  createBotLiveProjection,
} from "./bot-runtime/live-projection.js";
import { mcpServerOffersTools } from "../../renderer/shared/mcp-exposure.js";
import type { McpServer } from "./types.js";

test("preset credential replacement waits for connection invalidation", async () => {
  const events: string[] = [];
  let releaseDisconnect!: () => void;
  const disconnected = new Promise<void>((resolve) => {
    releaseDisconnect = resolve;
  });
  const replacement = replaceMcpCredentialAfterDisconnect(
    async () => {
      events.push("disconnect-start");
      await disconnected;
      events.push("disconnect-end");
    },
    async () => {
      events.push("replace");
      return "done";
    },
  );

  await Promise.resolve();
  assert.deepEqual(events, ["disconnect-start"]);
  releaseDisconnect();
  assert.equal(await replacement, "done");
  assert.deepEqual(events, ["disconnect-start", "disconnect-end", "replace"]);
});

const server = {
  id: "mcp-server",
  name: "MCP",
  transport: "http" as const,
  url: "https://mcp.example",
  enabled: true,
  oauth: true,
};

test("MCP removal clears credentials only after the intended server is absent", () => {
  const pending = {
    version: 1 as const,
    kind: "remove" as const,
    serverId: server.id,
    previous: mcpCredentialConnectionSnapshot(server),
    target: null,
  };
  assert.deepEqual(mcpCredentialCleanupAfterConfig(pending, server), {
    resolved: true,
    clearOAuth: false,
    clearPresetKey: false,
  });
  assert.deepEqual(mcpCredentialCleanupAfterConfig(pending, undefined), {
    resolved: true,
    clearOAuth: true,
    clearPresetKey: true,
  });
});

test("same-id replacement after removal resolves by clearing old credentials", () => {
  const pending = {
    version: 1 as const,
    kind: "remove" as const,
    serverId: server.id,
    previous: mcpCredentialConnectionSnapshot(server),
    target: null,
  };
  assert.deepEqual(
    mcpCredentialCleanupAfterConfig(pending, { ...server, url: "https://other.example" }),
    { resolved: true, clearOAuth: true, clearPresetKey: true },
  );
});

test("OAuth disable clears tokens only after the exact new config is visible", () => {
  const disabled = { ...server, oauth: false };
  const pending = {
    version: 1 as const,
    kind: "disable-oauth" as const,
    serverId: server.id,
    previous: mcpCredentialConnectionSnapshot(server),
    target: mcpCredentialConnectionSnapshot(disabled),
  };
  assert.equal(mcpCredentialCleanupAfterConfig(pending, server).clearOAuth, false);
  assert.equal(mcpCredentialCleanupAfterConfig(pending, disabled).clearOAuth, true);
  assert.equal(
    mcpCredentialCleanupAfterConfig(pending, { ...disabled, url: "https://other.example" })
      .clearPresetKey,
    true,
    "a second endpoint edit clears stale API-key credentials instead of wedging the journal",
  );
});

test("a cleanup journal resolves safely when the portable file skips past its target", () => {
  const target = { ...server, url: "https://target.example" };
  const advanced = { ...server, url: "https://advanced.example" };
  const pending = {
    version: 1 as const,
    kind: "replace" as const,
    serverId: server.id,
    previous: mcpCredentialConnectionSnapshot(server),
    target: mcpCredentialConnectionSnapshot(target),
  };

  assert.deepEqual(mcpCredentialCleanupAfterConfig(pending, advanced), {
    resolved: true,
    clearOAuth: true,
    clearPresetKey: true,
  });
});

test("pending MCP cleanup records are strict, bounded, and carry both snapshots", () => {
  const pending = {
    version: 1,
    kind: "remove",
    serverId: "mcp-server",
    previous: mcpCredentialConnectionSnapshot(server),
    target: null,
  };
  assert.deepEqual(parsePendingMcpCredentialCleanup(pending), pending);
  assert.throws(
    () => parsePendingMcpCredentialCleanup({ ...pending, version: 2 }),
    /Invalid pending MCP credential cleanup/u,
  );
  assert.throws(
    () =>
      parsePendingMcpCredentialCleanup({
        ...pending,
        previous: { ...pending.previous, id: "different" },
      }),
    /Invalid pending MCP credential cleanup/u,
  );
});

test("cleanup intent is derived from the configuration current inside mutation admission", () => {
  const firstTarget = { ...server, url: "https://first.example" };
  const secondTarget = { ...server, url: "https://second.example" };
  const afterFirstCommit = pendingMcpCredentialCleanupForSave(firstTarget, secondTarget);

  assert.deepEqual(afterFirstCommit, {
    version: 1,
    kind: "replace",
    serverId: server.id,
    previous: mcpCredentialConnectionSnapshot(firstTarget),
    target: mcpCredentialConnectionSnapshot(secondTarget),
  });
  assert.deepEqual(pendingMcpCredentialCleanupForSave(secondTarget, secondTarget), null);
  assert.deepEqual(pendingMcpCredentialCleanupForRemove(undefined, server.id), null);
  assert.deepEqual(pendingMcpCredentialCleanupForRemove(firstTarget, server.id), {
    version: 1,
    kind: "remove",
    serverId: server.id,
    previous: mcpCredentialConnectionSnapshot(firstTarget),
    target: null,
  });
});

test("runtime admission includes non-secret name and enabled changes", () => {
  const credentialSnapshot = mcpCredentialConnectionSnapshot(server);
  const renamed = { ...server, name: "Renamed MCP" };
  const disabled = { ...server, enabled: false };

  assert.equal(
    sameMcpCredentialConnection(credentialSnapshot, mcpCredentialConnectionSnapshot(renamed)),
    true,
    "display-only changes do not trigger credential deletion",
  );
  assert.equal(
    sameMcpRuntimeConnection(
      mcpRuntimeConnectionSnapshot(server),
      mcpRuntimeConnectionSnapshot(renamed),
    ),
    false,
  );
  assert.equal(
    sameMcpRuntimeConnection(
      mcpRuntimeConnectionSnapshot(server),
      mcpRuntimeConnectionSnapshot(disabled),
    ),
    false,
    "an in-flight enabled admission cannot survive an external disable",
  );
});

test("exposure changes move the runtime fence without touching credentials", () => {
  const hidden = { ...server, exposure: "hidden" as const };
  const hiddenTool = { ...server, hiddenTools: ["lookup"] };
  for (const changed of [hidden, hiddenTool]) {
    assert.equal(
      sameMcpRuntimeConnection(
        mcpRuntimeConnectionSnapshot(server),
        mcpRuntimeConnectionSnapshot(changed),
      ),
      false,
    );
    assert.equal(
      pendingMcpCredentialCleanupForSave(server, changed),
      null,
      "hiding never signs out",
    );
  }
  // Defaults and list order are not exposure changes.
  assert.deepEqual(
    mcpRuntimeConnectionSnapshot({ ...server, exposure: "auto", hiddenTools: [] }),
    mcpRuntimeConnectionSnapshot(server),
  );
  assert.deepEqual(
    mcpRuntimeConnectionSnapshot({ ...server, hiddenTools: ["b", "a"] }),
    mcpRuntimeConnectionSnapshot({ ...server, hiddenTools: ["a", "b"] }),
  );
});

test("changing OAuth metadata authority rotates the credential identity and survives cleanup journal parsing", () => {
  const target = { ...server, authServerMetadataUrl: "https://identity.test/metadata" };
  const pending = pendingMcpCredentialCleanupForSave(server, target);
  assert.ok(pending);
  assert.deepEqual(parsePendingMcpCredentialCleanup(pending), pending);
  assert.equal(
    sameMcpRuntimeConnection(
      mcpRuntimeConnectionSnapshot(server),
      mcpRuntimeConnectionSnapshot(target),
    ),
    false,
  );
  assert.deepEqual(mcpCredentialCleanupAfterConfig(pending!, target), {
    resolved: true,
    clearOAuth: true,
    clearPresetKey: true,
  });
});

test("a journal written before credentials stopped covering env/header values recovers an uncommitted edit without clearing anything", () => {
  const configured = {
    id: "docs",
    name: "Docs",
    transport: "http" as const,
    url: "https://docs.example.test/mcp",
    headers: { Authorization: "Bearer secret" },
    env: undefined,
    oauth: true,
    enabled: true,
  };
  // The previous writer stored full snapshots, env/header hashes included.
  const persisted = JSON.parse(
    JSON.stringify({
      version: 1,
      kind: "replace",
      serverId: "docs",
      previous: mcpCredentialConnectionSnapshot(configured),
      target: mcpCredentialConnectionSnapshot({
        ...configured,
        url: "https://moved.example.test/mcp",
      }),
    }),
  );
  assert.match(JSON.stringify(persisted.previous), /headersHash/u);
  // The edit never committed: config still matches the journal's previous server.
  const pending = parsePendingMcpCredentialCleanup(persisted);
  assert.deepEqual(mcpCredentialCleanupAfterConfig(pending, configured), {
    resolved: true,
    clearOAuth: false,
    clearPresetKey: false,
  });
  // Had the edit committed, the old credentials would still be cleared.
  assert.equal(
    mcpCredentialCleanupAfterConfig(pending, {
      ...configured,
      url: "https://moved.example.test/mcp",
    }).clearOAuth,
    true,
  );
});

test("reconcileExternalMcpTransition refreshes connect cards on added servers and enablement/exposure edits without live clients", async () => {
  const notionServer: McpServer = {
    id: "preset-notion",
    name: "Notion",
    transport: "http",
    url: "https://mcp.notion.com/mcp",
    enabled: true,
    oauth: true,
    presetId: "notion",
  };
  let configuredServers: McpServer[] = [];
  let diskServers: McpServer[] = [];
  let configVersion = 0;
  let loadedVersion = 0;

  let resolveClosed!: () => void;
  const closed = new Promise<void>((resolve) => {
    resolveClosed = resolve;
  });
  const transcriptEntries = [
    {
      id: 1,
      kind: BOT_CONNECT_CARD_ENTRY_KIND,
      data: { type: "connect_card", pluginId: "notion", reason: "Notes", status: "pending" },
    },
  ];
  const latestCardStatuses: string[] = [];

  const projection = createBotLiveProjection({
    conversation: async () =>
      ({
        watch: async () => ({
          value: { entries: transcriptEntries, docs: {} },
          start() {},
          stop: async () => {},
          closed,
        }),
        context: async () => ({ entries: transcriptEntries }),
      }) as never,
    state: async () => ({ kind: "idle" }),
    quietInputs: async (_botId, ids) => new Map(ids.map((id) => [id, false])),
    connectCardStatus: async () => {
      const current = configuredServers.find((entry) => entry.id === notionServer.id);
      return current?.enabled && mcpServerOffersTools(current) ? "connected" : "pending";
    },
  });

  const sub = await projection.subscribe("bot:a", {
    send(event) {
      if (event.type === "snapshot") {
        const card = event.snapshot.entries[0];
        if (card?.type === "connect_card") latestCardStatuses.push(card.card.status);
      }
    },
  });

  let refreshCalls = 0;
  const disconnected: string[] = [];
  const pendingWrites: string[] = [];
  const refreshPromises: Promise<void>[] = [];

  const reload = createLastSafeSnapshotReload(
    async () => true,
    async () => ({ mcpServers: structuredClone(configuredServers), version: loadedVersion }),
    async () => {
      if (loadedVersion === configVersion) return false;
      configuredServers = structuredClone(diskServers);
      loadedVersion = configVersion;
      return true;
    },
    async (previous, next) => {
      await reconcileExternalMcpTransition(previous.mcpServers, next.mcpServers, {
        reconcilePending: async () => undefined,
        invalidateLease: () => undefined,
        suspendOAuth: () => () => undefined,
        disconnect: async (serverId) => {
          // Simulates no live client: disconnect resolves silently without emitting mcpLiveStatus.
          disconnected.push(serverId);
        },
        writePending: async (pending) => {
          pendingWrites.push(`${pending.kind}:${pending.serverId}`);
        },
        pruneFieldSecrets: async () => undefined,
        refreshConnectCards: () => {
          refreshCalls += 1;
          refreshPromises.push(projection.refreshConnectCards());
        },
      });
    },
  );

  const flushRefreshes = async () => {
    await Promise.all(refreshPromises.splice(0));
    await new Promise((resolve) => setTimeout(resolve, 20));
  };

  try {
    assert.equal(
      sub.snapshot.entries[0]?.type === "connect_card" ? sub.snapshot.entries[0].card.status : null,
      "pending",
    );

    // Seed baseline with empty server list.
    await reload();
    assert.equal(refreshCalls, 0);

    // 1. External edit adds a brand-new server (not in previous): refreshes connect cards.
    diskServers = [notionServer];
    configVersion += 1;
    await reload();
    await flushRefreshes();
    assert.equal(refreshCalls, 1);
    assert.deepEqual(pendingWrites, []);
    assert.equal(latestCardStatuses[latestCardStatuses.length - 1], "connected");

    // 2. External edit disables the server without credential cleanup or a live client.
    diskServers = [{ ...notionServer, enabled: false }];
    configVersion += 1;
    await reload();
    await flushRefreshes();
    assert.equal(refreshCalls, 2);
    assert.deepEqual(disconnected, ["preset-notion"]);
    assert.deepEqual(pendingWrites, []);
    assert.equal(latestCardStatuses[latestCardStatuses.length - 1], "pending");

    // 3. External edit re-enables with hidden exposure (still not offering tools), then restores auto exposure.
    diskServers = [{ ...notionServer, enabled: true, exposure: "hidden" }];
    configVersion += 1;
    await reload();
    await flushRefreshes();
    assert.equal(refreshCalls, 3);
    assert.equal(latestCardStatuses[latestCardStatuses.length - 1], "pending");

    diskServers = [{ ...notionServer, enabled: true, exposure: "auto" }];
    configVersion += 1;
    await reload();
    await flushRefreshes();
    assert.equal(refreshCalls, 4);
    assert.equal(latestCardStatuses[latestCardStatuses.length - 1], "connected");

    // 4. External config reload with unchanged MCP servers does not invoke refreshConnectCards.
    configVersion += 1;
    await reload();
    await flushRefreshes();
    assert.equal(refreshCalls, 4);
    assert.equal(externalMcpRuntimeConfigChanged([notionServer], [notionServer]), false);
    assert.equal(externalMcpRuntimeConfigChanged([], [notionServer]), true);
  } finally {
    sub.unsubscribe();
    resolveClosed();
    await projection.close();
  }
});
