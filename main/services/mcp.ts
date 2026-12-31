import {
  withForegroundComposioSettingsClientCore,
  type ForegroundComposioSettingsClientPort,
} from "./foreground-composio-settings-client.js";
import {
  assertBotConnectorModelEffectCurrent,
  botConnectorInventoryCacheOnly,
  botConnectorInventoryServer,
} from "./bot-connector-inventory-scope.js";
import {
  composioServiceStatusTools,
  composioServiceToolDescriptor,
  createComposioServiceAgentTool,
  isComposioServiceServer,
  projectComposioServiceInventory,
} from "./composio-service-tool.js";
import {
  bindMcpConnectorInventoryScope,
  existingOrConnectMcpClient,
  McpConnectorSourceAttestations,
  admitMcpConnectorDiscovery,
} from "./mcp-connector-client-boundary.js";
import { mcpProviderAuthenticatedFetch } from "./mcp-provider-auth.js";
import {
  admitMcpProviderAuthServers,
  withMcpProviderOperation,
  type McpProviderExecutionScope,
} from "./mcp-provider-auth-core.js";
import { inspectInitializedMcpStatus } from "./mcp-status.js";
import { mcpLiveStatus, recordMcpConnectionLifecycle } from "./mcp-status-events.js";
import {
  boundedMcpToolPageReader,
  guardedMcpToolCall,
  callMcpTool,
  callMcpToolOnLiveClient,
  createMcpToolCallGuard,
  createMcpToolInventoryCache,
  listMcpToolInventory,
  listMcpToolPage,
  readGuardedMcpInventory,
  MCP_TOOL_INVENTORY_TTL_MS,
} from "./mcp-tool-inventory.js";
import type { McpToolInventoryLimits } from "./mcp-tool-inventory.js";
import { COMPOSIO_WATCH_INVENTORY_LIMITS } from "./mcp-tool-inventory.js";
import { createHash } from "node:crypto";
import type { McpStatus } from "../../renderer/shared/mcp-status.js";
import { snapshotMcpServerInstructions } from "./mcp-server-instructions.js";
// MCP connection manager. Connects to user-configured MCP servers (stdio /
// Streamable HTTP) via Pi's MCP client, caches clients, and exposes their tools
// as pi agent tools for the generation loop.

import {
  createMcpResourceTool,
  listMcpResourcesPage,
  listMcpResourceTemplatesPage,
  readMcpResource,
} from "./mcp-resources.js";
import type { McpClient, McpTransport } from "@earendil-works/pi-mcp";
import { AIDEN_MCP_CLIENT_NAME, connectMcpClient, createMcpClient } from "./mcp-client.js";
import { attachMcpTransportStderr, createMcpStdioTransport } from "./mcp-stdio-transport.js";
import { imcpLauncherPath } from "./imcp-launcher-path.js";
import { desktopStdioLaunch, isMcpMacAppOpen } from "./mcp-mac-apps.js";
import { Type } from "typebox";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { projectDiagnosticError } from "./diagnostics-contract.js";
import { logger } from "../platform.js";
import { mcpDiagnostics } from "./mcp-failure-diagnostics.js";
import { oauthProviderFor } from "./mcp-oauth.js";
import { assertMcpPresetServer, presetSecretId } from "./mcp-presets.js";
import { secrets } from "./secrets.js";
import type { McpServer } from "./types.js";
import {
  mcpServerExposure,
  mcpServerOffersTools,
  mcpToolsOfferedToModel,
} from "../../renderer/shared/mcp-exposure.js";
import { resolveMcpConnectionCredentials } from "./mcp-connection-credentials.js";
import { hasPlaintextMcpFields } from "./mcp-field-secrets-core.js";
import { mcpStdioApprovals, resolveStoredMcpFieldSecrets } from "./mcp-field-secrets.js";
import { markMcpToolExposure, planMcpServerExposure } from "./mcp-exposure.js";
import { executeMcpAgentTool, mcpAgentToolPresentation } from "./mcp-tool-result.js";
import { markToolOutputSource } from "./tool-output-context.js";
import { configStore } from "./config-store.js";
import {
  mcpRuntimeConnectionSnapshot,
  sameMcpRuntimeConnection,
} from "./mcp-credential-cleanup-core.js";
import {
  reconcilePendingMcpCredentialCleanup,
  withConfiguredMcp,
} from "./mcp-credential-cleanup.js";
import {
  GenerationBoundConnectionAttempts,
  GenerationBoundConnectionCache,
} from "./generation-bound-connection-cache.js";
import {
  markMcpAgentTool,
  mcpAgentToolNames,
  mcpServerToolPrefix,
  type McpToolNamingServer,
} from "./mcp-tool-identity.js";
import {
  withIsolatedSubagentMcpClientCore,
  isolatedSubagentMcpClient,
} from "./subagents/subagent-mcp-client-core.js";
import { createBoundedSubagentMcpFetch } from "./subagents/subagent-mcp-bounded-fetch.js";
import { resolveProductionSubagentMcpCredentialBoundary } from "./subagents/subagent-mcp-credential-production.js";
import {
  createSubagentMcpOAuthTokenObserver,
  type SubagentMcpCredentialRedactor,
} from "./subagents/subagent-mcp-credential-core.js";
import {
  clearMcpServerRegisteredSecrets,
  openMcpServerSecretScope,
  registerLiveMcpServerSecrets,
  replaceMcpServerOAuthSecrets,
  type McpServerSecretScope,
} from "./mcp-secret-groups.js";
import type {
  SubagentMcpClientPort,
  SubagentMcpReadHost,
  SubagentMcpRemoteTool,
} from "./subagents/subagent-mcp-read.js";
import { mcpConfigurationLeases } from "./mcp-config-lease.js";
import {
  mcpToolCatalogCache,
  resolveMcpOAuthCatalogMarker,
  resolveMcpToolCatalogFingerprint,
} from "./mcp-tool-catalog-cache.js";
import {
  isMcpServerCatalogCacheable,
  MCP_TOOL_CATALOG_REFRESH_MS,
  McpRetainedCatalogs,
  mcpToolCatalogFingerprint,
  sameMcpToolCatalogContent,
  sanitizeMcpToolCatalogEntry,
  type McpToolCatalogEntry,
} from "./mcp-tool-catalog-cache-core.js";
import { createMcpRemoteTransport } from "./mcp-remote-transport.js";
import { MCP_APP_CAPTURE_DETAIL, recordMcpAppCall } from "./mcp-apps-ledger.js";
import { createMcpAppServerPort, type McpAppServerPortLike } from "./mcp-apps-server-port.js";
import {
  mcpAppToolUi,
  mcpAppToolVisibleToModel,
  type McpAppToolInfo,
} from "../../renderer/shared/mcp-apps.js";
import { MAX_MCP_RESPONSE_BYTES } from "./mcp-fetch-policy.js";
import { normalizeMcpToolInputSchema } from "./mcp-tool-schema.js";
import { mcpRemoteToolDescriptor, tagMcpAgentTool } from "./mcp-agent-tool-descriptor.js";
import {
  admitMcpServerDiscovery,
  asMcpDeadlineError,
  connectMcpWithinDeadline,
  MCP_DEFERRED_ADMISSION_WINDOW_MS,
  MCP_DISCOVERY_DEADLINES,
  MCP_TOOL_CALL_TIMEOUT_MS,
  McpBuiltToolsMemo,
  McpConnectionActivity,
  McpPrewarmer,
  McpRecentFailures,
  mcpRequestDeadline,
  mcpServerDiscoveryBudgetMs,
  mergeMcpServerDiscovery,
  raceDeadline,
  settleMcpServerDiscovery,
  type McpLateDiscovery,
} from "./mcp-tool-discovery-core.js";

/** Cached connections with no activity for this long are closed. */
const MCP_IDLE_CONNECTION_MS = 10 * 60_000;
const MCP_IDLE_SWEEP_MS = 60_000;

export { withBotConnectorInventoryScope } from "./bot-connector-inventory-scope.js";

/**
 * Resolve a server record into connection-ready form. For built-in presets
 * authenticated by API key, the key lives in the encrypted secrets store
 * (never in config.json) and is injected as the preset's auth header here.
 */
async function resolveAuth(
  server: McpServer,
  isCurrent: () => boolean = () => true,
): Promise<McpServer> {
  return resolveMcpConnectionCredentials(server, {
    isLaunchApproved: (configured) => mcpStdioApprovals.isApproved(configured),
    isMacAppOpen: (preset) => isMcpMacAppOpen(preset),
    resolveFieldSecrets: async (configured) => {
      await reconcilePendingMcpCredentialCleanup();
      return resolveStoredMcpFieldSecrets(configured);
    },
    presetKey: async (configured, binding) => {
      await reconcilePendingMcpCredentialCleanup();
      return secrets.getOrBindLegacyProviderKey(presetSecretId(configured.id), binding);
    },
    isCurrent,
    missingKey: (name) => `${name} needs an API key — add one in ${settingsPathLabel("mcp")}.`,
  });
}

