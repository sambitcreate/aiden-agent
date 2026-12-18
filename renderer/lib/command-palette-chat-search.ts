import { parseChatDeepLink } from "../shared/deep-link";
import type { ChatMeta } from "./types";
import type { PaletteResult } from "./command-palette-results";
import { matchItem, type MatchRange } from "./text-match";

export interface ChatPaletteRow {
  chat: ChatMeta;
  workspaceName: string;
  result: PaletteResult;
}

const EXACT_ID_SCORE = 500;
const PREFIX_ID_SCORE = 180;
const MIN_ID_PREFIX_LENGTH = 4;

function chatIdScore(chatId: string, trimmedQuery: string): number {
  const lowerId = chatId.toLowerCase();
  const lowerQuery = trimmedQuery.toLowerCase();
  if (lowerId === lowerQuery) return EXACT_ID_SCORE;
  if (lowerQuery.length >= MIN_ID_PREFIX_LENGTH && lowerId.startsWith(lowerQuery))
    return PREFIX_ID_SCORE;
  return 0;
}

/**
 * Ranks cross-workspace chat rows for the Command Palette:
 * - Active-workspace chats rank ahead of other workspaces on equal match quality,
 *   then newest `updatedAt` first.
 * - Pasted `aiden://chat/<id>` links match the target chat ID immediately.
 * - Queries match chat title, workspace display name (via result keywords), and
 *   exact or 4+ character prefix chat ID without making dates searchable. ID
 *   prefixes rank below title matches so short queries don't surface random IDs.
 */
export function rankChatPaletteResults<T extends ChatPaletteRow>(
  items: readonly T[],
  query: string,
  activeWorkspaceId: string | undefined,
): Array<T & { ranges: MatchRange[] }> {
  const ordered = [...items].sort((left, right) => {
    const leftActive = left.chat.workspaceId === activeWorkspaceId ? 0 : 1;
    const rightActive = right.chat.workspaceId === activeWorkspaceId ? 0 : 1;
    if (leftActive !== rightActive) return leftActive - rightActive;
    return right.chat.updatedAt - left.chat.updatedAt;
  });

  const trimmed = query.trim();
  if (!trimmed) {
    return ordered.map((item) => ({ ...item, ranges: [] }));
  }

  const deepLink = parseChatDeepLink(trimmed);
  if (deepLink) {
    return ordered
      .filter((item) => item.chat.id === deepLink.chatId)
      .map((item) => ({ ...item, ranges: [] }));
  }

  const matched: Array<{ item: T; ranges: MatchRange[]; score: number; index: number }> = [];
  ordered.forEach((item, index) => {
    const textMatch = matchItem(item.result.title, item.result.keywords, trimmed);
    const idScore = chatIdScore(item.chat.id, trimmed);
    const score = Math.max(textMatch?.score ?? 0, idScore);
    if (score > 0) {
      matched.push({
        item,
        ranges: textMatch?.ranges ?? [],
        score,
        index,
      });
    }
  });

  matched.sort((left, right) => right.score - left.score || left.index - right.index);
  return matched.map(({ item, ranges }) => ({ ...item, ranges }));
}
