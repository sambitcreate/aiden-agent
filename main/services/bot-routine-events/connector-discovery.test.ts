import assert from "node:assert/strict";
import test from "node:test";
import { getMcpPreset, serverFromPreset } from "../mcp-presets.js";
import type { McpServer } from "../types.js";
import {
  CONNECTOR_DISCOVERY_CONCURRENCY,
  discoverBotConnectorSources,
  discoverTaskConnectorSources,
} from "./connector-discovery.js";
import { BotConnectorWatchError } from "./connector-service.js";
import type { BotConnectorWatchBinding } from "./connector-types.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeImcpServer(id: string): McpServer {
  return {
    id,
    name: `Mail ${id}`,
    presetId: "imcp",
    transport: "stdio",
    command: "/Applications/iMCP.app/Contents/MacOS/imcp-server",
    enabled: true,
  };
}

function makeComposioServer(name: string): McpServer {
  return {
    ...serverFromPreset(getMcpPreset("composio")!),
    name,
    enabled: true,
  };
}

function mailBinding(serverId: string): BotConnectorWatchBinding {
  return {
    adapter: "imcp-mail-v1",
    serverId,
    connection: {
      sourceId: serverId,
      connectionFingerprint: `fp-${serverId}`,
      toolsetFingerprint: `ts-${serverId}`,
      exactFingerprint: `ex-${serverId}`,
      tools: [],
    },
    tools: [],
    account: `${serverId}@example.com`,
    mailbox: "INBOX",
    labels: {
      providerLabel: "Mail",
      accountLabel: `${serverId}@example.com`,
      resourceLabel: "INBOX",
    },
  };
}

function calendarBinding(serverId: string, label: string): BotConnectorWatchBinding {
  return {
    adapter: "composio-calendar-v1",
    serverId,
    connection: {
      sourceId: serverId,
      connectionFingerprint: `fp-${serverId}`,
      toolsetFingerprint: `ts-${serverId}`,
      exactFingerprint: `ex-${serverId}`,
      tools: [],
    },
    tools: [],
    accountId: `acct-${label}`,
    calendarId: `cal-${label}`,
    contract: {
      revision: "composio-calendar-v1",
      executorSchemaHash: "a".repeat(64),
      readSchemaHashes: {
        listCalendars: "b".repeat(64),
        listEvents: "c".repeat(64),
        getEvent: "d".repeat(64),
      },
    },
    labels: {
      providerLabel: "Google Calendar",
      accountLabel: `${label}@example.com`,
      resourceLabel: `Calendar ${label}`,
    },
  };
}

test("discoverTaskConnectorSources overlaps 6 mail and Composio servers up to concurrency 4, preserves deterministic order, and isolates errors", async () => {
  const servers: McpServer[] = [
    makeImcpServer("mail-1"),
    makeImcpServer("mail-2"),
    makeImcpServer("mail-3"),
    makeImcpServer("mail-4"),
    makeComposioServer("Composio 1"),
    makeComposioServer("Composio 2"),
  ];

  const keys = ["mail-1", "mail-2", "mail-3", "mail-4", "comp-1", "comp-2"];
  const gates = new Map(keys.map((key) => [key, deferred<void>()]));
  let composioIdx = 0;
  let inFlight = 0;
  let maxInFlight = 0;
  const started: string[] = [];

  const controller = new AbortController();
  const pending = discoverTaskConnectorSources("find:test", controller.signal, {
    platform: "darwin",
    listMcpServers: async () => servers,
    calendarAvailable: () => true,
    discoverMail: async (_owner, serverId) => {
      started.push(serverId);
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      try {
        await gates.get(serverId)!.promise;
        if (serverId === "mail-2") {
          throw new BotConnectorWatchError("unavailable", "Mail 2 custom unavailable");
        }
        return [mailBinding(serverId)];
      } finally {
        inFlight -= 1;
      }
    },
    discoverCalendar: async (_owner, serverId) => {
      const key = `comp-${++composioIdx}`;
      started.push(key);
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      try {
        await gates.get(key)!.promise;
        if (key === "comp-1") {
          throw new Error("unexpected composio failure");
        }
        return [calendarBinding(serverId, key)];
      } finally {
        inFlight -= 1;
      }
    },
  });

  // Wait for initial batch to start; strictly 4 should be in flight (fails if serial!).
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(inFlight, CONNECTOR_DISCOVERY_CONCURRENCY);
  assert.equal(maxInFlight, CONNECTOR_DISCOVERY_CONCURRENCY);
  assert.deepEqual(started, ["mail-1", "mail-2", "mail-3", "mail-4"]);

  // Resolve out of order so later servers finish before earlier ones.
  gates.get("mail-4")!.resolve();
  gates.get("mail-3")!.resolve();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, ["mail-1", "mail-2", "mail-3", "mail-4", "comp-1", "comp-2"]);
  assert.equal(maxInFlight, CONNECTOR_DISCOVERY_CONCURRENCY);

  gates.get("comp-2")!.resolve();
  gates.get("comp-1")!.resolve();
  gates.get("mail-2")!.resolve();
  gates.get("mail-1")!.resolve();

  const result = await pending;
  assert.deepEqual(
    result.bindings.map((b) => (b.adapter === "imcp-mail-v1" ? b.serverId : b.calendarId)),
    ["mail-1", "mail-3", "mail-4", "cal-comp-2"],
  );
  assert.deepEqual(result.unavailableReasons, [
    "Mail 2 custom unavailable",
    "Calendar sources are unavailable. Review Composio in Settings → Skills & Connectors → Connectors.",
  ]);
});

