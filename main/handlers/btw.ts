import { createTrustedIpc } from "../platform.js";
import { singleArg } from "../trusted-ipc-core.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { btwService, configureBtwChatBusyCheck } from "../services/rpiv-btw/service.js";
import { llmClient } from "../services/llm-client.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { BTW_IPC_GROUP } from "./core-lazy-groups.js";

function string(value: unknown, label: string): string {
  if (typeof value !== "string" || !value) throw new Error(`Invalid ${label}.`);
  return value;
}

export function registerBtwHandlers(): void {
  configureBtwChatBusyCheck((chatId) => llmClient.isChatBusy(chatId));

  bindTrustedIpcGroup(BTW_IPC_GROUP, createTrustedIpc(), {
    "chats:btwStart": {
      decode: singleArg((input) => {
        if (!input || typeof input !== "object" || Array.isArray(input)) {
          throw new Error("Invalid side question request.");
        }
        const record = input as Record<string, unknown>;
        return { chatId: record.chatId, question: record.question };
      }),
      handle: (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Side questions require the active application document."),
        );
        return btwService.start(input.chatId, input.question, owner);
      },
    },
    "chats:btwCancel": {
      decode: singleArg((input) => {
        if (!input || typeof input !== "object" || Array.isArray(input)) return null;
        const record = input as Record<string, unknown>;
        return {
          chatId: string(record.chatId, "chat"),
          requestId: string(record.requestId, "side question"),
        };
      }),
      handle: (event, input) => {
        const owner = rendererDocumentOwner(
          event,
          () => new Error("Side questions require the active application document."),
        );
        if (!input) return false;
        return btwService.cancel(input.chatId, input.requestId, owner.documentId);
      },
    },
    "chats:btwClear": {
      decode: singleArg((input) => {
        if (!input || typeof input !== "object" || Array.isArray(input)) return null;
        const record = input as Record<string, unknown>;
        return { chatId: string(record.chatId, "chat") };
      }),
      handle: (event, input) => {
        rendererDocumentOwner(
          event,
          () => new Error("Side questions require the active application document."),
        );
        if (!input) return;
        btwService.clear(input.chatId);
      },
    },
  });
}