function makeTransport(
  server: McpServer,
  isCurrent: () => boolean = () => true,
  options: {
    forceNoRedirect?: boolean;
    signal?: AbortSignal;
    onTerminalFailure?: () => void;
    registerCredentialRedactor?: (redactor: SubagentMcpCredentialRedactor) => void;
    secretScope?: McpServerSecretScope;
    registerLiveSecrets?: boolean;
  } = {},
): McpTransport {
  if (options.secretScope) options.secretScope.replace(server);
  else if (options.registerLiveSecrets) registerLiveMcpServerSecrets(server);
  if (server.transport === "stdio") {
    // Only the safe default environment plus the server's declared env:
    // Aiden's own environment (tokens, proxy secrets) never reaches the child.
    return createMcpStdioTransport({
      ...desktopStdioLaunch(server, imcpLauncherPath),
      maxBufferSize: MAX_MCP_RESPONSE_BYTES,
      stderr: "pipe",
      onStderrRecord: (record) => {
        logger.debug(`mcp:${server.id}:stderr`, record);
      },
    });
  }
  if (!server.url) throw new Error("This MCP server needs a URL.");
  assertMcpPresetServer(server);
  if (server.authProvider && options.forceNoRedirect)
    throw new Error("Provider-authenticated MCP is unavailable to child agents.");

  // OAuth-authenticated servers attach a (non-interactive) provider that supplies
  // stored tokens; if none/expired, the connection fails rather than opening a browser.
  const observeOAuthTokens = options.registerCredentialRedactor
    ? createSubagentMcpOAuthTokenObserver(options.registerCredentialRedactor)
    : undefined;
  const authProvider = server.oauth
    ? oauthProviderFor(server, isCurrent, (tokens) => {
        const record = tokens as unknown as Readonly<Record<string, unknown>>;
        observeOAuthTokens?.(record);
        replaceMcpServerOAuthSecrets(server.id, record);
      })
    : undefined;
  return createMcpRemoteTransport({
    signal: options.signal,
    serviceUrl: server.url,
    serviceHeaders: server.headers,
    isCurrent,
    authProvider,
    wrapFetch: server.authProvider
      ? (send) => mcpProviderAuthenticatedFetch(server, isCurrent, send)
      : options.forceNoRedirect
        ? (send) => createBoundedSubagentMcpFetch(send)
        : undefined,
    onTerminalFailure: options.onTerminalFailure,
  });
}

async function connectMcpWithStderrTail(
  client: McpClient,
  transport: McpTransport,
  options?: Parameters<typeof connectMcpClient>[2],
): Promise<void> {
  try {
    await connectMcpClient(client, transport, options);
  } catch (error) {
    throw attachMcpTransportStderr(error, transport);
  }
}

interface McpToolInfo {
  name: string;
  title?: string;
  description?: string;
  inputSchema?: unknown;
  outputSchema?: unknown;
  annotations?: unknown;
  execution?: unknown;
  _meta?: unknown;
}

/** The tool as an app's host context describes it: bounded display fields and its input schema. */
function mcpAppToolInfo(tool: McpToolInfo): McpAppToolInfo {
  const text = (value: unknown, limit: number) =>
    typeof value === "string" && value.trim() ? value.slice(0, limit) : undefined;
  const title = text(tool.title, 1024);
  const description = text(tool.description, 4096);
  const schema = tool.inputSchema;
  const inputSchema =
    schema &&
    typeof schema === "object" &&
    !Array.isArray(schema) &&
    JSON.stringify(schema).length <= 64 * 1024
      ? (schema as Record<string, unknown>)
      : undefined;
  return {
    name: tool.name,
    ...(title ? { title } : {}),
    ...(description ? { description } : {}),
    ...(inputSchema ? { inputSchema } : {}),
  };
}

function subagentMcpAbortReason(signal: AbortSignal): Error {
  return signal.reason instanceof Error ? signal.reason : new Error("MCP read cancelled.");
}

/**
 * Main-process credential/transport proxy for the read-only subagent lane.
 * A fresh client is closed after each bounded operation so no authenticated
 * client or credential-bearing transport crosses into child-owned state.
 */
export async function withIsolatedSubagentMcpClient<T>(
  server: McpServer,
  signal: AbortSignal,
  operation: (client: SubagentMcpClientPort) => Promise<T>,
): Promise<T> {
  const configurationLease = mcpConfigurationLeases.acquire(server.id);
  configurationLease.assertCurrent();
  const operationSignal = AbortSignal.any([signal, configurationLease.signal]);
  const secrets = openMcpServerSecretScope(server.id);
  try {
    return await withIsolatedSubagentMcpClientCore({
      server,
      signal: operationSignal,
      configurationLease,
      operation,
      dependencies: {
        createClient: () =>
          isolatedSubagentMcpClient(createMcpClient(AIDEN_MCP_CLIENT_NAME), reportSkippedMcpTool),
        resolveAuth,
        resolveCredentialBoundary: resolveProductionSubagentMcpCredentialBoundary,
        makeTransport: (resolved, isCurrent, options) =>
          makeTransport(resolved, isCurrent, { ...options, secretScope: secrets }),
        withConfigured: (expected, configuredOperation, isCurrent) =>
          withConfiguredMcp(
            expected.id,
            mcpRuntimeConnectionSnapshot(expected),
            configuredOperation,
            isCurrent,
          ),
        reportOutputSchemaDiagnostic: reportMcpOutputSchemaDiagnostic,
      },
    });
  } finally {
    secrets.release();
  }
}

/** Main-owned resolver plus isolated credential proxy for subagent MCP reads. */
export const productionSubagentMcpReadHost: SubagentMcpReadHost = Object.freeze({
  resolveServer: async (serverId: string, signal: AbortSignal) => {
    if (signal.aborted) throw subagentMcpAbortReason(signal);
    const server = (await configStore.listMcpServers()).find(({ id }) => id === serverId);
    if (signal.aborted) throw subagentMcpAbortReason(signal);
    // A server switched off for the model is as unavailable to children as a removed one.
    return server === undefined || !mcpServerOffersTools(server)
      ? undefined
      : structuredClone(server);
  },
  withClient: withIsolatedSubagentMcpClient,
});

/** A listed tool left out because its input schema root is unusable. */
function reportSkippedMcpTool(toolName: string, reason: string): void {
  logger.warn("mcp", `Skipped MCP tool "${toolName.slice(0, 128)}": ${reason}.`);
}

/** An agent-facing tool result that broke its output schema and was used as received. */
function reportMcpOutputSchemaDiagnostic(diagnostic: string): void {
  logger.warn("mcp", diagnostic);
}

function botMcpRequestOptions(signal: AbortSignal) {
  return { signal, timeoutMs: 10_000 };
}

/**
 * Fresh metadata inspection through the same transports and authentication as
 * ordinary Aiden MCP. Unlike subagent discovery this intentionally supports
 * stdio and does not apply subagent authority limits or cache entries.
 */
export async function inspectConfiguredMcpToolsForBotCatalog(
  server: McpServer,
  signal: AbortSignal,
): Promise<readonly SubagentMcpRemoteTool[]> {
  if (server.authProvider) throw new Error("Provider-authenticated MCP is unavailable to Bots.");
  const watchedServer = botConnectorInventoryServer();
  if (watchedServer) {
    if (watchedServer !== server.id)
      throw new Error("Unattended watch admission cannot discover another connector.");
    return withBotConnectorMcpClient(server, signal, (client) => client.list());
  }
  const lease = mcpConfigurationLeases.acquire(server.id);
  const operationSignal = AbortSignal.any([signal, lease.signal]);
  const isCurrent = () => {
    lease.assertCurrent();
    if (operationSignal.aborted) throw subagentMcpAbortReason(operationSignal);
    return true;
  };
  return withConfiguredMcp(
    server.id,
    mcpRuntimeConnectionSnapshot(server),
    async () => {
      const reused = await mcpManager.inspectToolsForBotCatalog(server, operationSignal, isCurrent);
      if (reused !== undefined) return reused;
      // Declares MCP Apps like the live connection, so the catalog lists the same tools.
      const client = createMcpClient(AIDEN_MCP_CLIENT_NAME, undefined, { apps: true });
      const secrets = openMcpServerSecretScope(server.id);
      try {
        // Bound the whole attempt (credential resolution and transport start
        // included), not only initialize.
        await connectMcpWithinDeadline(
          (async () =>
            connectMcpWithStderrTail(
              client,
              makeTransport(await resolveAuth(server, isCurrent), isCurrent, {
                secretScope: secrets,
              }),
              botMcpRequestOptions(operationSignal),
            ))(),
          () => client.close(),
          { signal: operationSignal },
        );
        isCurrent();
        const tools = await listMcpToolInventory({
          signal: operationSignal,
          assertCurrent: isCurrent,
          listPage: (cursor, pageSignal) =>
            listMcpToolPage(client, cursor, botMcpRequestOptions(pageSignal), reportSkippedMcpTool),
        });
        isCurrent();
        // The same projection the live agent tools carry, so the Bot's live
        // admission compares like with like.
        return tools.map((tool) => mcpRemoteToolDescriptor(tool));
      } finally {
        await client.close().catch(() => undefined);
        secrets.release();
      }
    },
    isCurrent,
  );
}

