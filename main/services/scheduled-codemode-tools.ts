import type { AgentTool } from "@earendil-works/pi-agent-core";
import { selectedMcpServers } from "./mcp-selection.js";
import { assertScheduledMcpServerBindings } from "./schedule-mcp-binding.js";
import {
  FORBIDDEN_SCHEDULED_CODEMODE_TOOLS,
  scanScheduledCodemodeAst,
  type CodemodeAstScanResult,
} from "./scheduled-codemode.js";
import { scheduledGenerationToolPolicy } from "./scheduled-generation-policy.js";
import type {
  McpServer,
  ScheduledMcpServerBinding,
  ScheduledTask,
  ScheduledTaskPermission,
  Workspace,
} from "./types.js";

export interface AssembleScheduledCodemodeToolsInput {
  code: string;
  scan?: CodemodeAstScanResult;
  mode: ScheduledTask["mode"];
  executionProfile?: ScheduledTask["executionProfile"];
  webSearchEnabled?: ScheduledTask["webSearchEnabled"];
  permission?: ScheduledTaskPermission;
  workspaceId?: string;
  mcpServerIds?: readonly string[];
  mcpServerBindings?: readonly ScheduledMcpServerBinding[];
  providerFingerprint?: string;
}

export interface AssembleScheduledCodemodeToolsDependencies {
  beforeAssemble?: () => Promise<void> | void;
  getWorkspace(id: string): Promise<Workspace | undefined>;
  assertWorkspaceReady?: (workspace: Workspace) => Promise<void> | void;
  buildWorkspaceTools?: (workspace: Workspace) => Promise<AgentTool[]> | AgentTool[];
  listMcpServers(): Promise<McpServer[]>;
  collectMcpTools?: (servers: McpServer[]) => Promise<AgentTool[]>;
  webSearchAvailability?: () => Promise<{ ready?: boolean }>;
}

/**
 * Assemble the permitted tool set for a scheduled codemode check or dry-run
 * preview, enforcing zero-tool short-circuiting, workspace-vs-MCP mutual
 * exclusion, generation tool policy, workspace readiness, MCP selection and
 * bindings, and forbidden-tool filtering.
 */
export async function assembleScheduledCodemodeTools(
  input: AssembleScheduledCodemodeToolsInput,
  dependencies: AssembleScheduledCodemodeToolsDependencies,
): Promise<AgentTool[]> {
  const scan = input.scan ?? scanScheduledCodemodeAst(input.code);
  if (scan.ok && scan.tools.length === 0) {
    return [];
  }

  await dependencies.beforeAssemble?.();

  const workspaceId = input.workspaceId?.trim() || undefined;
  if (workspaceId && (input.mcpServerIds?.length ?? 0) > 0) {
    throw new Error("Scheduled tasks must choose either one project or MCP servers, not both.");
  }

  const toolPolicy = await scheduledGenerationToolPolicy(
    {
      mode: input.mode,
      executionProfile: input.executionProfile,
      webSearchEnabled: input.webSearchEnabled,
      permission: input.permission ?? "read-only",
      mcpServerIds: input.mcpServerIds ? [...input.mcpServerIds] : undefined,
      mcpServerBindings: input.mcpServerBindings ? [...input.mcpServerBindings] : undefined,
      providerFingerprint: input.providerFingerprint,
    },
    dependencies.webSearchAvailability ?? (async () => ({ ready: false })),
  );

  let tools: AgentTool[] = [];
  if (workspaceId) {
    const workspace = await dependencies.getWorkspace(workspaceId);
    if (!workspace) throw new Error(`Workspace ${workspaceId} not found.`);
    if (workspace.permission === "none") {
      throw new Error("Scheduled tasks require a workspace with local access.");
    }
    await dependencies.assertWorkspaceReady?.(workspace);
    if (dependencies.buildWorkspaceTools) {
      const { APPROVAL_TOOL_NAMES } = await import("./coding-tools.js");
      tools = (await dependencies.buildWorkspaceTools(workspace)).filter(
        (tool) => !APPROVAL_TOOL_NAMES.has(tool.name),
      );
    } else if (workspace.folderPath) {
      const { APPROVAL_TOOL_NAMES, buildCodingTools } = await import("./coding-tools.js");
      tools = buildCodingTools(workspace.folderPath).filter(
        (tool) => !APPROVAL_TOOL_NAMES.has(tool.name),
      );
    }
  } else if (toolPolicy.allowMcpTools && (toolPolicy.mcpServerIds?.length ?? 0) > 0) {
    const servers = selectedMcpServers(
      await dependencies.listMcpServers(),
      toolPolicy.mcpServerIds,
      { workspaceId },
    );
    if (toolPolicy.mcpServerBindings) {
      assertScheduledMcpServerBindings(servers, toolPolicy.mcpServerBindings);
    }
    if (dependencies.collectMcpTools) {
      tools = await dependencies.collectMcpTools(servers);
    } else {
      const { collectMcpAgentTools } = await import("./mcp.js");
      tools = await collectMcpAgentTools(servers, { strict: true });
    }
  }

  return tools.filter(
    (tool) =>
      !toolPolicy.excludeToolNames.has(tool.name) &&
      !FORBIDDEN_SCHEDULED_CODEMODE_TOOLS.has(tool.name),
  );
}
