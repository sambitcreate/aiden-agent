// Read-only chat IPC handlers for initial sidebar & chat-pane paint.

import type { ChatWindowRequest } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { chatActivityRegistry } from "../services/chat-activity.js";
import {
  listRegularDesktopChats,
  readDesktopChatForRenderer,
  readDesktopChatWindowForRenderer,
  searchDesktopChatForRenderer,
} from "../services/chat-read-main.js";
import { chatReadMarkers } from "../services/chat-read-markers-main.js";
import { chatTriage } from "../services/chat-triage-main.js";
import { MAX_CHAT_SEARCH_QUERY_CHARS } from "../services/visible-chat-projection.js";
import { asString } from "../shared/guards.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { CHAT_READ_IPC_GROUP } from "./core-lazy-groups.js";

const CHAT_SEARCH_RATE_WINDOW_MS = 1_000;
const CHAT_SEARCH_RATE_LIMIT_PER_WINDOW = 30;
const searchTimestampsBySender = new Map<number, number[]>();

function assertChatSearchRateLimit(senderId: number): void {
  const now = Date.now();
  const cutoff = now - CHAT_SEARCH_RATE_WINDOW_MS;
  const existing = searchTimestampsBySender.get(senderId);
  const recent = existing ? existing.filter((ts) => ts > cutoff) : [];
  if (recent.length >= CHAT_SEARCH_RATE_LIMIT_PER_WINDOW) {
    searchTimestampsBySender.set(senderId, recent);
    throw new Error("Too many search requests. Please pause briefly and try again.");
  }
  recent.push(now);
  searchTimestampsBySender.set(senderId, recent);
  if (searchTimestampsBySender.size > 64) {
    for (const [id, timestamps] of searchTimestampsBySender) {
      if (timestamps.length === 0 || timestamps[timestamps.length - 1]! <= cutoff) {
        searchTimestampsBySender.delete(id);
      }
    }
  }
}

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
  bindTrustedIpcGroup(CHAT_READ_IPC_GROUP, createTrustedIpc(), {
    "chats:activitySnapshot": {
      decode: noArgs,
      handle: () => chatActivityRegistry.snapshot(),
    },
    "chats:readMarkers": {
      decode: noArgs,
      handle: () => chatReadMarkers.snapshot(),
    },
    "chats:triage": {
      decode: noArgs,
      handle: () => chatTriage.snapshot(),
    },
    "chats:list": {
      decode: singleArg((workspaceId) =>
        typeof workspaceId === "string" && workspaceId ? workspaceId : undefined,
      ),
      handle: async (_event, workspaceId) => listRegularDesktopChats(workspaceId),
    },
    "chats:get": {
      decode: singleArg((id) => asString(id, "id")),
      handle: async (event, chatId) => {
        assertQuickChatConversationAccess(event, chatId);
        return readDesktopChatForRenderer(chatId);
      },
    },
    "chats:getWindow": {
      decode: tupleArgs((id) => asString(id, "id"), parseChatWindowRequest),
      handle: async (event, chatId, request) => {
        assertQuickChatConversationAccess(event, chatId);
        return readDesktopChatWindowForRenderer(chatId, request);
      },
    },
    "chats:search": {
      decode: tripleArgs(
        (id) => asString(id, "id"),
        (rawQuery) => {
          if (typeof rawQuery !== "string") {
            throw new Error("Invalid 'query' value.");
          }
          if (rawQuery.length > MAX_CHAT_SEARCH_QUERY_CHARS) {
            throw new Error("Search query is too long.");
          }
          return rawQuery;
        },
        (rawOptions) => {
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
          return limit;
        },
      ),
      handle: async (event, chatId, query, limit) => {
        assertQuickChatConversationAccess(event, chatId);
        assertChatSearchRateLimit(event.sender?.id ?? 0);
        return searchDesktopChatForRenderer(chatId, query, limit);
      },
    },
  });
}
