import { createTrustedIpc } from "../platform.js";
import {
  isSafeChatPullRequestChatId,
  parseSidebarChatIds,
} from "../../renderer/shared/chat-pull-requests.js";
import {
  listDesktopChatPullRequests,
  sidebarDesktopChatPullRequests,
} from "../services/chat-pull-request-read-main.js";
import { singleArg } from "../trusted-ipc-core.js";
import { PR_LIST_READ_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

function asChatId(value: unknown): string {
  if (!isSafeChatPullRequestChatId(value)) throw new Error("The chat identifier is invalid.");
  return value;
}

/**
 * Read-only pull request list and sidebar badge IPC handlers so initial sidebar
 * paint never pulls `git.ts` or the GitHub CLI runtime.
 */
export function registerPrListReadHandlers(): void {
  bindTrustedIpcGroup(PR_LIST_READ_IPC_GROUP, createTrustedIpc(), {
    "pullRequests:list": {
      decode: singleArg(asChatId),
      handle: async (_event, chatId) => listDesktopChatPullRequests(chatId),
    },
    "pullRequests:sidebar": {
      decode: singleArg(parseSidebarChatIds),
      handle: async (_event, chatIds) => sidebarDesktopChatPullRequests(chatIds),
    },
  });
}
