// Read-only chat IPC handlers for initial sidebar & chat-pane paint.

import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { ipcMain } from "../platform.js";
import { chatActivityRegistry } from "../services/chat-activity.js";
import {
  listRegularDesktopChats,
  readDesktopChatForRenderer,
  readDesktopChatWindowForRenderer,
  searchDesktopChatForRenderer,
} from "../services/chat-read-main.js";
import { chatReadMarkers } from "../services/chat-read-markers-main.js";
import { chatTriage } from "../services/chat-triage-main.js";
import { asString } from "../shared/guards.js";

const assertQuickChatConversationAccess = (event: Electron.IpcMainInvokeEvent, chatId: string) => {
  peekLoadedSubsystem("quickChatWindow")?.assertQuickChatConversationAccess(event, chatId);
};

function parseChatWindowOptions(raw: unknown): {
  before?: string;
  limit?: number;
} {
  if (raw === undefined || raw === null) return {};
  if (typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("Invalid chat window options.");
  }
  const input = raw as Record<string, unknown>;
  let before: string | undefined;
  if (input.before !== undefined) {
    if (typeof input.before !== "string" || input.before.length === 0) {
      throw new Error("Invalid chat window cursor.");
    }
    before = input.before;
  }
  let limit: number | undefined;
  if (input.limit !== undefined) {
    if (typeof input.limit !== "number" || !Number.isFinite(input.limit) || input.limit < 1) {
      throw new Error("Invalid chat window limit.");
    }
    limit = Math.floor(input.limit);
  }
  return { before, limit };
}

export function registerChatReadHandlers(): void {
  ipcMain.handle("chats:activitySnapshot", () => chatActivityRegistry.snapshot());
  ipcMain.handle("chats:readMarkers", () => chatReadMarkers.snapshot());
  ipcMain.handle("chats:triage", () => chatTriage.snapshot());

  ipcMain.handle("chats:list", async (_event, workspaceId?: unknown) =>
    listRegularDesktopChats(
      typeof workspaceId === "string" && workspaceId ? workspaceId : undefined,
    ),
  );

  ipcMain.handle("chats:get", async (event, id: unknown) => {
    const chatId = asString(id, "id");
    assertQuickChatConversationAccess(event, chatId);
    return readDesktopChatForRenderer(chatId);
  });

  ipcMain.handle("chats:getWindow", async (event, id: unknown, options?: unknown) => {
    const chatId = asString(id, "id");
    assertQuickChatConversationAccess(event, chatId);
    return readDesktopChatWindowForRenderer(chatId, parseChatWindowOptions(options));
  });

  ipcMain.handle("chats:search", async (event, id: unknown, query: unknown, limit?: unknown) => {
    const chatId = asString(id, "id");
    assertQuickChatConversationAccess(event, chatId);
    const needle = typeof query === "string" ? query : "";
    const parsedLimit =
      typeof limit === "number" && Number.isFinite(limit) && limit >= 1
        ? Math.floor(limit)
        : undefined;
    return searchDesktopChatForRenderer(chatId, needle, parsedLimit);
  });
}
