// Machine-local persisted MCP tool catalog cache wired to Electron's userData
// DataStore, OAuth grant identity markers, and configuration lease invalidation.

import { logger } from "../platform.js";
import { mcpConfigurationLeases } from "./mcp-config-lease.js";
import { mcpOAuthStore } from "./mcp-oauth-store.js";
import {
  McpToolCatalogCacheStore,
  mcpToolCatalogFingerprint,
  mcpToolCatalogOAuthMarker,
} from "./mcp-tool-catalog-cache-core.js";
import type { McpServer } from "./types.js";

export const mcpToolCatalogCache = new McpToolCatalogCacheStore({
  onError: ({ operation, serverId, error }) => {
    logger.warn(
      "mcp",
      `MCP tool catalog cache ${operation} failed${serverId ? ` for "${serverId}"` : ""}.`,
      { error: error instanceof Error ? error.message : String(error) },
    );
  },
});

// Evict persisted entries immediately whenever a server's configuration lease
// is invalidated, even if McpManager has not been loaded yet.
mcpConfigurationLeases.onInvalidate((serverId) => {
  void mcpToolCatalogCache.evict(serverId);
});

/**
 * Resolve the non-secret OAuth grant identity marker for `server` when OAuth
 * is enabled. Returns undefined if OAuth is disabled, not authorized, or
 * unreadable (which prevents stale or unauthorized cache hits).
 */
export async function resolveMcpOAuthCatalogMarker(server: McpServer): Promise<string | undefined> {
  if (!server.oauth) return undefined;
  try {
    const session = await mcpOAuthStore.get(server.id);
    return mcpToolCatalogOAuthMarker(session);
  } catch (error) {
    logger.warn(
      "mcp",
      `Could not resolve OAuth session marker for MCP catalog cache of "${server.id}".`,
      { error: error instanceof Error ? error.message : String(error) },
    );
    return undefined;
  }
}

export async function resolveMcpToolCatalogFingerprint(
  server: McpServer,
): Promise<string | undefined> {
  const oauthMarker = await resolveMcpOAuthCatalogMarker(server);
  return mcpToolCatalogFingerprint(server, oauthMarker);
}
