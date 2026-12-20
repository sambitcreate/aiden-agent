// The Bot's Profile → Permissions → Start chats in workspaces (docs/bots-start-chats.md).

import { createTrustedIpc } from "../platform.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { botStore } from "../services/bot-store.js";
import { parseBotId } from "./bot-params.js";
import { botChatPlaces, botChatPlacesView } from "../services/bot-workspace-chats/places-main.js";
import { parseBotChatPlaces } from "../../renderer/shared/bot-workspace-chats.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { singleArg } from "../trusted-ipc-core.js";
import { BOT_WORKSPACE_CHAT_IPC_GROUP } from "./bot-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

const CHAT_ID = /^[A-Za-z0-9._-]{1,128}$/u;

async function startedChats() {
  return import("../services/chat-orchestration/child-chats-main.js");
}

async function existingBot(botId: string): Promise<string> {
  if (!(await botStore.get(botId))) throw new Error("This Bot is no longer available.");
  return botId;
}

function decodeSetChatPlaces(input: unknown): { botId: string; places: unknown[] } {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error("Invalid request.");
  const record = input as Record<string, unknown>;
  const botId = parseBotId(record.botId);
  if (!Array.isArray(record.places)) throw new Error("Invalid workspaces.");
  return { botId, places: record.places };
}

function decodeStopStartedChat(input: unknown): { botId: string; chatId: string } {
  if (!input || typeof input !== "object" || Array.isArray(input))
    throw new Error("Invalid request.");
  const record = input as Record<string, unknown>;
  const botId = parseBotId(record.botId);
  if (typeof record.chatId !== "string" || !CHAT_ID.test(record.chatId))
    throw new Error("Invalid chat.");
  return { botId, chatId: record.chatId };
}

export function registerBotWorkspaceChatsHandlers(): void {
  const registrar = createTrustedIpc();

  bindTrustedIpcGroup(BOT_WORKSPACE_CHAT_IPC_GROUP, registrar, {
    "bots:chatPlaces": {
      decode: singleArg(parseBotId),
      handle: async (_event, botId) => botChatPlacesView(await existingBot(botId)),
    },
    "bots:setChatPlaces": {
      decode: singleArg(decodeSetChatPlaces),
      handle: async (event, { botId, places }) => {
        rendererDocumentOwner(
          event,
          () =>
            new Error(
              "Changing where a Bot may start chats requires the active application document.",
            ),
        );
        const existingId = await existingBot(botId);
        // Only project workspaces that exist now are kept; the view leaves out the rest.
        const view = await botChatPlacesView(existingId);
        const known = new Set(
          [...view.places, ...view.available].map((place) => place.workspaceId),
        );
        await botChatPlaces.set(
          existingId,
          parseBotChatPlaces(places).filter((place) => known.has(place.workspaceId)),
        );
        return botChatPlacesView(existingId);
      },
    },
    // The chats it started, with Open and Stop in the same dialog.
    "bots:startedChats": {
      decode: singleArg(parseBotId),
      handle: async (_event, botId) => {
        const id = await existingBot(botId);
        if (!hostPlatformCapabilities().childChats) return [];
        return (await startedChats()).botStartedChats(id);
      },
    },
    "bots:stopStartedChat": {
      decode: singleArg(decodeStopStartedChat),
      handle: async (event, { botId, chatId }) => {
        rendererDocumentOwner(
          event,
          () =>
            new Error("Stopping a chat a Bot started requires the active application document."),
        );
        return (await startedChats()).stopBotStartedChat(botId, chatId);
      },
    },
  });
}
