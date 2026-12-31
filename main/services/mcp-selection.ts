import type { McpServer } from "./types.js";
import { mcpServerOffersTools } from "../../renderer/shared/mcp-exposure.js";
import { settingsPathLabel } from "../../renderer/shared/settings-section.js";

export interface SelectedMcpServersOptions {
  /** Active workspace ID, if any. Workspace-only servers fail closed unless this matches `allowedWorkspaceIds`. */
  workspaceId?: string;
}

/** Resolve an exact persisted MCP scope against the current configured identities. */
export function selectedMcpServers(
  configured: readonly McpServer[],
  serverIds: readonly string[] | undefined,
  options?: SelectedMcpServersOptions,
): McpServer[] {
  if (serverIds === undefined) return configured.filter((server) => server.enabled);
  // An approved scope that names a server switched off for the model or restricted
  // to another workspace fails closed: the run reports it instead of silently running
  // without its tools or leaking a workspace-only connector outside its workspace.
  const byId = new Map(configured.map((server) => [server.id, server]));
  return serverIds.map((id) => {
    const server = byId.get(id);
    if (!server) throw new Error(`The approved MCP server "${id}" no longer exists.`);
    if (!server.enabled) throw new Error(`MCP server "${server.name}" is disabled.`);
    if (!mcpServerOffersTools(server))
      throw new Error(
        `MCP server "${server.name}" is off for the model. Turn it on in ${settingsPathLabel("mcp")} or edit this task.`,
      );
    if (
      server.allowedWorkspaceIds?.length &&
      (!options?.workspaceId || !server.allowedWorkspaceIds.includes(options.workspaceId))
    ) {
      throw new Error(
        `MCP server "${server.name}" is restricted to a specific workspace and cannot be used here.`,
      );
    }
    return server;
  });
}
