import { ipcMain } from "../platform.js";
import {
  isSafeChatPullRequestChatId,
  parseSidebarChatIds,
} from "../../renderer/shared/chat-pull-requests.js";
import {
  listDesktopChatPullRequests,
  sidebarDesktopChatPullRequests,
} from "../services/chat-pull-request-read-main.js";

function asChatId(value: unknown): string {
  if (!isSafeChatPullRequestChatId(value)) throw new Error("The chat identifier is invalid.");
  return value;
}

/**
 * Read-only pull request list and sidebar badge IPC handlers so initial sidebar
 * paint never pulls `git.ts` or the GitHub CLI runtime.
 */
export function registerPrListReadHandlers(): void {
  ipcMain.handle("pullRequests:list", async (_event, chatId: unknown) =>
    listDesktopChatPullRequests(asChatId(chatId)),
  );

  ipcMain.handle("pullRequests:sidebar", async (_event, chatIds: unknown) =>
    sidebarDesktopChatPullRequests(parseSidebarChatIds(chatIds)),
  );
}
