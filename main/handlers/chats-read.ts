// Read-only chat IPC handlers for initial sidebar & chat-pane paint.

import type { ChatWindowRequest } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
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

function parseChatWindowRequest(raw: unknown): ChatWindowRequest | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("Invalid window request.");
  }
  const input = raw as Record<string, unknown>;
  const request: ChatWindowRequest = {};
  if (input.before !== undefined) {
    if (typeof input.before !== "string" || input.before.length === 0) {
      throw new Error("Invalid 'before' cursor.");
    }
    request.before = input.before;
  }
  if (input.after !== undefined) {
    if (typeof input.after !== "string" || input.after.length === 0) {
      throw new Error("Invalid 'after' cursor.");
    }
    request.after = input.after;
  }
  if (input.around !== undefined) {
    if (typeof input.around !== "string" || input.around.length === 0) {
      throw new Error("Invalid 'around' cursor.");
    }
    request.around = input.around;
  }
  if (input.edge !== undefined) {
    if (input.edge !== "oldest" && input.edge !== "newest") {
      throw new Error("Invalid 'edge' value.");
    }
    request.edge = input.edge;
  }
  if (input.limit !== undefined) {
    if (typeof input.limit !== "number" || !Number.isFinite(input.limit) || input.limit < 1) {
      throw new Error("Invalid 'limit' value.");
    }
    request.limit = Math.floor(input.limit);
  }
  return request;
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

  ipcMain.handle("chats:getWindow", async (event, id: unknown, rawRequest?: unknown) => {
    const chatId = asString(id, "id");
    assertQuickChatConversationAccess(event, chatId);
    const request = parseChatWindowRequest(rawRequest);
    return readDesktopChatWindowForRenderer(chatId, request);
  });

  ipcMain.handle(
    "chats:search",
    async (event, id: unknown, rawQuery: unknown, rawOptions?: unknown) => {
      const chatId = asString(id, "id");
      assertQuickChatConversationAccess(event, chatId);
      if (typeof rawQuery !== "string") {
        throw new Error("Invalid 'query' value.");
      }
      let limit: number | undefined;
      if (rawOptions !== undefined && rawOptions !== null) {
        if (typeof rawOptions !== "object" || Array.isArray(rawOptions)) {
          throw new Error("Invalid search options.");
        }
        const rawLimit = (rawOptions as Record<string, unknown>).limit;
        if (rawLimit !== undefined) {
          if (typeof rawLimit !== "number" || !Number.isFinite(rawLimit) || rawLimit < 1) {
            throw new Error("Invalid search 'limit' value.");
          }
          limit = Math.floor(rawLimit);
        }
      }
      return searchDesktopChatForRenderer(chatId, rawQuery, limit);
    },
  );
}