interface McpInventory {
  tools: McpToolInfo[];
  guard: ReturnType<typeof createMcpToolCallGuard>;
}

type McpToolCallOptions = Parameters<typeof callMcpTool>[2];

interface McpAgentContext {
  tools: readonly AgentTool[];
  /** True when built from a retained or persisted catalog without a live connection. */
  fromCache?: boolean;
}

interface BuiltMcpTools {
  readonly tools: readonly AgentTool[];
  readonly discovery: object;
}

function leaseIsCurrent(lease: ReturnType<typeof mcpConfigurationLeases.acquire>): boolean {
  try {
    lease.assertCurrent();
    return true;
  } catch {
    return false;
  }
}

class McpManager {
  // Bound the whole attempt (transport start included), not just initialize.
  private readonly clients = new GenerationBoundConnectionCache<McpClient>({
    connectTimeoutMs: MCP_DISCOVERY_DEADLINES.connectMs,
    onLifecycle: recordMcpConnectionLifecycle,
  });
  private readonly statusClients = new GenerationBoundConnectionAttempts<McpClient>({
    connectTimeoutMs: MCP_DISCOVERY_DEADLINES.connectMs,
  });
  private closed = false;
  // Servers that cannot announce tool changes are re-listed after the TTL.
  private readonly toolInventories = createMcpToolInventoryCache<McpInventory>({
    ttlMs: MCP_TOOL_INVENTORY_TTL_MS,
  });
  private readonly built = new McpBuiltToolsMemo<BuiltMcpTools>();
  private readonly retainedCatalogs = new McpRetainedCatalogs();
  private readonly recordedCatalogs = new Map<
    string,
    {
      fingerprint: string;
      rawTools: readonly McpToolInfo[];
      resources: boolean;
      instructions: string | undefined;
      updatedAt: number;
      uncacheable?: true;
    }
  >();
  private readonly failures = new McpRecentFailures();
  private readonly prewarmer = new McpPrewarmer(() => this.closed);
  private readonly activity = new McpConnectionActivity();
  private readonly clientSnapshots = new WeakMap<
    McpClient,
    ReturnType<typeof mcpRuntimeConnectionSnapshot>
  >();
  private readonly disconnecting = new Set<Promise<void>>();
  private readonly connectedListeners = new Set<(id: string) => void>();
  private idleSweep: ReturnType<typeof setInterval> | undefined;

  constructor() {
    mcpConfigurationLeases.onInvalidate((id) => {
      this.retainedCatalogs.evict(id);
      this.recordedCatalogs.delete(id);
      this.built.delete(id);
    });
  }

  private evictCatalog(id: string): Promise<void> {
    this.retainedCatalogs.evict(id);
    this.recordedCatalogs.delete(id);
    this.built.delete(id);
    return mcpToolCatalogCache.evict(id);
  }

  private recordLiveCatalog(
    server: McpServer,
    tools: readonly McpToolInfo[],
    resources: boolean,
    instructions: string | undefined,
  ): void {
    if (!isMcpServerCatalogCacheable(server) || botConnectorInventoryServer()) return;
    const generation = this.connectionGeneration(server.id);
    const lease = mcpConfigurationLeases.acquire(server.id);
    const publish = (fingerprint: string | undefined) => {
      if (!fingerprint) return;
      if (!leaseIsCurrent(lease) || this.connectionGeneration(server.id) !== generation) return;
      const now = Date.now();
      const last = this.recordedCatalogs.get(server.id);
      if (
        last &&
        last.fingerprint === fingerprint &&
        Object.is(last.rawTools, tools) &&
        last.resources === resources &&
        last.instructions === instructions &&
        (last.uncacheable || now - last.updatedAt < MCP_TOOL_CATALOG_REFRESH_MS)
      ) {
        return;
      }
      const entry = sanitizeMcpToolCatalogEntry({
        fingerprint,
        updatedAt: now,
        tools,
        resources,
        ...(instructions !== undefined ? { instructions } : {}),
      });
      if (!entry) {
        void this.evictCatalog(server.id);
        this.recordedCatalogs.set(server.id, {
          fingerprint,
          rawTools: tools,
          resources,
          instructions,
          updatedAt: now,
          uncacheable: true,
        });
        logger.warn(
          "mcp",
          `Skipped persisting MCP tool catalog for "${server.id}": inventory exceeded cache bounds.`,
        );
        return;
      }
      const existing = this.retainedCatalogs.peek(server.id);
      if (
        existing &&
        sameMcpToolCatalogContent(existing, entry) &&
        now - existing.updatedAt < MCP_TOOL_CATALOG_REFRESH_MS
      ) {
        this.recordedCatalogs.set(server.id, {
          fingerprint,
          rawTools: tools,
          resources,
          instructions,
          updatedAt: existing.updatedAt,
        });
        return;
      }
      this.retainedCatalogs.setSanitized(server.id, entry);
      this.recordedCatalogs.set(server.id, {
        fingerprint,
        rawTools: tools,
        resources,
        instructions,
        updatedAt: entry.updatedAt,
      });
      void mcpToolCatalogCache.set(server.id, entry).then((written) => {
        if (!written && this.recordedCatalogs.get(server.id)?.updatedAt === entry.updatedAt) {
          this.recordedCatalogs.delete(server.id);
        }
      });
    };
    if (!server.oauth) {
      publish(mcpToolCatalogFingerprint(server));
      return;
    }
    void resolveMcpToolCatalogFingerprint(server)
      .then(publish)
      .catch((error: unknown) => {
        logger.warn("mcp", `Could not persist MCP tool catalog for "${server.id}".`, {
          error: error instanceof Error ? error.message : String(error),
        });
      });
  }

  async resolveCachedCatalog(server: McpServer): Promise<McpToolCatalogEntry | undefined> {
    if (!isMcpServerCatalogCacheable(server) || botConnectorInventoryServer()) return undefined;
    if (server.transport === "stdio") {
      if (hasPlaintextMcpFields(server) || !(await mcpStdioApprovals.isApproved(server))) {
        this.retainedCatalogs.evict(server.id);
        this.recordedCatalogs.delete(server.id);
        this.built.delete(server.id);
        return undefined;
      }
    }
    const oauthMarker = server.oauth ? await resolveMcpOAuthCatalogMarker(server) : undefined;
    if (server.oauth && !oauthMarker) return undefined;
    const retained = this.retainedCatalogs.get(server, oauthMarker);
    if (retained) return retained;
    const persisted = await mcpToolCatalogCache.get(server, oauthMarker);
    if (persisted) {
      this.retainedCatalogs.setSanitized(server.id, persisted);
      return persisted;
    }
    return undefined;
  }

  async hydrateCatalogFromCache(servers: readonly McpServer[]): Promise<void> {
    if (this.closed) return;
    await mcpToolCatalogCache.loadAndPrune();
    for (const server of servers) {
      if (this.closed) return;
      if (!server.enabled || !isMcpServerCatalogCacheable(server) || !mcpServerOffersTools(server))
        continue;
      const entry = await this.resolveCachedCatalog(server);
      if (!entry) continue;
      const composio = isComposioServiceServer(server);
      const publicInventory =
        composio && entry.tools.length ? [composioServiceToolDescriptor()] : entry.tools;
      mcpLiveStatus.hydrate(server.id, {
        toolCount: publicInventory.length,
        resources: !composio && entry.resources,
        tools: publicInventory,
      });
    }
  }

  /** Notify listeners whenever an MCP client finishes connecting (used by push-event triggers). */
  onConnected(listener: (id: string) => void): () => void {
    this.connectedListeners.add(listener);
    return () => {
      this.connectedListeners.delete(listener);
    };
  }

  get isShutDown(): boolean {
    return this.closed;
  }

  private async ensureConnected(server: McpServer, generation: number): Promise<McpClient> {
    return existingOrConnectMcpClient({
      peek: () => {
        this.assertGeneration(server.id, generation);
        return this.clients.peekConnected(server.id);
      },
      connect: async () => {
        const client = await this.clients.getOrConnect(
          server.id,
          () => createMcpClient(AIDEN_MCP_CLIENT_NAME, undefined, { apps: true }),
          async (client, connectionIsCurrent, onClosed) => {
            // A closed client's inventory is never reused, even by a waiter that
            // still holds the client.
            const closed = () => {
              this.toolInventories.forget(client);
              onClosed();
            };
            // Register before connect: closure during initialization must also
            // prevent a dead client from being published to the cache.
            client.onClose(closed);
            this.toolInventories.watch(client);
            await connectMcpWithStderrTail(
              client,
              makeTransport(await resolveAuth(server, connectionIsCurrent), connectionIsCurrent, {
                onTerminalFailure: closed,
                registerLiveSecrets: true,
              }),
              mcpRequestDeadline(MCP_DISCOVERY_DEADLINES.connectMs),
            );
            this.clientSnapshots.set(client, mcpRuntimeConnectionSnapshot(server));
          },
          async (client) => {
            this.toolInventories.forget(client);
            await client.close();
          },
          generation,
        );
        this.activity.touch(server.id);
        this.scheduleIdleSweep();
        for (const listener of this.connectedListeners) {
          try {
            listener(server.id);
          } catch {
            // Listeners must not disrupt MCP connection setup.
          }
        }
        return client;
      },
    });
  }

