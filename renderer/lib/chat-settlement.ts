import type { Chat, ChatTurnSettlement } from "./types";
import { LOCAL_CHAT_MAX_WINDOW_MESSAGES } from "./chat-window";

export type ChatSettlementMergeResult =
  | { ok: true; chat: Chat }
  | {
      ok: false;
      reason: "missing_cache" | "chat_id_mismatch" | "count_mismatch" | "revision_mismatch";
    };

export interface ApplyChatTurnSettlementOptions {
  /** Maximum messages retained when appending into a windowed local chat cache entry. */
  maxMessages?: number;
}

function isWindowedChat(chat: Chat): boolean {
  return (
    chat.totalMessageCount !== undefined ||
    chat.windowHasOlder !== undefined ||
    chat.windowHasNewer !== undefined ||
    chat.windowStartIndex !== undefined ||
    chat.windowRevision !== undefined
  );
}

function mergeChatMeta(cached: Chat, settlement: ChatTurnSettlement): Chat {
  const { meta } = settlement;
  const nextSummaryRevision = settlement.summaryRevision;
  return {
    ...cached,
    title: meta.title,
    workspaceId: meta.workspaceId,
    botId: meta.botId,
    providerId: meta.providerId,
    model: meta.model,
    thinkingLevel: meta.thinkingLevel,
    lastAssistantAt: meta.lastAssistantAt,
    lastAssistantSequence: meta.lastAssistantSequence,
    lastAssistantMessageId: meta.lastAssistantMessageId,
    lastAssistantFailed: meta.lastAssistantFailed,
    forkedFrom: meta.forkedFrom,
    startedBy: meta.startedBy,
    owner: meta.owner,
    ephemeral: meta.ephemeral,
    designMode: meta.designMode,
    createdAt: meta.createdAt,
    updatedAt: meta.updatedAt,
    ...(nextSummaryRevision !== undefined ? { summaryRevision: nextSummaryRevision } : {}),
  };
}

/**
 * Applies a constant-size terminal `ChatTurnSettlement` delta onto a cached
 * `Chat` in O(1) extra work when message count and summary revision match.
 * Supports both full and windowed local chats (preserving open history views
 * when `windowHasNewer` is set and sliding the oldest edge when appending past
 * `maxMessages`). Returns `{ ok: false }` when the cache is missing or diverged
 * so the caller can resync via `chatsApi.getWindow` / `chatsApi.get`.
 */
export interface PendingSettlementResyncTarget {
  readonly chatId: string;
  readonly messageId?: string;
  readonly summaryRevision?: string;
  readonly messageCount: number;
}

/**
 * Returns true once an authoritative chat read contains the settled turn that
 * failed an optimistic delta merge + immediate resync, so retained live output
 * can safely clear without dropping visible content.
 */
export function chatIncludesSettlementTarget(
  chat: Chat | null | undefined,
  target: PendingSettlementResyncTarget | null | undefined,
): boolean {
  if (!chat || !target || chat.id !== target.chatId) return false;
  if (target.messageId && chat.messages.some((message) => message.id === target.messageId)) {
    return true;
  }
  if (target.summaryRevision && chat.summaryRevision === target.summaryRevision) {
    return true;
  }
  return (
    !target.messageId && (chat.totalMessageCount ?? chat.messages.length) >= target.messageCount
  );
}

