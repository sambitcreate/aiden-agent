import type { Chat, ChatTurnSettlement } from "./types";

export type ChatSettlementMergeResult =
  | { ok: true; chat: Chat }
  | {
      ok: false;
      reason: "missing_cache" | "chat_id_mismatch" | "count_mismatch" | "revision_mismatch";
    };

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
 * Returns `{ ok: false }` when the cache is missing or diverged so the caller
 * can resync via `chatsApi.get`.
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
  return !target.messageId && chat.messages.length >= target.messageCount;
}

export function applyChatTurnSettlement(
  cached: Chat | null | undefined,
  settlement: ChatTurnSettlement,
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

  const incoming = settlement.message;
  if (incoming) {
    const lastCached = cached.messages[cached.messages.length - 1];
    // Idempotent replay: the settled message is already the last message in cache.
    if (lastCached?.id === incoming.id) {
      if (cached.messages.length !== settlement.messageCount) {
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
        },
      };
    }

    if (cached.messages.length + 1 !== settlement.messageCount) {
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
        messages: [...cached.messages, incoming],
      },
    };
  }

  // No new assistant message was persisted; validate metadata-only settlement.
  if (cached.messages.length !== settlement.messageCount) {
    return { ok: false, reason: "count_mismatch" };
  }
  const matchesPrevious =
    Boolean(settlement.previousSummaryRevision) &&
    cached.summaryRevision === settlement.previousSummaryRevision;
  const matchesIdempotentCurrent = cached.summaryRevision === settlement.summaryRevision;
  if (!matchesPrevious && !matchesIdempotentCurrent) {
    return { ok: false, reason: "revision_mismatch" };
  }
  return { ok: true, chat: mergeChatMeta(cached, settlement) };
}
