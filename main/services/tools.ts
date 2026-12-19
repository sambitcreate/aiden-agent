// Wires the main-process sources (settings, MCP, web search, skill registry)
// into the pure tool assembly in `agent-tool-assembly.ts`.

import type { AgentTool } from "@earendil-works/pi-agent-core";
import { configStore } from "./config-store.js";
import { collectMcpAgentTools, mcpManager } from "./mcp.js";
import { skillRegistry } from "./skill-registry-main.js";
import { selectedMcpServers } from "./mcp-selection.js";
import { withoutWorkspaceDisabledMcpServers } from "./workspace-capabilities.js";
import { assertScheduledMcpServerBindings } from "./schedule-mcp-binding.js";
import { webSearchService } from "./web-search-main.js";
import {
  assembleAgentTools,
  type AgentToolSources,
  type ToolContext,
} from "./agent-tool-assembly.js";

export { skillToolKey } from "./skill-registry-core.js";
export { buildSchedulingTools, type ToolContext } from "./agent-tool-assembly.js";

async function configuredMcpTools(ctx: ToolContext): Promise<AgentTool[]> {
  const servers =
    ctx.mcpServerIds === undefined
      ? withoutWorkspaceDisabledMcpServers(
          selectedMcpServers(await configStore.listMcpServers(), undefined),
          ctx.disabledMcpServerIds,
          ctx.workspaceId,
        )
      : selectedMcpServers(await configStore.listMcpServers(), ctx.mcpServerIds, {
          workspaceId: ctx.workspaceId,
        });
  if (ctx.mcpServerBindings) assertScheduledMcpServerBindings(servers, ctx.mcpServerBindings);
  return collectMcpAgentTools(servers, {
    strict: ctx.mcpServerIds !== undefined,
    allowProviderAuth: ctx.allowMcpProviderAuth === true,
    providerScope: ctx.mcpProviderScope,
    deferral: ctx.mcpDeferral,
  });
}

const mainAgentToolSources: AgentToolSources = {
  configuredMcpTools,
  webSearchToolForGeneration: () => webSearchService.toolForGeneration(),
  skillsEnabled: async () => (await configStore.getSettings()).skillsEnabled !== false,
  skillSnapshot: (workspaceId) => skillRegistry.snapshot(workspaceId),
  listConnectedMcpServers: async () => {
    const servers = await configStore.listMcpServers();
    const connected: Array<{
      serverId: string;
      name?: string;
      client: NonNullable<ReturnType<typeof mcpManager.peekConnectedClient>>;
    }> = [];
    for (const server of servers) {
      if (!server.enabled) continue;
      const client = mcpManager.peekConnectedClient(server.id);
      if (client) connected.push({ serverId: server.id, name: server.name, client });
    }
    return connected;
  },
};

export async function buildAgentTools(ctx: ToolContext): Promise<AgentTool[]> {
  return assembleAgentTools(ctx, mainAgentToolSources);
}