export function applyChatTurnSettlement(
  cached: Chat | null | undefined,
  settlement: ChatTurnSettlement,
  options?: ApplyChatTurnSettlementOptions,
): ChatSettlementMergeResult {
  if (!cached) {
    return { ok: false, reason: "missing_cache" };
  }
  if (cached.id !== settlement.chatId) {
    return { ok: false, reason: "chat_id_mismatch" };
  }
  // Fail closed when either side lacks a summaryRevision (e.g. legacy rows):
  // message-count equality alone cannot detect same-length divergence.
  if (!cached.summaryRevision || !settlement.summaryRevision) {
    return { ok: false, reason: "revision_mismatch" };
  }

  const windowed = isWindowedChat(cached);
  const cachedTotalCount = cached.totalMessageCount ?? cached.messages.length;
  const nextWindowRevision = `${settlement.meta.updatedAt}:${settlement.messageCount}`;
  const incoming = settlement.message;

  if (incoming) {
    if (cached.windowHasNewer) {
      // User is scrolled back in history (newest tail evicted): advance
      // metadata/totals/revisions without mutating the loaded history slice.
      if (
        cachedTotalCount === settlement.messageCount &&
        cached.summaryRevision === settlement.summaryRevision
      ) {
        const merged = mergeChatMeta(cached, settlement);
        return {
          ok: true,
          chat: {
            ...merged,
            windowHasNewer: true,
            totalMessageCount: settlement.messageCount,
            windowRevision: nextWindowRevision,
          },
        };
      }
      if (cachedTotalCount + 1 !== settlement.messageCount) {
        return { ok: false, reason: "count_mismatch" };
      }
      if (
        !settlement.previousSummaryRevision ||
        cached.summaryRevision !== settlement.previousSummaryRevision ||
        settlement.summaryRevision === settlement.previousSummaryRevision
      ) {
        return { ok: false, reason: "revision_mismatch" };
      }
      const merged = mergeChatMeta(cached, settlement);
      return {
        ok: true,
        chat: {
          ...merged,
          windowHasNewer: true,
          totalMessageCount: settlement.messageCount,
          windowRevision: nextWindowRevision,
        },
      };
    }

    const lastCached = cached.messages[cached.messages.length - 1];
    // Idempotent replay: the settled message is already the last message in cache.
    if (lastCached?.id === incoming.id) {
      if (cachedTotalCount !== settlement.messageCount) {
        return { ok: false, reason: "count_mismatch" };
      }
      if (cached.summaryRevision !== settlement.summaryRevision) {
        return { ok: false, reason: "revision_mismatch" };
      }
      const merged = mergeChatMeta(cached, settlement);
      return {
        ok: true,
        chat: {
          ...merged,
          messages: [...cached.messages.slice(0, -1), incoming],
          ...(windowed
            ? {
                totalMessageCount: settlement.messageCount,
                windowRevision: nextWindowRevision,
              }
            : {}),
        },
      };
    }

    if (cachedTotalCount + 1 !== settlement.messageCount) {
      return { ok: false, reason: "count_mismatch" };
    }
    if (
      !settlement.previousSummaryRevision ||
      cached.summaryRevision !== settlement.previousSummaryRevision ||
      settlement.summaryRevision === settlement.previousSummaryRevision
    ) {
      return { ok: false, reason: "revision_mismatch" };
    }

    const merged = mergeChatMeta(cached, settlement);
    const combined = [...cached.messages, incoming];
    if (windowed) {
      const cap = Math.max(1, options?.maxMessages ?? LOCAL_CHAT_MAX_WINDOW_MESSAGES);
      const evictedOlderCount = Math.max(0, combined.length - cap);
      const messages = evictedOlderCount > 0 ? combined.slice(evictedOlderCount) : combined;
      const nextStartIndex =
        cached.windowStartIndex !== undefined
          ? cached.windowStartIndex + evictedOlderCount
          : Math.max(0, settlement.messageCount - messages.length);
      return {
        ok: true,
        chat: {
          ...merged,
          messages,
          windowHasOlder: evictedOlderCount > 0 || Boolean(cached.windowHasOlder),
          windowHasNewer: false,
          totalMessageCount: settlement.messageCount,
          windowStartIndex: nextStartIndex,
          windowRevision: nextWindowRevision,
        },
      };
    }
    return {
      ok: true,
      chat: {
        ...merged,
        messages: combined,
      },
    };
  }

  // No new assistant message was persisted; validate metadata-only settlement.
  if (cachedTotalCount !== settlement.messageCount) {
    return { ok: false, reason: "count_mismatch" };
  }
  const matchesPrevious =
    Boolean(settlement.previousSummaryRevision) &&
    cached.summaryRevision === settlement.previousSummaryRevision;
  const matchesIdempotentCurrent = cached.summaryRevision === settlement.summaryRevision;
  if (!matchesPrevious && !matchesIdempotentCurrent) {
    return { ok: false, reason: "revision_mismatch" };
  }
  const merged = mergeChatMeta(cached, settlement);
  return {
    ok: true,
    chat: windowed
      ? {
          ...merged,
          totalMessageCount: settlement.messageCount,
          windowRevision: nextWindowRevision,
        }
      : merged,
  };
}
