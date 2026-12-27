import { mcpServerOffersTools } from "../../../renderer/shared/mcp-exposure.js";
import { settingsPathLabel } from "../../../renderer/shared/settings-section.js";
import { mapWithConcurrency } from "../../shared/concurrency.js";
import { isComposioServiceServer } from "../composio-service-tool.js";
import type { McpServer } from "../types.js";
import { BotConnectorWatchError } from "./connector-service.js";
import type { BotConnectorWatchBinding } from "./connector-types.js";

export const CONNECTOR_DISCOVERY_CONCURRENCY = 4;

interface DiscoveryOutcome {
  bindings?: readonly BotConnectorWatchBinding[];
  unavailableReason?: string;
}

export interface TaskConnectorDiscoveryPorts {
  listMcpServers: () => Promise<McpServer[]>;
  discoverMail: (
    owner: string,
    serverId: string,
    signal: AbortSignal,
    assertActive: () => Promise<void>,
  ) => Promise<BotConnectorWatchBinding[]>;
  calendarAvailable: () => boolean;
  discoverCalendar: (
    owner: string,
    serverId: string,
    signal: AbortSignal,
    assertActive: () => Promise<void>,
  ) => Promise<BotConnectorWatchBinding[]>;
  platform?: NodeJS.Platform;
}

export interface BotConnectorDiscoveryPorts {
  listMcpServers: () => Promise<McpServer[]>;
  discoverMail: (
    botId: string,
    serverId: string,
    signal: AbortSignal,
    assertActive: () => Promise<void>,
  ) => Promise<BotConnectorWatchBinding[]>;
  calendarAvailable: () => boolean;
  discoverCalendar: (
    botId: string,
    serverId: string,
    signal: AbortSignal,
    assertActive: () => Promise<void>,
  ) => Promise<BotConnectorWatchBinding[]>;
  inspectComposio: (
    botId: string,
    server: McpServer,
    signal: AbortSignal,
    assertActive: () => Promise<void>,
  ) => Promise<string>;
  platform?: NodeJS.Platform;
}

function selectDiscoveryServers(configured: readonly McpServer[], platform: NodeJS.Platform) {
  const mailServers = configured.filter(
    (server) =>
      platform === "darwin" &&
      server.presetId === "imcp" &&
      server.enabled &&
      mcpServerOffersTools(server),
  );
  const composioServers = configured.filter(
    (server) => server.enabled && mcpServerOffersTools(server) && isComposioServiceServer(server),
  );
  return { mailServers, composioServers };
}

function collectOutcomes(outcomes: ReadonlyArray<DiscoveryOutcome | undefined>): {
  bindings: BotConnectorWatchBinding[];
  unavailableReasons: string[];
} {
  const bindings: BotConnectorWatchBinding[] = [];
  const unavailableReasons: string[] = [];
  for (const outcome of outcomes) {
    if (!outcome) continue;
    if (outcome.bindings) bindings.push(...outcome.bindings);
    if (outcome.unavailableReason !== undefined) {
      unavailableReasons.push(outcome.unavailableReason);
    }
  }
  return { bindings, unavailableReasons };
}

/**
 * Discover Mail and Composio connector sources for scheduled tasks with
 * bounded concurrency while preserving deterministic mail-then-Composio order.
 */
