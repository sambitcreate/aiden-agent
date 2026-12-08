// Electron wiring for the MCP Apps host: the store under userData, the
// renderer notification, the MCP manager connection for an app's own
// requests, and the developer log.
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
  type McpAppsLog,
} from "./mcp-apps-core.js";

let store: McpAppStore | undefined;
let requests: McpAppRequests | undefined;
let swept = false;

const log: McpAppsLog = (event, detail) => logger.info("mcp-apps", event, detail);

export function mcpAppStore(): McpAppStore {
  if (!store) {
    store = createMcpAppStore(() => path.join(app.getPath("userData"), "mcp-apps"));
  }
  if (!swept) {
    swept = true;
    // Chats deleted since the last run take their apps with them.
    void store.sweep(async (chatId) => Boolean(await chatStore.get(chatId))).catch(() => undefined);
  }
  return store;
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
    return await mcpAppsTurnNote(mcpAppStore(), chatId);
  } catch {
    return "";
  }
}

export function mcpAppRequests(): McpAppRequests {
  requests ??= createMcpAppRequests({
    store: mcpAppStore(),
    servers: () => configStore.listMcpServers(),
    withServer: async (server, signal, use) => {
      const configured = (await configStore.listMcpServers()).find((row) => row.id === server.id);
      if (!configured) throw new Error("This app's server is no longer set up in Aiden.");
      return mcpManager.withMcpAppServer(configured, signal, use);
    },
    log,
  });
  return requests;
}
