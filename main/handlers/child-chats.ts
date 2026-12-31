// The desktop's view of the chats a lead chat started (Phase 5, D7): the
// "3 chats working" chip lists them and can stop one or all.

import { createTrustedIpc } from "../platform.js";
import { singleArg } from "../trusted-ipc-core.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import {
  childChats,
  childChatsChanged,
  leadChatStopped,
} from "../services/chat-orchestration/child-chats-main.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { CHILD_CHAT_IPC_GROUP } from "./core-lazy-groups.js";

function chatId(value: unknown, label = "chat"): string {
  if (typeof value !== "string" || !/^[A-Za-z0-9._-]{1,128}$/u.test(value))
    throw new Error(`Invalid ${label}.`);
  return value;
}

function record(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid request.");
  return value as Record<string, unknown>;
}

export function registerChildChatsHandlers(): void {
  bindTrustedIpcGroup(CHILD_CHAT_IPC_GROUP, createTrustedIpc(), {
    "chats:childChats": {
      decode: singleArg((value) => chatId(value)),
      handle: async (_event, lead) => {
        if (!hostPlatformCapabilities().childChats) return [];
        return childChats.list(lead);
      },
    },
    "chats:childChatsStop": {
      decode: singleArg((input) => {
        const value = record(input);
        return { leadChatId: chatId(value.leadChatId), chatId: chatId(value.chatId) };
      }),
      handle: async (event, input) => {
        rendererDocumentOwner(
          event,
          () => new Error("Stopping a started chat requires the active application document."),
        );
        const outcome = await childChats.stop(input.leadChatId, input.chatId);
        childChatsChanged(input.leadChatId);
        return outcome;
      },
    },
    "chats:childChatsStopAll": {
      decode: singleArg((input) => ({ leadChatId: chatId(record(input).leadChatId) })),
      handle: async (event, input) => {
        rendererDocumentOwner(
          event,
          () => new Error("Stopping started chats requires the active application document."),
        );
        // Like the person's Stop in the lead: endings stop waking it until they send there.
        await leadChatStopped(input.leadChatId);
        childChatsChanged(input.leadChatId);
      },
    },
  });
}