  /**
   * Run one request against this generation's client. Idle expiry may have
   * closed it without superseding the generation, so reconnect transparently;
   * a configuration change still fails the call as superseded.
   */
  private async withLiveClient<R>(
    server: McpServer,
    generation: number,
    client: McpClient | undefined,
    request: (client: McpClient) => Promise<R>,
  ): Promise<R> {
    const end = this.activity.begin(server.id);
    try {
      const live =
        client && this.clients.isConnected(server.id, client)
          ? client
          : await this.ensureConnected(server, generation);
      return await request(live);
    } finally {
      end();
    }
  }

  private assertGeneration(id: string, generation: number): void {
    if (this.connectionGeneration(id) !== generation)
      throw new Error("The MCP connection was superseded.");
  }

  private async readInventory(
    client: McpClient,
    assertCurrent: () => void,
    signal?: AbortSignal,
    limits?: McpToolInventoryLimits,
  ): Promise<McpInventory> {
    return readGuardedMcpInventory(
      client,
      async () =>
        client.serverCapabilities?.tools
          ? ((await listMcpToolInventory({
              signal,
              assertCurrent,
              limits,
              listPage: limits
                ? (cursor, pageSignal) =>
                    listMcpToolPage(
                      client,
                      cursor,
                      { signal: pageSignal, timeoutMs: MCP_DISCOVERY_DEADLINES.listMs },
                      reportSkippedMcpTool,
                      limits.maxPageBytes,
                    )
                : boundedMcpToolPageReader(
                    client,
                    MCP_DISCOVERY_DEADLINES.listMs,
                    reportSkippedMcpTool,
                  ),
            })) as McpToolInfo[])
          : [],
      assertCurrent,
    );
  }

  /**
   * A shared cached read is fenced by its connection generation only, so a
   * caller's own revoked lease cannot fail other callers; each caller stops
   * waiting on its own signal and re-checks its lease afterwards.
   */
  private cachedInventory(
    server: McpServer,
    generation: number,
    client: McpClient,
    signal?: AbortSignal,
    fresh = false,
    limits?: McpToolInventoryLimits,
  ): Promise<McpInventory> {
    if (botConnectorInventoryCacheOnly()) {
      signal?.throwIfAborted();
      this.assertGeneration(server.id, generation);
      const inventory = this.toolInventories.peek(client);
      if (!inventory)
        return Promise.reject(
          new Error("Refresh this connector’s metadata in the foreground first."),
        );
      inventory.guard.assertCurrent();
      return Promise.resolve(inventory);
    }
    return this.toolInventories.load(
      client,
      (assertInventoryCurrent) =>
        this.readInventory(
          client,
          () => {
            assertInventoryCurrent();
            this.assertGeneration(server.id, generation);
          },
          fresh ? signal : undefined,
          limits,
        ),
      signal,
      fresh,
    );
  }

  private scheduleIdleSweep(): void {
    if (this.idleSweep) return;
    this.idleSweep = setInterval(() => void this.closeIdleConnections(), MCP_IDLE_SWEEP_MS);
    this.idleSweep.unref?.();
  }

  private stopIdleSweep(): void {
    if (this.idleSweep) clearInterval(this.idleSweep);
    this.idleSweep = undefined;
  }

  hasExistingConnector(id: string): boolean {
    return this.clients.peekConnected(id) !== undefined;
  }

  /**
   * Reuse an already connected, generation-fenced live client for Bot catalog
   * tool inspection when its runtime configuration matches, avoiding a fresh
   * process spawn and immediate teardown.
   */
  async inspectToolsForBotCatalog(
    server: McpServer,
    signal: AbortSignal,
    isCurrent: () => boolean,
  ): Promise<readonly SubagentMcpRemoteTool[] | undefined> {
    if (this.closed) return undefined;
    const generation = this.connectionGeneration(server.id);
    const existing = this.clients.peekConnected(server.id);
    if (!existing) return undefined;
    const connectedSnapshot = this.clientSnapshots.get(existing);
    if (
      !connectedSnapshot ||
      !sameMcpRuntimeConnection(connectedSnapshot, mcpRuntimeConnectionSnapshot(server))
    ) {
      return undefined;
    }
    isCurrent();
    this.assertGeneration(server.id, generation);
    if (!this.clients.isConnected(server.id, existing)) return undefined;
    const end = this.activity.begin(server.id);
    try {
      const tools = await listMcpToolInventory({
        signal,
        assertCurrent: () => {
          isCurrent();
          this.assertGeneration(server.id, generation);
          if (!this.clients.isConnected(server.id, existing)) {
            throw new Error("The MCP connection was superseded.");
          }
        },
        listPage: (cursor, pageSignal) =>
          listMcpToolPage(existing, cursor, botMcpRequestOptions(pageSignal), reportSkippedMcpTool),
      });
      isCurrent();
      this.assertGeneration(server.id, generation);
      return tools.map((tool) => mcpRemoteToolDescriptor(tool));
    } finally {
      end();
    }
  }

  /** Return an already-connected MCP client for read-only inspection or push subscription; never reconnects. */
  peekConnectedClient(id: string): McpClient | undefined {
    return this.clients.peekConnected(id);
  }

  /** An accepted watch may keep an existing approved session; it never reconnects it. */
  retainExistingConnector(id: string): (() => void) | undefined {
    if (!this.clients.peekConnected(id)) return undefined;
    return this.activity.begin(id);
  }

  private readonly connectorFingerprints = new McpConnectorSourceAttestations();

  async withExistingConnectorClient<T>(
    server: McpServer,
    signal: AbortSignal,
    operation: (port: BotConnectorMcpClientPort) => Promise<T>,
  ): Promise<T> {
    const client = this.clients.peekConnected(server.id);
    if (!client)
      throw new Error(
        "Connect iMCP in the foreground first. Watches never create a new approval session.",
      );
    const generation = this.connectionGeneration(server.id);
    const lease = mcpConfigurationLeases.acquire(server.id);
    const currentSignal = AbortSignal.any([signal, lease.signal]);
    const assertCurrent = () => {
      lease.assertCurrent();
      currentSignal.throwIfAborted();
      this.assertGeneration(server.id, generation);
      if (!this.clients.isConnected(server.id, client))
        throw new Error("The approved connector session ended.");
      return true;
    };
    const end = this.activity.begin(server.id);
    try {
      const operationOnExistingClient = async () => {
        let inventory: McpInventory | undefined;
        return operation({
          assertCurrent: () => {
            assertCurrent();
            inventory?.guard.assertCurrent();
          },
          attestConnectionFingerprint: (fingerprint) => {
            this.connectorFingerprints.attest(client, lease.epoch, fingerprint, assertCurrent);
          },
          connectionFingerprint: () => {
            return this.connectorFingerprints.get(client, lease.epoch, assertCurrent);
          },
          list: async (limits) => {
            assertCurrent();
            inventory = undefined;
            const publish = this.toolInventories.publisher(client);
            inventory = await this.cachedInventory(
              server,
              generation,
              client,
              currentSignal,
              true,
              limits,
            );
            assertCurrent();
            publish(inventory);
            return inventory.tools.map(mcpRemoteToolDescriptor);
          },
          cached: async () => {
            assertCurrent();
            inventory = this.toolInventories.peek(client);
            if (!inventory)
              throw new Error("Refresh this connector’s metadata in the foreground first.");
            inventory.guard.assertCurrent();
            assertCurrent();
            return inventory.tools.map(mcpRemoteToolDescriptor);
          },
          call: async (name, args) => {
            assertCurrent();
            if (!inventory) throw new Error("Connector metadata was not checked.");
            return guardedMcpToolCall(
              inventory.guard,
              client,
              { name, arguments: args },
              botMcpRequestOptions(currentSignal),
            );
          },
        });
      };
      if (botConnectorInventoryCacheOnly()) {
        // A background source read must not enter generic admission's pending
        // credential-cleanup/repair queue. Its existing client + attestation,
        // configuration epoch and exact saved snapshot are independently fenced.
        const configured = (await configStore.listMcpServers()).find((row) => row.id === server.id);
        assertCurrent();
        if (
          !configured ||
          !sameMcpRuntimeConnection(
            mcpRuntimeConnectionSnapshot(configured),
            mcpRuntimeConnectionSnapshot(server),
          )
        )
          throw new Error("This approved connector's configuration changed.");
        const result = await operationOnExistingClient();
        assertCurrent();
        return result;
      }
      return await withConfiguredMcp(
        server.id,
        mcpRuntimeConnectionSnapshot(server),
        operationOnExistingClient,
        assertCurrent,
      );
    } finally {
      end();
    }
  }

