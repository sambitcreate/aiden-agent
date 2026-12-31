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
  presentBotMcpApp,
  type McpAppRequests,
  type McpAppToolFacts,
  type McpAppsLog,
} from "./mcp-apps-core.js";
import { createMcpAppBotPolicy, mcpAppOwnerExists } from "./mcp-apps-bot.js";
import { mcpAppBotChatId, mcpAppBotIdOf } from "../../renderer/shared/mcp-apps.js";
import type { McpAppListedTool } from "./mcp-apps-server-port.js";
import { botStore } from "./bot-store.js";
import { botSurfaceHooks } from "./agent-surface-hooks.js";
import { generationApprovalPolicy, legacyAccessOf } from "./approval-gate/run-approval.js";
import type { WorkspaceGatePermission } from "./approval-gate/workspace-tool-approval.js";
import { approvalRuleHostOf } from "../../renderer/shared/approval-rules.js";
import { pageRuleFor } from "./approval-rules/resolve-main.js";
import { approvalRules } from "./approval-rules/store-main.js";
import { createWorkspaceChatHooks } from "./workspace-chat-hooks.js";

let store: McpAppStore | undefined;
let requests: McpAppRequests | undefined;
let swept = false;

const log: McpAppsLog = (event, detail) => logger.info("mcp-apps", event, detail);

function storeOnly(): McpAppStore {
  store ??= createMcpAppStore(() => path.join(app.getPath("userData"), "mcp-apps"), {
    // A Bot's conversation keeps its newest apps; say what went.
    onEvict: (chatId, count) =>
      log("evicted", { botConversation: mcpAppBotIdOf(chatId) !== undefined, count }),
  });
  return store;
}

export function mcpAppStore(): McpAppStore {
  const current = storeOnly();
  if (!swept) {
    swept = true;
    // Chats and Bots deleted while a delete could not finish take their apps with them.
    void current
      .sweep((chatId) =>
        mcpAppOwnerExists(chatId, {
          chat: async (id) => Boolean(await chatStore.getMeta(id)),
          bot: async (id) => Boolean(await botStore.get(id)),
        }),
      )
      .catch(() => undefined);
  }
  return current;
}

/** The chat-delete path: a deleted chat's apps and their stored context go with it. */
export function deleteChatMcpApps(chatId: string): Promise<void> {
  return storeOnly().deleteChat(chatId);
}

/** The Bot-delete path: the apps of its conversation go with it. */
export function deleteBotMcpApps(botId: string): Promise<void> {
  return storeOnly().deleteChat(mcpAppBotChatId(botId));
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

/**
 * A Bot's tool call finished: show the app its result names in the Bot's
 * conversation. An unattended turn's app waits, unread, for Open app.
 */
export function takeBotMcpApp(
  botId: string,
  callId: string,
  details: unknown,
  options: { attended: boolean },
): void {
  void presentBotMcpApp(presenterDeps(), { botId, callId, details, attended: options.attended });
}

/** App context updates for a Bot's next turn note; empty when there are none. */
export function mcpAppsTurnNoteForBot(botId: string): Promise<string> {
  return mcpAppsTurnNoteForChat(mcpAppBotChatId(botId));
}

/** App context updates for the next turn's note; empty when there are none. */
export async function mcpAppsTurnNoteForChat(chatId: string): Promise<string> {
  try {
    // Most chats have no apps: skip reading the policy for them.
    if (!(await mcpAppStore().list(chatId)).length) return "";
    const admitted = await admittedServers(chatId);
    if (!admitted.size) return "";
    return await mcpAppsTurnNote(mcpAppStore(), chatId, (serverId) => admitted.has(serverId));
  } catch {
    return "";
  }
}

/** The Bot's policy for its apps, under its current authority, released after each read. */
const botPolicy = createMcpAppBotPolicy({
  withAuthority: async (botId, use) => {
    const { withBotRuntimeAdmission } = await import("./bot-runtime/bot-session-main.js");
    return withBotRuntimeAdmission(botId, ({ authority }) => use(authority));
  },
  hooks: (botId, folder) => botSurfaceHooks(botId, folder),
  approvalRules: () => approvalRules.list(),
  botRules: async (botId) => (await import("./bot-rules/store-main.js")).botRules.rules(botId),
});

/** Set up, enabled and not hidden: a server any app may still reach. */
async function liveServerIds(): Promise<Set<string>> {
  return new Set(
    (await configStore.listMcpServers())
      .filter((server) => server.enabled && server.exposure !== "hidden")
      .map((server) => server.id),
  );
}

/**
 * Servers whose apps may still speak in this chat: set up, enabled, not
 * hidden, and not turned off for its workspace; in a Bot's conversation, also
 * one the Bot may use. None in a chat store chat bound to a Bot.
 */
async function admittedServers(chatId: string): Promise<Set<string>> {
  const botId = mcpAppBotIdOf(chatId);
  if (botId) return botPolicy.allowedServers(botId, await liveServerIds());
  const meta = await chatStore.getMeta(chatId);
  if (!meta || meta.botId) return new Set();
  const workspace = meta.workspaceId ? await configStore.getWorkspace(meta.workspaceId) : undefined;
  const off = new Set(workspace?.disabledMcpServerIds ?? []);
  return new Set(
    (await configStore.listMcpServers())
      .filter(
        (server) =>
          server.enabled &&
          server.exposure !== "hidden" &&
          !off.has(server.id) &&
          (!server.allowedWorkspaceIds?.length ||
            (workspace !== undefined && server.allowedWorkspaceIds.includes(workspace.id))),
      )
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
  const targetServer = (await configStore.listMcpServers()).find((s) => s.id === serverId);
  if (
    targetServer?.allowedWorkspaceIds?.length &&
    (!workspace || !targetServer.allowedWorkspaceIds.includes(workspace.id))
  ) {
    throw new Error("This connector is restricted to another workspace.");
  }
  return { meta, workspace };
}

/** The policy a desktop turn in this chat would run the same tool under. */
async function appToolFacts(input: {
  chatId: string;
  serverId: string;
  remoteName: string;
  agentToolName: string;
  tool: McpAppListedTool;
  args: Record<string, unknown>;
  signal: AbortSignal;
}): Promise<McpAppToolFacts> {
  const botId = mcpAppBotIdOf(input.chatId);
  if (botId) return botPolicy.toolFacts(botId, input);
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
  const host = approvalRuleHostOf(input.args);
  const pageRule = await pageRuleFor({
    connector: { serverId: input.serverId, tool: input.remoteName },
    ...(host ? { host } : {}),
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
      const botId = mcpAppBotIdOf(chatId);
      if (botId) await botPolicy.admit(botId, serverId);
      else await chatScope(chatId, serverId);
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
