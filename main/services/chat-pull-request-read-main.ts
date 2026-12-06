import { chatPullRequestStore, chatPullRequestsDir } from "./chat-pull-request-store-main.js";
import {
  listChatPullRequests,
  readPullRequestDirectoryEntries,
  sidebarChatPullRequests,
} from "./chat-pull-request-read.js";

export async function listDesktopChatPullRequests(chatId: string) {
  const entries = await readPullRequestDirectoryEntries(chatPullRequestsDir());
  if (entries && entries.size === 0) {
    return { links: [] };
  }
  return listChatPullRequests(chatPullRequestStore, chatId);
}

export async function sidebarDesktopChatPullRequests(chatIds: readonly string[]) {
  if (chatIds.length === 0) return {};
  const entries = await readPullRequestDirectoryEntries(chatPullRequestsDir());
  return sidebarChatPullRequests(chatPullRequestStore, chatIds, entries);
}