  async closeIdleConnections(): Promise<void> {
    const idle = this.activity.idle(this.clients.connectedIds(), MCP_IDLE_CONNECTION_MS);
    await Promise.all(idle.map((id) => this.clients.closeIdle(id)));
    if (this.clients.ids().length === 0) this.stopIdleSweep();
  }

  disconnect(id: string): Promise<void> {
    // Save, sign-in, key changes and external edits all disconnect: retry at once.
    clearMcpServerRegisteredSecrets(id);
    this.failures.clear(id);
    const closing = Promise.all([
      this.evictCatalog(id),
      this.clients.disconnect(id),
      this.statusClients.disconnect(id),
    ]).then(() => undefined);
    this.disconnecting.add(closing);
    void closing.finally(() => this.disconnecting.delete(closing)).catch(() => undefined);
    return closing;
  }

  /** Disconnect a removed server and drop its per-id bookkeeping. */
  async forget(id: string): Promise<void> {
    clearMcpServerRegisteredSecrets(id);
    this.failures.clear(id);
    await Promise.all([
      this.evictCatalog(id),
      this.clients.forget(id),
      this.statusClients.forget(id),
    ]);
    this.activity.forget(id);
  }

  /**
   * Close every server in parallel, including closes already under way.
   * `final` (application shutdown) also refuses every later connection, so a
   * discovery racing quit cannot spawn a server after its close, while
   * preserving persisted on-disk tool catalogs for the next launch.
   */
  async closeAll(options: { final?: boolean } = {}): Promise<void> {
    // Reset connections retries every server, including ones that never connected.
    this.failures.clearAll();
    this.built.clear();
    this.retainedCatalogs.clear();
    this.recordedCatalogs.clear();
    if (options.final) {
      this.closed = true;
      // Write pending repeat counts and stop the coalescing timers.
      mcpDiagnostics.shutdown();
      const shutdown = Promise.all([this.clients.shutdown(), this.statusClients.shutdown()]).then(
        () => undefined,
      );
      this.disconnecting.add(shutdown);
      void shutdown.finally(() => this.disconnecting.delete(shutdown)).catch(() => undefined);
    } else {
      const clearCache = mcpToolCatalogCache.evictAll();
      this.disconnecting.add(clearCache);
      void clearCache.finally(() => this.disconnecting.delete(clearCache)).catch(() => undefined);
      for (const id of new Set([...this.clients.ids(), ...this.statusClients.ids()])) {
        void this.disconnect(id);
      }
    }
    this.stopIdleSweep();
    await Promise.allSettled([...this.disconnecting]);
  }

  /** Shutdown variant: resolves false instead of waiting past `budgetMs`. */
  closeAllWithin(budgetMs: number): Promise<boolean> {
    return raceDeadline(this.closeAll({ final: true }), budgetMs, "MCP shutdown").then(
      () => true,
      () => false,
    );
  }

  /** The failure to report instead of retrying a server that just failed. */
  recentFailure(id: string): { error: unknown; retryInMs: number } | undefined {
    return this.failures.recent(id, this.connectionGeneration(id));
  }

  /**
   * Remember a discovery failure for this connection generation. Cancellation
   * says nothing about the server, so it is never remembered.
   */
  recordFailure(id: string, generation: number, error: unknown): void {
    if (projectDiagnosticError(error).code === "cancelled") return;
    if (generation !== this.connectionGeneration(id)) return;
    this.failures.record(id, generation, error);
    mcpLiveStatus.failed(id, error);
  }

  clearFailure(id: string): void {
    this.failures.clear(id);
  }

  /** Start one background discovery per server, sharing any already running. */
  prewarm(id: string, discover: () => Promise<unknown>, onFailure: (error: unknown) => void): void {
    void this.prewarmer.start(id, discover, onFailure);
  }

  /** One disposable Settings connection for explicit metadata or typed Calendar acceptance reads; never an agent/watch cache entry. */
  withForegroundComposioSettingsClient<T>(
    server: McpServer,
    signal: AbortSignal,
    operation: (port: ForegroundComposioSettingsClientPort) => Promise<T>,
  ): Promise<T> {
    const secretScope = openMcpServerSecretScope(server.id);
    let core: Promise<T>;
    try {
      core = withForegroundComposioSettingsClientCore({
        server,
        signal,
        operation,
        lease: mcpConfigurationLeases.acquire(server.id),
        attempts: this.statusClients,
        configured: async () =>
          (await configStore.listMcpServers()).find((entry) => entry.id === server.id),
        create: () => createMcpClient(AIDEN_MCP_CLIENT_NAME),
        resolveAuth: (configured, isCurrent) =>
          resolveMcpConnectionCredentials(configured, {
            resolveFieldSecrets: resolveStoredMcpFieldSecrets,
            presetKey: (saved, binding) =>
              secrets.getProviderKey(presetSecretId(saved.id), binding),
            isCurrent,
            missingKey: () => "Composio needs its saved, bound API key before metadata inspection.",
          }),
        connect: async (client, resolved, operationSignal, isCurrent) => {
          await connectMcpWithinDeadline(
            connectMcpWithStderrTail(
              client,
              makeTransport(resolved, isCurrent, {
                signal: operationSignal,
                forceNoRedirect: true,
                secretScope,
              }),
              { signal: operationSignal, timeoutMs: 10_000 },
            ),
            () => client.close(),
            { signal: operationSignal },
          );
        },
        close: (client) => client.close(),
      });
    } catch (error) {
      secretScope.release();
      throw error;
    }
    return core.finally(() => secretScope.release());
  }

  /** Connect and return status (used by the settings "test" action). */
  async status(
    server: McpServer,
    isCurrent: () => boolean = () => true,
    expectedGeneration: number = this.statusGeneration(server.id),
    /** Settings drafts resolve credentials without binding or persisting them. */
    resolve: (server: McpServer, isCurrent: () => boolean) => Promise<McpServer> = resolveAuth,
  ): Promise<McpStatus> {
    const secretScope = openMcpServerSecretScope(server.id);
    try {
      return await this.statusClients.run(
        server.id,
        expectedGeneration,
        () => createMcpClient(AIDEN_MCP_CLIENT_NAME),
        async (client, connectionIsCurrent) => {
          const active = () => isCurrent() && connectionIsCurrent();
          await connectMcpWithStderrTail(
            client,
            makeTransport(await resolve(server, active), active, { secretScope }),
            mcpRequestDeadline(MCP_DISCOVERY_DEADLINES.connectMs),
          );
        },
        async (client, connectionIsCurrent) => {
          const status = await inspectInitializedMcpStatus(
            client,
            () => isCurrent() && connectionIsCurrent(),
          );
          const tools = composioServiceStatusTools(server, status.tools);
          return { ...status, tools, toolCount: tools.length };
        },
        async (client) => client.close(),
      );
    } catch (error) {
      return {
        connected: false,
        serverCapabilities: null,
        toolCount: 0,
        tools: [],
        error: error instanceof Error ? error.message : String(error),
      };
    } finally {
      secretScope.release();
    }
  }