export async function discoverTaskConnectorSources(
  owner: string,
  signal: AbortSignal,
  ports: TaskConnectorDiscoveryPorts,
): Promise<{ bindings: BotConnectorWatchBinding[]; unavailableReasons: string[] }> {
  const platform = ports.platform ?? process.platform;
  const assertActive = async () => {
    signal.throwIfAborted();
  };
  await assertActive();
  const configured = await ports.listMcpServers();
  const { mailServers, composioServers } = selectDiscoveryServers(configured, platform);
  const calendarReady = ports.calendarAvailable();

  type DiscoveryWorkItem =
    | { kind: "mail"; server: McpServer }
    | { kind: "composio"; server: McpServer };

  const workItems: DiscoveryWorkItem[] = [
    ...mailServers.map((server): DiscoveryWorkItem => ({ kind: "mail", server })),
    ...(calendarReady
      ? composioServers.map((server): DiscoveryWorkItem => ({ kind: "composio", server }))
      : []),
  ];

  const outcomes = await mapWithConcurrency(
    workItems,
    CONNECTOR_DISCOVERY_CONCURRENCY,
    async (item): Promise<DiscoveryOutcome> => {
      await assertActive();
      if (item.kind === "mail") {
        try {
          return {
            bindings: await ports.discoverMail(owner, item.server.id, signal, assertActive),
          };
        } catch (error) {
          if (signal.aborted) throw error;
          return {
            unavailableReason:
              error instanceof BotConnectorWatchError
                ? error.message
                : `Mail sources are unavailable. Finish existing access in ${settingsPathLabel("mcp")}.`,
          };
        }
      }
      try {
        return {
          bindings: await ports.discoverCalendar(owner, item.server.id, signal, assertActive),
        };
      } catch (error) {
        if (signal.aborted) throw error;
        return {
          unavailableReason:
            error instanceof BotConnectorWatchError
              ? error.message
              : `Calendar sources are unavailable. Review Composio in ${settingsPathLabel("mcp")}.`,
        };
      }
    },
    { signal },
  );

  await assertActive();
  const { bindings, unavailableReasons } = collectOutcomes(outcomes);
  if (!calendarReady && composioServers.length) {
    unavailableReasons.push("Calendar sources aren't available on this computer yet.");
  }
  if (!mailServers.length && !composioServers.length) {
    unavailableReasons.push(
      platform === "darwin"
        ? `Connect iMCP or Composio in ${settingsPathLabel("mcp")} first.`
        : `Connect Composio in ${settingsPathLabel("mcp")} first.`,
    );
  }
  return { bindings, unavailableReasons };
}

/**
 * Discover Mail and Composio connector sources for Bots with bounded
 * concurrency while preserving `assertActive()` checks, abort rethrows, and
 * deterministic mail-then-Composio ordering.
 */
export async function discoverBotConnectorSources(
  botId: string,
  signal: AbortSignal,
  assertActive: () => Promise<void>,
  ports: BotConnectorDiscoveryPorts,
): Promise<{ bindings: BotConnectorWatchBinding[]; unavailableReasons: string[] }> {
  const platform = ports.platform ?? process.platform;
  await assertActive();
  const configuredServers = await ports.listMcpServers();
  const { mailServers, composioServers } = selectDiscoveryServers(configuredServers, platform);
  const calendarReady = ports.calendarAvailable();

  type DiscoveryWorkItem =
    | { kind: "mail"; server: McpServer }
    | { kind: "composio"; server: McpServer };

  const workItems: DiscoveryWorkItem[] = [
    ...mailServers.map((server): DiscoveryWorkItem => ({ kind: "mail", server })),
    ...composioServers.map((server): DiscoveryWorkItem => ({ kind: "composio", server })),
  ];

  const outcomes = await mapWithConcurrency(
    workItems,
    CONNECTOR_DISCOVERY_CONCURRENCY,
    async (item): Promise<DiscoveryOutcome> => {
      await assertActive();
      if (item.kind === "mail") {
        let outcome: DiscoveryOutcome;
        try {
          outcome = {
            bindings: await ports.discoverMail(botId, item.server.id, signal, assertActive),
          };
        } catch (error) {
          if (signal.aborted) throw error;
          outcome = {
            unavailableReason:
              error instanceof BotConnectorWatchError
                ? error.message
                : `Mail sources are unavailable. Finish existing access in ${settingsPathLabel("mcp")}.`,
          };
        }
        await assertActive();
        return outcome;
      }
      try {
        if (calendarReady) {
          return {
            bindings: await ports.discoverCalendar(botId, item.server.id, signal, assertActive),
          };
        }
        return {
          unavailableReason: await ports.inspectComposio(botId, item.server, signal, assertActive),
        };
      } catch (error) {
        if (signal.aborted) throw error;
        return {
          unavailableReason:
            error instanceof BotConnectorWatchError
              ? error.message
              : `Composio sources are unavailable. Review its existing setup in ${settingsPathLabel("mcp")}.`,
        };
      }
    },
    { signal },
  );

  await assertActive();
  const { bindings, unavailableReasons } = collectOutcomes(outcomes);
  if (!mailServers.length && !composioServers.length) {
    unavailableReasons.push(`Connect and allow an app in ${settingsPathLabel("mcp")} first.`);
  }
  if (!calendarReady) {
    unavailableReasons.push(
      "Calendar watches await verified Composio account routing, schemas and read-response acceptance.",
    );
  }
  return { bindings, unavailableReasons };
}