test("discoverBotConnectorSources overlaps 6 servers up to concurrency 4, preserves assertActive checks, deterministic order, and isolates errors", async () => {
  const servers: McpServer[] = [
    makeImcpServer("mail-1"),
    makeImcpServer("mail-2"),
    makeComposioServer("comp-1"),
    makeComposioServer("comp-2"),
    makeComposioServer("comp-3"),
    makeComposioServer("comp-4"),
  ];

  const keys = ["mail-1", "mail-2", "comp-1", "comp-2", "comp-3", "comp-4"];
  const gates = new Map(keys.map((key) => [key, deferred<void>()]));
  let inFlight = 0;
  let maxInFlight = 0;
  let assertActiveCalls = 0;

  const controller = new AbortController();
  const pending = discoverBotConnectorSources(
    "bot-1",
    controller.signal,
    async () => {
      assertActiveCalls += 1;
      controller.signal.throwIfAborted();
    },
    {
      platform: "darwin",
      listMcpServers: async () => servers,
      calendarAvailable: () => false,
      discoverMail: async (_botId, serverId) => {
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        try {
          await gates.get(serverId)!.promise;
          if (serverId === "mail-1") throw new Error("boom");
          return [mailBinding(serverId)];
        } finally {
          inFlight -= 1;
        }
      },
      discoverCalendar: async () => {
        throw new Error("should not call discoverCalendar when calendarAvailable is false");
      },
      inspectComposio: async (_botId, server) => {
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        try {
          await gates.get(server.name)!.promise;
          if (server.name === "comp-3") throw new Error("inspect failed");
          return `inspected:${server.name}`;
        } finally {
          inFlight -= 1;
        }
      },
    },
  );

  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(inFlight, CONNECTOR_DISCOVERY_CONCURRENCY);
  assert.equal(maxInFlight, CONNECTOR_DISCOVERY_CONCURRENCY);

  // Release in reverse order.
  for (const key of ["comp-2", "comp-1", "mail-2", "mail-1"]) {
    gates.get(key)!.resolve();
  }
  await new Promise((resolve) => setImmediate(resolve));
  gates.get("comp-4")!.resolve();
  gates.get("comp-3")!.resolve();

  const result = await pending;
  assert.ok(assertActiveCalls >= 8);
  assert.deepEqual(
    result.bindings.map((b) => b.serverId),
    ["mail-2"],
  );
  assert.deepEqual(result.unavailableReasons, [
    "Mail sources are unavailable. Finish existing access in Settings → Skills & Connectors → Connectors.",
    "inspected:comp-1",
    "inspected:comp-2",
    "Composio sources are unavailable. Review its existing setup in Settings → Skills & Connectors → Connectors.",
    "inspected:comp-4",
    "Calendar watches await verified Composio account routing, schemas and read-response acceptance.",
  ]);
});

test("discoverTaskConnectorSources rethrows immediately on abort without starting remaining servers", async () => {
  const servers = [
    makeImcpServer("m1"),
    makeImcpServer("m2"),
    makeImcpServer("m3"),
    makeImcpServer("m4"),
    makeImcpServer("m5"),
    makeImcpServer("m6"),
  ];

  const controller = new AbortController();
  const started: string[] = [];
  const gates = new Map(servers.map((s) => [s.id, deferred<void>()]));

  const pending = discoverTaskConnectorSources("find:abort", controller.signal, {
    platform: "darwin",
    listMcpServers: async () => servers,
    calendarAvailable: () => true,
    discoverMail: async (_owner, serverId, signal) => {
      started.push(serverId);
      await gates.get(serverId)!.promise;
      signal.throwIfAborted();
      return [mailBinding(serverId)];
    },
    discoverCalendar: async () => [],
  });

  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, ["m1", "m2", "m3", "m4"]);

  controller.abort(new Error("user cancelled"));
  for (const id of ["m1", "m2", "m3", "m4"]) {
    gates.get(id)!.resolve();
  }

  await assert.rejects(pending, /user cancelled/u);
  assert.deepEqual(started, ["m1", "m2", "m3", "m4"]);
});