  /** Build pi agent tools for a connected or cached server. Tool names are prefixed with the server name. */
  async agentContextFor(
    server: McpServer,
    generation: number,
    providerScope?: McpProviderExecutionScope,
    configured: readonly McpToolNamingServer[] = [server],
    options: { allowCachedCatalog?: boolean } = {},
  ): Promise<McpAgentContext> {
    const connectorScope = botConnectorInventoryServer();
    if (this.closed) throw new Error("MCP connections are shut down.");
    const lease = mcpConfigurationLeases.acquire(server.id);
    if (server.authProvider && !providerScope)
      throw new Error("Provider-authenticated MCP requires a live attended operation.");
    const canUseCachedCatalog =
      options.allowCachedCatalog === true && isMcpServerCatalogCacheable(server) && !connectorScope;
    const scoped = async <R>(
      use: (client: McpClient, signal: AbortSignal) => Promise<R>,
      callerSignal?: AbortSignal,
    ): Promise<R> => {
      const secretScope = openMcpServerSecretScope(server.id);
      try {
        return await withMcpProviderOperation({
          scope: {
            onInvalidated: providerScope!.onInvalidated,
            signal: AbortSignal.any([
              providerScope!.signal,
              lease.signal,
              ...(callerSignal ? [callerSignal] : []),
            ]),
            isCurrent: () => {
              lease.assertCurrent();
              return providerScope!.isCurrent();
            },
          },
          create: () => {
            const client = createMcpClient(AIDEN_MCP_CLIENT_NAME, undefined, { apps: true });
            this.toolInventories.watch(client);
            return client;
          },
          connect: async (client, signal, isCurrent) => {
            // The operation's own 60 s bound is far past the discovery budget.
            await connectMcpWithinDeadline(
              (async () =>
                connectMcpWithStderrTail(
                  client,
                  makeTransport(await resolveAuth(server, isCurrent), isCurrent, {
                    signal,
                    secretScope,
                  }),
                  { signal },
                ))(),
              () => client.close(),
              { signal },
            );
          },
          use,
          close: async (client) => client.close(),
        });
      } finally {
        secretScope.release();
      }
    };
    const assertGeneration = () => this.assertGeneration(server.id, generation);
    const describe = (client: McpClient) => ({
      resources: Boolean(client.serverCapabilities?.resources),
      instructions: client.instructions,
    });
    const metadataFromCachedEntry = (entry: McpToolCatalogEntry) => ({
      inventory: {
        tools: entry.tools,
        guard: createMcpToolCallGuard(entry.tools, () => {
          assertGeneration();
          lease.assertCurrent();
        }),
      },
      resources: entry.resources,
      instructions: entry.instructions,
    });

    let liveClient: McpClient | undefined;
    let cachedEntry: McpToolCatalogEntry | undefined;
    let fromCache = false;
    let metadata: { inventory: McpInventory; resources: boolean; instructions?: string };

    if (server.authProvider) {
      metadata = await scoped(async (client, signal) => ({
        inventory: await this.cachedInventory(server, generation, client, signal, true),
        ...describe(client),
      }));
    } else if (canUseCachedCatalog && !this.clients.peekConnected(server.id)) {
      cachedEntry = await this.resolveCachedCatalog(server);
      assertGeneration();
      lease.assertCurrent();
      if (cachedEntry) {
        fromCache = true;
        metadata = metadataFromCachedEntry(cachedEntry);
      } else {
        liveClient = await this.ensureConnected(server, generation);
        lease.assertCurrent();
        metadata = {
          inventory: await this.cachedInventory(server, generation, liveClient, lease.signal),
          ...describe(liveClient),
        };
      }
    } else {
      try {
        liveClient = await this.ensureConnected(server, generation);
        lease.assertCurrent();
        metadata = {
          inventory: await this.cachedInventory(server, generation, liveClient, lease.signal),
          ...describe(liveClient),
        };
      } catch (error) {
        if (
          canUseCachedCatalog &&
          leaseIsCurrent(lease) &&
          this.connectionGeneration(server.id) === generation
        ) {
          cachedEntry = await this.resolveCachedCatalog(server);
          if (
            cachedEntry &&
            leaseIsCurrent(lease) &&
            this.connectionGeneration(server.id) === generation
          ) {
            liveClient = undefined;
            fromCache = true;
            metadata = metadataFromCachedEntry(cachedEntry);
          } else {
            throw error;
          }
        } else {
          throw error;
        }
      }
    }
    assertGeneration();
    lease.assertCurrent();
    const composio = isComposioServiceServer(server);
    const shownInventory = projectComposioServiceInventory(server, metadata.inventory.tools);
    const publicInventory =
      composio && metadata.inventory.tools.length
        ? [composioServiceToolDescriptor()]
        : metadata.inventory.tools;
    if (fromCache) {
      mcpLiveStatus.hydrate(server.id, {
        toolCount: publicInventory.length,
        resources: !composio && metadata.resources,
        tools: publicInventory,
      });
    } else {
      mcpLiveStatus.inventory(server.id, {
        toolCount: publicInventory.length,
        resources: !composio && metadata.resources,
        tools: publicInventory,
      });
      this.recordLiveCatalog(
        server,
        metadata.inventory.tools,
        metadata.resources,
        metadata.instructions,
      );
    }
    // Tool names depend on the configured servers only through this prefix.
    const toolPrefix = mcpServerToolPrefix(server, configured);
    const key = JSON.stringify([
      server.id,
      server.name,
      server.description ?? null,
      toolPrefix,
      mcpServerExposure(server),
      server.hiddenTools ?? [],
    ]);
    const { tools, guard: callGuard } = metadata.inventory;
    // Hidden tools are never built; a server whose every tool is hidden (or
    // that is switched off for the model) offers nothing, resources included.
    const exposure = planMcpServerExposure(server, shownInventory);
    if (!exposure || (composio && shownInventory.length === 0)) {
      return { tools: [], ...(fromCache ? { fromCache: true } : {}) };
    }
    const callLive = (
      live: McpClient,
      params: Parameters<typeof callMcpTool>[1],
      options?: McpToolCallOptions,
    ) => {
      const signal = AbortSignal.any([lease.signal, ...(options?.signal ? [options.signal] : [])]);
      const needsFreshList = live.serverCapabilities?.tools?.listChanged !== true;
      // The model reads this result; a schema mismatch is logged, not thrown after the side effect.
      return callMcpToolOnLiveClient(
        callGuard,
        live,
        async (client) => {
          const liveInventory = await this.cachedInventory(
            server,
            generation,
            client,
            signal,
            needsFreshList,
          );
          if (!server.authProvider && !botConnectorInventoryServer()) {
            const liveResources = Boolean(client.serverCapabilities?.resources);
            this.recordLiveCatalog(server, liveInventory.tools, liveResources, client.instructions);
            const livePublic =
              composio && liveInventory.tools.length
                ? [composioServiceToolDescriptor()]
                : liveInventory.tools;
            mcpLiveStatus.inventory(server.id, {
              toolCount: livePublic.length,
              resources: !composio && liveResources,
              tools: livePublic,
            });
            this.clearFailure(server.id);
          }
          return liveInventory;
        },
        params,
        {
          ...options,
          signal,
          outputSchema: "advisory",
          onOutputSchemaDiagnostic: reportMcpOutputSchemaDiagnostic,
        },
      );
    };
    const client: Parameters<typeof createMcpResourceTool>[1] & {
      callTool(
        params: Parameters<typeof callMcpTool>[1],
        options?: McpToolCallOptions,
      ): ReturnType<typeof callMcpTool>;
    } = !server.authProvider
      ? {
          callTool: bindMcpConnectorInventoryScope((params, options) =>
            this.withLiveClient(server, generation, liveClient, (live) =>
              callLive(live, params, options),
            ),
          ),
          listResources: bindMcpConnectorInventoryScope((params, options) =>
            this.withLiveClient(server, generation, liveClient, (live) =>
              listMcpResourcesPage(live, params, options),
            ),
          ),
          listResourceTemplates: bindMcpConnectorInventoryScope((params, options) =>
            this.withLiveClient(server, generation, liveClient, (live) =>
              listMcpResourceTemplatesPage(live, params, options),
            ),
          ),
          readResource: bindMcpConnectorInventoryScope((params, options) =>
            this.withLiveClient(server, generation, liveClient, (live) =>
              readMcpResource(live, params, options),
            ),
          ),
        }
      : {
          callTool: (params, options) =>
            scoped(
              (connection, signal) => callLive(connection, params, { ...options, signal }),
              options?.signal,
            ),
          listResources: (params, options) =>
            scoped(
              (connection, signal) =>
                listMcpResourcesPage(connection, params, { ...options, signal }),
              options?.signal,
            ),
          listResourceTemplates: (params, options) =>
            scoped(
              (connection, signal) =>
                listMcpResourceTemplatesPage(connection, params, { ...options, signal }),
              options?.signal,
            ),
          readResource: (params, options) =>
            scoped(
              (connection, signal) => readMcpResource(connection, params, { ...options, signal }),
              options?.signal,
            ),
        };
    // The resource tool keeps a per-turn resource listing, so it is always new.
    const resourceTool =
      !composio && metadata.resources ? createMcpResourceTool(server, client, lease) : undefined;
    const withResources = (built: BuiltMcpTools): McpAgentContext => {
      if (resourceTool) markMcpToolExposure(resourceTool, built.discovery, exposure);
      return {
        tools: resourceTool ? [...built.tools, resourceTool] : built.tools,
        ...(fromCache ? { fromCache: true } : {}),
      };
    };
    // Same client (or cached catalog), same inventory, same server identity and a still-current
    // lease: reuse the very same tool objects, so per-tool work (name hashing,
    // schema normalization, provider validator caches) is not redone.
    const dependencies = [
      liveClient ?? cachedEntry,
      fromCache ? cachedEntry : metadata.inventory,
      key,
      Boolean(resourceTool),
      connectorScope,
      botConnectorInventoryCacheOnly(),
    ];
    const reused = !server.authProvider ? this.built.get(server.id, dependencies) : undefined;
    if (reused) return withResources(reused);
    // Named against the full inventory, so hiding one tool never renames another.
    const toolNames = mcpAgentToolNames(
      server,
      configured,
      tools.map(({ name }) => name),
    );
    const presentation = (t: McpToolInfo) => {
      const { outputSchema, ...shown } = mcpAgentToolPresentation(server.name, t);
      return { ...shown, ...(outputSchema ? { outputSchema: Type.Unsafe(outputSchema) } : {}) };
    };
    // Each tool carries its MCP identity (for grant joins) and the exact
    // tools/list entry it was built from (for live schema/effect checks).
    const agentTools = composio
      ? [
          createComposioServiceAgentTool({
            server,
            inspect: bindMcpConnectorInventoryScope(async (signal) => {
              lease.assertCurrent();
              signal?.throwIfAborted();
              return this.withLiveClient(server, generation, liveClient, async (live) => {
                const current = await this.cachedInventory(server, generation, live, signal, true);
                lease.assertCurrent();
                signal?.throwIfAborted();
                // An MCP App's app-only tools are for the app, never the model.
                const offered = current.tools.filter((tool) =>
                  mcpAppToolVisibleToModel(tool._meta),
                );
                return {
                  tools: offered.map(mcpRemoteToolDescriptor),
                  call: async (name, args, callSignal) => {
                    if (!offered.some((tool) => tool.name === name))
                      throw new Error(`The connector does not offer ${name} to Aiden.`);
                    await assertBotConnectorModelEffectCurrent();
                    lease.assertCurrent();
                    this.assertGeneration(server.id, generation);
                    const currentSignal = AbortSignal.any([
                      lease.signal,
                      ...(callSignal ? [callSignal] : []),
                    ]);
                    currentSignal.throwIfAborted();
                    return guardedMcpToolCall(
                      current.guard,
                      live,
                      { name, arguments: args },
                      { signal: currentSignal, timeoutMs: MCP_TOOL_CALL_TIMEOUT_MS },
                    );
                  },
                };
              });
            }),
          }),
        ]
      : mcpToolsOfferedToModel(server, tools)
          // An MCP App's app-only tools are for the app, never the model.
          .filter((t) => mcpAppToolVisibleToModel(t._meta))
          .map((t): AgentTool => {
            const appUi = mcpAppToolUi(t._meta);
            return tagMcpAgentTool(
              markMcpAgentTool(
                markToolOutputSource({
                  name: toolNames.get(t.name)!,
                  // Bounded description (title fallback), `server/tool` label, structured-content schema.
                  ...presentation(t),
                  // MCP inputSchema is raw JSON Schema; normalize provider-hostile numeric
                  // formats (schemars `uint32`, `int8`, ...) and wrap it as a typebox schema.
                  parameters: Type.Unsafe(
                    normalizeMcpToolInputSchema(
                      (t.inputSchema as object) ?? { type: "object", properties: {} },
                    ),
                  ),
                  execute: async (_id, args, signal): Promise<AgentToolResult<null>> => {
                    let appCapture: string | undefined;
                    const shaped = await executeMcpAgentTool(async () => {
                      lease.assertCurrent();
                      signal?.throwIfAborted();
                      const callArgs = (args ?? {}) as Record<string, unknown>;
                      const result = await client.callTool(
                        { name: t.name, arguments: callArgs },
                        { signal, timeoutMs: MCP_TOOL_CALL_TIMEOUT_MS },
                      );
                      // The chat's MCP Apps extension takes it by the token in
                      // this result's details, when the chat has one.
                      if (appUi)
                        appCapture = recordMcpAppCall({
                          serverId: server.id,
                          serverName: server.name,
                          resourceUri: appUi.resourceUri,
                          tool: mcpAppToolInfo(t),
                          args: callArgs,
                          result,
                          readResource: (readSignal) =>
                            client.readResource(
                              { uri: appUi.resourceUri },
                              {
                                signal: AbortSignal.any([lease.signal, readSignal]),
                                timeoutMs: MCP_DISCOVERY_DEADLINES.listMs,
                              },
                            ),
                        });
                      return result;
                    });
                    return appCapture
                      ? ({
                          ...shaped,
                          details: { [MCP_APP_CAPTURE_DETAIL]: appCapture },
                        } as unknown as AgentToolResult<null>)
                      : shaped;
                  },
                }),
                { serverId: server.id, toolName: t.name },
              ),
              t,
            );
          });
    const instructions = snapshotMcpServerInstructions(
      server,
      resourceTool ? [...agentTools, resourceTool] : agentTools,
      metadata.instructions,
    );
    // One frozen namespace record per server: every tool references it, so the
    // server's guidance is held and validated once rather than per tool.
    const discovery = Object.freeze({
      ...(server.description ? { description: server.description.slice(0, 1024) } : {}),
      namespace: `mcp:${createHash("sha256").update(server.id).digest("hex").slice(0, 24)}`,
      label: server.name.slice(0, 64) || "MCP service",
      // The tool-name prefix doubles as a namespace alias (`describeNamespace("github")`).
      alias: toolPrefix,
      ...(instructions ? { instructions: instructions.instructions } : {}),
    });
    for (const tool of agentTools) markMcpToolExposure(tool, discovery, exposure);
    const built: BuiltMcpTools = Object.freeze({ tools: Object.freeze(agentTools), discovery });
    if (!server.authProvider)
      this.built.set(server.id, dependencies, () => leaseIsCurrent(lease), built);
    return withResources(built);
  }

