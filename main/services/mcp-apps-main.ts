// Electron wiring for the MCP Apps host: the store under userData, the
// renderer notification, the MCP manager connection for an app's own
// requests, Aiden's approval policy for its tool calls, and the developer log.
import { randomUUID } from "node:crypto";
import * as path from "node:path";
import { app } from "electron";
import { ipcMain, logger } from "../platform.js";
import { configStore } from "./config-store.js";
import { chatStore } from "./chat-store.js";
import { mcpManager } from "./mcp.js";
import { createMcpAppStore, type McpAppStore } from "./mcp-apps-store.js";
import {
  createMcpAppRequests,
  createMcpAppsGenerationExtension,
  mcpAppsTurnNote,
  type McpAppRequests,
  type McpAppToolFacts,
  type McpAppsLog,
} from "./mcp-apps-core.js";
import { generationApprovalPolicy, legacyAccessOf } from "./approval-gate/run-approval.js";
import type { WorkspaceGatePermission } from "./approval-gate/workspace-tool-approval.js";
import { pageRuleFor } from "./approval-rules/resolve-main.js";
import { createWorkspaceChatHooks } from "./workspace-chat-hooks.js";

let store: McpAppStore | undefined;
let requests: McpAppRequests | undefined;
let swept = false;

const log: McpAppsLog = (event, detail) => logger.info("mcp-apps", event, detail);

function storeOnly(): McpAppStore {
  store ??= createMcpAppStore(() => path.join(app.getPath("userData"), "mcp-apps"));
  return store;
}

export function mcpAppStore(): McpAppStore {
  const current = storeOnly();
  if (!swept) {
    swept = true;
    // Chats deleted while a delete could not finish take their apps with them.
    void current
      .sweep(async (chatId) => Boolean(await chatStore.getMeta(chatId)))
      .catch(() => undefined);
  }
  return current;
}

/** The chat-delete path: a deleted chat's apps and their stored context go with it. */
export function deleteChatMcpApps(chatId: string): Promise<void> {
  return storeOnly().deleteChat(chatId);
}

const presenterDeps = () => ({
  store: mcpAppStore(),
  notifyChanged: (chatId: string) => ipcMain.broadcast("mcp:apps:changed", { chatId }),
  log,
});

/** One attended desktop generation's MCP Apps extension. */
export function createChatMcpAppsExtension(options: {
  chatId: string;
  generationId: string;
  signal?: AbortSignal;
}) {
  return createMcpAppsGenerationExtension(presenterDeps(), options);
}

/** App context updates for the next turn's note; empty when there are none. */
export async function mcpAppsTurnNoteForChat(chatId: string): Promise<string> {
  try {
    const admitted = await admittedServers(chatId);
    if (!admitted.size) return "";
    return await mcpAppsTurnNote(mcpAppStore(), chatId, (serverId) => admitted.has(serverId));
  } catch {
    return "";
  }
}

/**
 * Servers whose apps may still speak in this chat: set up, enabled, not
 * hidden, and not turned off for its workspace; none in a Bot's chat.
 */
async function admittedServers(chatId: string): Promise<Set<string>> {
  const meta = await chatStore.getMeta(chatId);
  if (!meta || meta.botId) return new Set();
  const workspace = meta.workspaceId ? await configStore.getWorkspace(meta.workspaceId) : undefined;
  const off = new Set(workspace?.disabledMcpServerIds ?? []);
  return new Set(
    (await configStore.listMcpServers())
      .filter((server) => server.enabled && server.exposure !== "hidden" && !off.has(server.id))
      .map((server) => server.id),
  );
}

/** The chat and its workspace, when an app in it may reach a server at all. */
async function chatScope(chatId: string, serverId: string) {
  const meta = await chatStore.getMeta(chatId);
  if (!meta) throw new Error("This chat is no longer available.");
  if (meta.botId) throw new Error("Apps can't reach their server from a Bot's chat.");
  const workspace = meta.workspaceId ? await configStore.getWorkspace(meta.workspaceId) : undefined;
  if (workspace?.disabledMcpServerIds?.includes(serverId))
    throw new Error("This connector is turned off in this workspace.");
  return { meta, workspace };
}

/** The policy a desktop turn in this chat would run the same tool under. */
async function appToolFacts(input: {
  chatId: string;
  serverId: string;
  remoteName: string;
  agentToolName: string;
  args: Record<string, unknown>;
  signal: AbortSignal;
}): Promise<McpAppToolFacts> {
  const { meta, workspace } = await chatScope(input.chatId, input.serverId);
  const ceiling = workspace
    ? await (
        await import("./chat-orchestration/links-main.js")
      ).startedChatApprovalCeiling(input.chatId, meta.startedBy)
    : undefined;
  const policy = await generationApprovalPolicy(
    { workspace, botBound: false, mode: undefined, permission: undefined, ceiling },
    () => configStore.getSettings(),
  );
  const permission: WorkspaceGatePermission = policy
    ? legacyAccessOf(policy)
    : ((workspace?.permission as WorkspaceGatePermission | undefined) ?? "ask");
  const hooks = createWorkspaceChatHooks({
    chatId: input.chatId,
    ...(workspace?.folderPath ? { workspaceRoot: workspace.folderPath } : {}),
  });
  const hook = await hooks.preToolUse({
    toolCallId: `mcp-app-${randomUUID()}`,
    toolName: input.agentToolName,
    args: input.args,
    signal: input.signal,
  });
  const pageRule = await pageRuleFor({
    connector: { serverId: input.serverId, tool: input.remoteName },
    ...(workspace ? { workspaceId: workspace.id } : {}),
  });
  return {
    permission,
    ...(policy ? { approval: { mode: policy.mode, macGrants: policy.macGrants } } : {}),
    ...(workspace ? { workspaceId: workspace.id } : {}),
    hook:
      hook.kind === "block"
        ? { kind: "block", reason: hook.reason }
        : hook.kind === "ask" || hook.kind === "allow"
          ? { kind: hook.kind }
          : { kind: "none" },
    ...(pageRule ? { pageRule } : {}),
  };
}

export function mcpAppRequests(): McpAppRequests {
  requests ??= createMcpAppRequests({
    store: mcpAppStore(),
    servers: () => configStore.listMcpServers(),
    admitChat: async (chatId, serverId) => {
      await chatScope(chatId, serverId);
    },
    toolFacts: appToolFacts,
    withServer: async (server, signal, use) => {
      const configured = (await configStore.listMcpServers()).find((row) => row.id === server.id);
      if (!configured) throw new Error("This app's server is no longer set up in Aiden.");
      return mcpManager.withMcpAppServer(configured, signal, use);
    },
    log,
  });
  return requests;
}
