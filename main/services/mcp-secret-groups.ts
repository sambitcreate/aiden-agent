// Scoped runtime secret groups for MCP connections. Live connections own
// `mcp:<serverId>`; disposable status/draft/subagent/catalog sessions own
// unique scope groups so they never replace a live connection's registrations.
import { replaceSecretGroup } from "../shared/redaction.js";
import {
  extractMcpServerSecrets,
  extractOAuthTokenSecrets,
  type McpSecretServerConfig,
} from "./subagents/subagent-mcp-credential-core.js";

export type McpSecretServer = McpSecretServerConfig & { id: string };

const groupsByServerId = new Map<string, Set<string>>();
let nextScopeId = 1;
const liveGroup = (serverId: string) => `mcp:${serverId}`;
const oauthGroup = (serverId: string) => `mcp:${serverId}:oauth`;

function track(serverId: string, group: string): void {
  let groups = groupsByServerId.get(serverId);
  if (!groups) {
    groups = new Set();
    groupsByServerId.set(serverId, groups);
  }
  groups.add(group);
}

function untrack(serverId: string, group: string): void {
  const groups = groupsByServerId.get(serverId);
  if (!groups) return;
  groups.delete(group);
  if (groups.size === 0) groupsByServerId.delete(serverId);
}

/** Replace the fixed group owned by a live connection for this server id. */
export function registerLiveMcpServerSecrets(server: McpSecretServer): void {
  const group = liveGroup(server.id);
  track(server.id, group);
  replaceSecretGroup(group, extractMcpServerSecrets(server));
}

/** Replace the observed OAuth token group for a server. */
export function replaceMcpServerOAuthSecrets(
  serverId: string,
  tokens: Readonly<Record<string, unknown>>,
): void {
  const group = oauthGroup(serverId);
  track(serverId, group);
  replaceSecretGroup(group, extractOAuthTokenSecrets(tokens));
}

export interface McpServerSecretScope {
  /** Index this scope's server secrets without touching other connections' groups. */
  replace(server: McpSecretServer): void;
  /** Remove this scope's group cleanly. */
  release(): void;
}

/** Open a unique disposable group for one status/draft/subagent/catalog connection. */
export function openMcpServerSecretScope(serverId: string): McpServerSecretScope {
  const group = `mcp:${serverId}:scope:${nextScopeId}`;
  nextScopeId += 1;
  track(serverId, group);
  let released = false;
  return {
    replace(server) {
      if (released) return;
      if (server.id !== serverId) {
        throw new Error("MCP secret scope does not match its server id.");
      }
      replaceSecretGroup(group, extractMcpServerSecrets(server));
    },
    release() {
      if (released) return;
      released = true;
      replaceSecretGroup(group, []);
      untrack(serverId, group);
    },
  };
}

/** Disconnect/forget cleanup: drop every live, OAuth, and scoped group for a server id. */
export function clearMcpServerRegisteredSecrets(serverId: string): void {
  const groups = groupsByServerId.get(serverId);
  if (groups) {
    for (const group of groups) replaceSecretGroup(group, []);
    groupsByServerId.delete(serverId);
  }
  replaceSecretGroup(liveGroup(serverId), []);
  replaceSecretGroup(oauthGroup(serverId), []);
}