  /**
   * Requests an MCP App makes to its own server after the reply that showed
   * it: the cached connection and inventory, guarded like the model's calls.
   * Provider-authenticated and Composio servers need a live attended turn, so
   * their apps cannot reach the server from here.
   */
  async withMcpAppServer<T>(
    server: McpServer,
    signal: AbortSignal,
    use: (port: McpAppServerPortLike) => Promise<T>,
  ): Promise<T> {
    if (this.closed) throw new Error("MCP connections are shut down.");
    if (server.authProvider || isComposioServiceServer(server))
      throw new Error("This connector's apps can't reach their server from Aiden yet.");
    const lease = mcpConfigurationLeases.acquire(server.id);
    const currentSignal = AbortSignal.any([signal, lease.signal]);
    const configured = await configuredMcpToolNamingServers([server]);
    return withConfiguredMcp(
      server.id,
      mcpRuntimeConnectionSnapshot(server),
      async () => {
        const generation = this.connectionGeneration(server.id);
        const client = await this.ensureConnected(server, generation);
        const inventory = await this.cachedInventory(server, generation, client, currentSignal);
        lease.assertCurrent();
        return use(
          createMcpAppServerPort({
            server,
            configured,
            tools: inventory.tools,
            guard: inventory.guard,
            withLive: (run) => this.withLiveClient(server, generation, client, run),
            signal: currentSignal,
            assertCurrent: () => lease.assertCurrent(),
          }),
        );
      },
      () => !currentSignal.aborted,
    );
  }

  /**
   * MCP tools already built for these servers in this process, for passive
   * context estimates. Never connects, lists or builds anything.
   */
  peekBuiltTools(serverIds: readonly string[]): AgentTool[] {
    return serverIds.flatMap((id) => [...(this.built.peek(id)?.tools ?? [])]);
  }

  connectionGeneration(id: string): number {
    return this.clients.generation(id);
  }

  statusGeneration(id: string): number {
    return this.statusClients.generation(id);
  }
}

export const mcpManager = new McpManager();

/** A server skipped because it failed moments ago; reported, not retried. */
class McpRecentFailureError extends Error {
  constructor(
    readonly original: unknown,
    readonly retryInMs: number,
  ) {
    super("This MCP server failed moments ago and is skipped until it can be retried.");
  }
}

function writeMcpDegraded(
  server: McpServer | undefined,
  error: unknown,
  phase: "mcp-tool-discovery" | "mcp-recent-failure" | "mcp-prewarm",
  extra: Record<string, number> = {},
): void {
  mcpDiagnostics.degraded(server, error, { phase, extra });
}

/**
 * One server's discovery through admission, connection and inventory. Records
 * failures for the negative cache and clears them on success, including a
 * success that arrives after the caller's own deadline.
 */
async function discoverMcpServer(
  server: McpServer,
  options: {
    strict?: boolean;
    forceLive?: boolean;
    providerScope?: McpProviderExecutionScope;
    configured?: readonly McpToolNamingServer[];
  },
  generations: Map<string, number>,
): Promise<McpAgentContext> {
  const allowCachedCatalog =
    !options.strict &&
    !options.forceLive &&
    isMcpServerCatalogCacheable(server) &&
    !botConnectorInventoryServer();
  if (!options.strict && !options.forceLive) {
    const recent = mcpManager.recentFailure(server.id);
    if (recent) {
      const hasFallback = allowCachedCatalog
        ? (await mcpManager.resolveCachedCatalog(server)) !== undefined
        : false;
      if (!hasFallback) {
        throw new McpRecentFailureError(recent.error, recent.retryInMs);
      }
    }
  }
  let generation = 0;
  const lease = mcpConfigurationLeases.acquire(server.id);
  const admit = () => {
    generation = mcpManager.connectionGeneration(server.id);
    generations.set(server.id, generation);
  };
  return admitMcpConnectorDiscovery({
    serverId: server.id,
    assertExisting: () => {
      lease.assertCurrent();
      if (!mcpManager.hasExistingConnector(server.id) || server.authProvider)
        throw new Error("Connect this selected app in the foreground before using the watch.");
    },
    assertConfigured: async () => {
      const current = (await configStore.listMcpServers()).find((row) => row.id === server.id);
      lease.assertCurrent();
      if (
        !current ||
        !sameMcpRuntimeConnection(
          mcpRuntimeConnectionSnapshot(current),
          mcpRuntimeConnectionSnapshot(server),
        )
      )
        throw new Error("This selected connector's configuration changed.");
    },
    runExisting: async () => {
      admit();
      const context = await mcpManager.agentContextFor(
        server,
        generation,
        options.providerScope,
        options.configured,
      );
      lease.assertCurrent();
      return context;
    },
    normalAdmission: () =>
      withConfiguredMcp(
        server.id,
        mcpRuntimeConnectionSnapshot(server),
        () =>
          mcpManager.agentContextFor(
            server,
            generation,
            options.providerScope,
            options.configured,
            { allowCachedCatalog },
          ),
        () => true,
        admit,
      ),
  }).then(
    (context) => {
      if (context.fromCache) {
        prewarmMcpServers([server]);
        return context;
      }
      mcpManager.clearFailure(server.id);
      mcpDiagnostics.recovered(server);
      return context;
    },
    (error: unknown) => {
      if (generations.has(server.id)) mcpManager.recordFailure(server.id, generation, error);
      throw error;
    },
  );
}

