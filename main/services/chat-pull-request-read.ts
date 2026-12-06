import * as fs from "node:fs/promises";
import {
  pullRequestRefKey,
  type ChatPullRequestListResult,
  type ChatSidebarPullRequests,
} from "../../renderer/shared/chat-pull-requests.js";
import type { ChatPullRequestStore } from "./chat-pull-request-store.js";
import { isDataStoreRecoveryFile } from "./data-store.js";
import {
  pullRequestViewFromLink,
  resolveCurrentPullRequest,
} from "./pull-request-current-resolver.js";

type PullRequestReadStore = Pick<ChatPullRequestStore, "list" | "listDismissed">;

function hasPersistedChatPullRequestFile(entries: ReadonlySet<string>, chatId: string): boolean {
  const filename = `${chatId}.json`;
  if (entries.has(filename)) return true;
  for (const entry of entries) {
    if (isDataStoreRecoveryFile(entry, filename)) return true;
  }
  return false;
}

/**
 * Lists filenames present inside the pull request store directory so callers
 * can skip reading non-existent per-chat stores. Returns `undefined` when an
 * unexpected filesystem error happens (fail-closed: read every store directly).
 */
export async function readPullRequestDirectoryEntries(
  dir: string,
): Promise<ReadonlySet<string> | undefined> {
  try {
    return new Set(await fs.readdir(dir));
  } catch (error) {
    return (error as NodeJS.ErrnoException | undefined)?.code === "ENOENT" ? new Set() : undefined;
  }
}

export async function listChatPullRequests(
  store: Pick<ChatPullRequestStore, "list">,
  chatId: string,
): Promise<ChatPullRequestListResult> {
  const links = await store.list(chatId);
  return {
    links: [...links].sort((a, b) => b.linkedAt - a.linkedAt).map(pullRequestViewFromLink),
  };
}

/**
 * Reads sidebar pull request badges + dismissed refs from local stores only.
 * Never imports Git or GitHub helpers; skips absent chats when `existingEntries` is known.
 */
export async function sidebarChatPullRequests(
  store: PullRequestReadStore,
  chatIds: readonly string[],
  existingEntries?: ReadonlySet<string>,
): Promise<Record<string, ChatSidebarPullRequests>> {
  const targetIds = existingEntries
    ? chatIds.filter((chatId) => hasPersistedChatPullRequestFile(existingEntries, chatId))
    : chatIds;
  if (targetIds.length === 0) return {};

  const entries = await Promise.all(
    targetIds.map(async (chatId) => {
      // A chat deleted while the sidebar asked has no store; it simply shows nothing.
      const [links, dismissed] = await Promise.all([
        store.list(chatId).catch(() => []),
        store.listDismissed(chatId).catch(() => []),
      ]);
      return [
        chatId,
        resolveCurrentPullRequest(links, {}).pullRequest,
        dismissed.map(pullRequestRefKey),
      ] as const;
    }),
  );
  const result: Record<string, ChatSidebarPullRequests> = {};
  for (const [chatId, pullRequest, dismissed] of entries) {
    if (pullRequest || dismissed.length > 0) {
      result[chatId] = { ...(pullRequest ? { pullRequest } : {}), dismissed };
    }
  }
  return result;
}