/**
 * Every configured server (enabled or not) plus `extra`: tool names are
 * disambiguated against the whole configuration, so enabling, disabling or
 * selecting servers for one turn never renames another server's tools.
 */
async function configuredMcpToolNamingServers(extra: readonly McpServer[]): Promise<McpServer[]> {
  const configured = await configStore.listMcpServers().catch(() => [] as McpServer[]);
  const ids = new Set(configured.map(({ id }) => id));
  return [...configured, ...extra.filter(({ id }) => !ids.has(id))];
}

/** Report a server that lost its tools for this turn, and remember why. */
function reportUnavailableMcpServer(
  server: McpServer,
  error: unknown,
  generations: Map<string, number>,
): void {
  if (error instanceof McpRecentFailureError) {
    writeMcpDegraded(server, asMcpDeadlineError(error.original), "mcp-recent-failure", {
      backoffMs: Math.max(0, Math.round(error.retryInMs)),
    });
    return;
  }
  // A missed deadline leaves the raw attempt running; remember the timeout
  // now (a late success clears it).
  const generation = generations.get(server.id);
  if (generation !== undefined) mcpManager.recordFailure(server.id, generation, error);
  // A skipped server, including one that missed its deadline, is surfaced
  // as degraded MCP status in diagnostics rather than failing the turn.
  writeMcpDegraded(server, error, "mcp-tool-discovery");
}

/**
 * Load persisted MCP tool catalogs from disk on startup, pruning entries older
 * than 30 days and hydrating `McpLiveStatusRegistry` with last-known tool
 * summaries (keeping `closed`/`connecting` state until live discovery finishes).
 */
export async function hydrateMcpCatalogFromCache(servers?: readonly McpServer[]): Promise<void> {
  if (mcpManager.isShutDown) return;
  try {
    const configured =
      servers ?? (await configStore.listMcpServers().catch(() => [] as McpServer[]));
    await mcpManager.hydrateCatalogFromCache(configured);
  } catch (error) {
    logger.warn("mcp", "Could not hydrate MCP tool catalog cache.", {
      error: error instanceof Error ? error.message : String(error),
    });
  }
}

/**
 * Start discovery in the background for enabled servers (app ready, a server
 * saved, enabled or reconnected), so the next turn finds a warm connection
 * and a cached inventory. Never blocks; failures reach diagnostics and the
 * negative cache only. Provider-authenticated servers need an attended
 * operation and are never prewarmed.
 */
export function prewarmMcpServers(servers?: readonly McpServer[]): void {
  if (mcpManager.isShutDown) return;
  void (async () => {
    const configured = await configuredMcpToolNamingServers(servers ?? []);
    const candidates = (servers ?? configured).filter(
      (server) => server.enabled && !server.authProvider && mcpServerOffersTools(server),
    );
    for (const server of candidates) {
      if (mcpManager.recentFailure(server.id)) continue;
      const generations = new Map<string, number>();
      mcpManager.prewarm(
        server.id,
        () =>
          raceDeadline(
            discoverMcpServer(server, { configured, forceLive: true }, generations),
            mcpServerDiscoveryBudgetMs(),
            `MCP server "${server.name}"`,
          ),
        (error) => {
          // A missed deadline is remembered like any failure; a late success clears it.
          const generation = generations.get(server.id);
          if (generation !== undefined) mcpManager.recordFailure(server.id, generation, error);
          writeMcpDegraded(server, asMcpDeadlineError(error), "mcp-prewarm");
        },
      );
    }
  })().catch((error: unknown) => writeMcpDegraded(undefined, error, "mcp-prewarm"));
}

/**
 * Merge tools from enabled servers. Servers are discovered concurrently, each
 * within its own deadline, so one slow or hung server only loses its tools for
 * this turn. Strict callers fail closed instead of silently losing access.
 *
 * With `deferral` (a turn whose MCP tools sit behind codemode / tool_search),
 * the turn starts with the servers ready within a short window; the others
 * keep discovering and are handed over through `deferral.onLate`.
 */
export async function collectMcpAgentTools(
  servers: McpServer[],
  options: {
    strict?: boolean;
    allowProviderAuth?: boolean;
    providerScope?: McpProviderExecutionScope;
    deferral?: { windowMs?: number; onLate(late: McpLateDiscovery): void };
  } = {},
): Promise<AgentTool[]> {
  // Servers switched off for the model are never discovered, strict runs included.
  const enabled = admitMcpProviderAuthServers(
    servers,
    options.allowProviderAuth === true && options.providerScope !== undefined,
    options.strict === true,
  )
    .filter((server) => server.enabled && mcpServerOffersTools(server))
    // A stale catalog may still name a disconnected app. It is unavailable
    // for this watch turn; other already approved live apps can still work.
    .filter(
      (server) => !botConnectorInventoryServer() || mcpManager.hasExistingConnector(server.id),
    );
  const generations = new Map<string, number>();
  const configured = await configuredMcpToolNamingServers(servers);
  const discover = (server: McpServer) =>
    discoverMcpServer(server, { ...options, configured }, generations);
  const onUnavailable = (server: McpServer, error: unknown) =>
    reportUnavailableMcpServer(server, error, generations);
  if (options.deferral && !options.strict) {
    const { tools, late } = await admitMcpServerDiscovery(enabled, discover, {
      budgetMs: mcpServerDiscoveryBudgetMs(),
      windowMs: options.deferral.windowMs ?? MCP_DEFERRED_ADMISSION_WINDOW_MS,
      // "Always visible" servers are declared at turn start, so the turn waits for them.
      awaitServer: (server) => mcpServerExposure(server) === "direct",
      onUnavailable,
    });
    options.deferral.onLate(late);
    return tools;
  }
  const settled = await settleMcpServerDiscovery(enabled, discover, mcpServerDiscoveryBudgetMs());
  return mergeMcpServerDiscovery(enabled, settled, {
    strict: options.strict,
    onUnavailable,
  });
}

export interface BotConnectorMcpClientPort {
  /** Synchronous client/configuration/current-inventory revision fence, no I/O. */
  assertCurrent?(): void;
  /** Host-only attestation bound to this actual live client, never diagnostics. */
  attestConnectionFingerprint?(fingerprint: string): void;
  connectionFingerprint?(): string | undefined;
  /** Completed current live metadata only, with no RPC or pending-read join. */
  cached?(): Promise<readonly SubagentMcpRemoteTool[]>;
  list(limits?: McpToolInventoryLimits): Promise<readonly SubagentMcpRemoteTool[]>;
  call(name: string, args: Record<string, unknown>): Promise<unknown>;
}
/** An approved live session only: no child creation, reconnect, credential resolution or sign-in. */
export function withBotConnectorMcpClient<T>(
  server: McpServer,
  signal: AbortSignal,
  operation: (port: BotConnectorMcpClientPort) => Promise<T>,
): Promise<T> {
  if (
    !isComposioServiceServer(server) &&
    (server.presetId !== "imcp" || server.authProvider || server.transport !== "stdio")
  )
    throw new Error("Unsupported connector watch transport.");
  return mcpManager.withExistingConnectorClient(server, signal, (raw) =>
    operation(
      isComposioServiceServer(server)
        ? { ...raw, list: () => raw.list(COMPOSIO_WATCH_INVENTORY_LIMITS) }
        : raw,
    ),
  );
}

/** Explicit foreground Settings checks only; no agent-cache warming or background repair. */
export function withForegroundComposioSettingsMcpClient<T>(
  server: McpServer,
  signal: AbortSignal,
  operation: (port: ForegroundComposioSettingsClientPort) => Promise<T>,
): Promise<T> {
  return mcpManager.withForegroundComposioSettingsClient(server, signal, operation);
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";
registerLoadedSubsystem("mcpManager", mcpManager);
