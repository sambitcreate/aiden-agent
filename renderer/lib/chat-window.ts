// Sliding window state and opposite-end eviction helpers for local desktop chats.

import type { Chat, ChatMessage } from "./types";
import { DEFAULT_WINDOW_LIMIT } from "./hosts/remote-host-adapter";

/** Default page size for local windowed transcript IPC reads (matches remote window limit). */
export const LOCAL_CHAT_WINDOW_PAGE_SIZE = DEFAULT_WINDOW_LIMIT;

/** Maximum number of messages retained in an active local chat sliding window (3 pages). */
export const LOCAL_CHAT_MAX_WINDOW_MESSAGES = LOCAL_CHAT_WINDOW_PAGE_SIZE * 3;

/** Short GC time for inactive local chat query cache entries (60 seconds). */
export const LOCAL_CHAT_INACTIVE_GC_TIME_MS = 60_000;

/** One windowed page merged into a cached local Chat. */
export interface LocalChatWindowPage {
  chat: Chat;
  hasOlder: boolean;
  hasNewer: boolean;
  totalMessageCount: number;
  windowStartIndex?: number;
  revision: string;
  /** False when the requested cursor ID was not found in the persisted transcript. */
  cursorFound?: boolean;
}

export interface MergeOlderLocalWindowOptions {
  maxMessages?: number;
  /** Leading edge ID that `before` targeted; merge is rejected if the window moved. */
  expectedBeforeId?: string;
  /** Revision cached when the request started; merge is rejected if the window changed. */
  expectedRevision?: string;
}

export interface MergeNewerLocalWindowOptions {
  maxMessages?: number;
  /** Trailing edge ID that `after` targeted; merge is rejected if the window moved. */
  expectedAfterId?: string;
  /** Revision cached when the request started; merge is rejected if the window changed. */
  expectedRevision?: string;
}

interface ParsedWindowRevision {
  updatedAt: number;
  totalMessageCount: number;
}

function parseWindowRevision(revision: string | undefined): ParsedWindowRevision | null {
  if (!revision) return null;
  const match = /^(\d+):(\d+)$/u.exec(revision);
  if (!match) return null;
  const updatedAt = Number(match[1]);
  const totalMessageCount = Number(match[2]);
  if (!Number.isSafeInteger(updatedAt) || !Number.isSafeInteger(totalMessageCount)) return null;
  return { updatedAt, totalMessageCount };
}

function revisionAllowsPageMerge(
  currentRevision: string | undefined,
  pageRevision: string,
): { allowed: boolean; newerMessagesOnDisk: boolean } {
  if (!currentRevision || currentRevision === pageRevision) {
    return { allowed: true, newerMessagesOnDisk: false };
  }
  const currentParsed = parseWindowRevision(currentRevision);
  const pageParsed = parseWindowRevision(pageRevision);
  if (!currentParsed || !pageParsed) {
    // Opaque revisions require an exact match to splice.
    return { allowed: false, newerMessagesOnDisk: false };
  }
  if (
    pageParsed.updatedAt < currentParsed.updatedAt ||
    pageParsed.totalMessageCount < currentParsed.totalMessageCount
  ) {
    return { allowed: false, newerMessagesOnDisk: false };
  }
  return {
    allowed: true,
    newerMessagesOnDisk: pageParsed.totalMessageCount > currentParsed.totalMessageCount,
  };
}

/**
 * Prepends an older page read with `before = current.messages[0].id`.
 * Rejects stale/mismatched pages when the cursor was not found, the leading edge
 * changed, or the revision regressed. When the combined window exceeds
 * `maxMessages`, evicts messages from the newest (bottom) end and sets
 * `windowHasNewer = true`.
 */
export function mergeOlderLocalWindow(
  current: Chat,
  page: LocalChatWindowPage,
  options: number | MergeOlderLocalWindowOptions = LOCAL_CHAT_MAX_WINDOW_MESSAGES,
): Chat {
  const opts: MergeOlderLocalWindowOptions =
    typeof options === "number" ? { maxMessages: options } : options;
  if (page.cursorFound === false) return current;
  if (opts.expectedBeforeId !== undefined && current.messages[0]?.id !== opts.expectedBeforeId) {
    return current;
  }
  if (
    opts.expectedRevision !== undefined &&
    current.windowRevision !== undefined &&
    current.windowRevision !== opts.expectedRevision
  ) {
    return current;
  }
  const revCheck = revisionAllowsPageMerge(current.windowRevision, page.revision);
  if (!revCheck.allowed) return current;

  const known = new Set(current.messages.map((message) => message.id));
  const older = page.chat.messages.filter((message) => !known.has(message.id));
  const combined: ChatMessage[] = [...older, ...current.messages];
  const cap = Math.max(1, opts.maxMessages ?? LOCAL_CHAT_MAX_WINDOW_MESSAGES);
  const evictedNewer = combined.length > cap;
  const messages = evictedNewer ? combined.slice(0, cap) : combined;
  const nextStartIndex =
    page.windowStartIndex !== undefined
      ? page.windowStartIndex
      : current.windowStartIndex !== undefined
        ? Math.max(0, current.windowStartIndex - older.length)
        : undefined;
  return {
    ...current,
    ...page.chat,
    messages,
    windowHasOlder: page.hasOlder,
    windowHasNewer:
      evictedNewer || revCheck.newerMessagesOnDisk ? true : Boolean(current.windowHasNewer),
    totalMessageCount: page.totalMessageCount,
    ...(nextStartIndex !== undefined ? { windowStartIndex: nextStartIndex } : {}),
    windowRevision: page.revision,
    windowCursorFound: true,
  };
}

/**
 * Appends a newer page read with `after = current.messages[last].id`.
 * Rejects stale/mismatched pages when the cursor was not found, the trailing edge
 * changed, or the revision regressed. When the combined window exceeds
 * `maxMessages`, evicts messages from the oldest (top) end and sets
 * `windowHasOlder = true`.
 */
export function mergeNewerLocalWindow(
  current: Chat,
  page: LocalChatWindowPage,
  options: number | MergeNewerLocalWindowOptions = LOCAL_CHAT_MAX_WINDOW_MESSAGES,
): Chat {
  const opts: MergeNewerLocalWindowOptions =
    typeof options === "number" ? { maxMessages: options } : options;
  if (page.cursorFound === false) return current;
  if (
    opts.expectedAfterId !== undefined &&
    current.messages[current.messages.length - 1]?.id !== opts.expectedAfterId
  ) {
    return current;
  }
  if (
    opts.expectedRevision !== undefined &&
    current.windowRevision !== undefined &&
    current.windowRevision !== opts.expectedRevision
  ) {
    return current;
  }
  const revCheck = revisionAllowsPageMerge(current.windowRevision, page.revision);
  if (!revCheck.allowed) return current;

  const known = new Set(current.messages.map((message) => message.id));
  const newer = page.chat.messages.filter((message) => !known.has(message.id));
  const combined: ChatMessage[] = [...current.messages, ...newer];
  const cap = Math.max(1, opts.maxMessages ?? LOCAL_CHAT_MAX_WINDOW_MESSAGES);
  const evictedOlderCount = Math.max(0, combined.length - cap);
  const evictedOlder = evictedOlderCount > 0;
  const messages = evictedOlder ? combined.slice(evictedOlderCount) : combined;
  const nextStartIndex =
    current.windowStartIndex !== undefined
      ? current.windowStartIndex + evictedOlderCount
      : page.windowStartIndex !== undefined
        ? Math.max(0, page.windowStartIndex - (messages.length - newer.length))
        : undefined;
  return {
    ...current,
    ...page.chat,
    messages,
    windowHasOlder: evictedOlder ? true : Boolean(current.windowHasOlder),
    windowHasNewer: page.hasNewer,
    totalMessageCount: page.totalMessageCount,
    ...(nextStartIndex !== undefined ? { windowStartIndex: nextStartIndex } : {}),
    windowRevision: page.revision,
    windowCursorFound: true,
  };
}

/**
 * Replaces the active window with a freshly fetched edge or around-cursor page
 * (used for `Home` jump, `End` jump, and search jumps to unloaded matches).
 */
export function replaceLocalWindow(page: LocalChatWindowPage): Chat {
  return {
    ...page.chat,
    windowHasOlder: page.hasOlder,
    windowHasNewer: page.hasNewer,
    totalMessageCount: page.totalMessageCount,
    ...(page.windowStartIndex !== undefined ? { windowStartIndex: page.windowStartIndex } : {}),
    windowRevision: page.revision,
    windowCursorFound: page.cursorFound ?? true,
  };
}

/**
 * Reconciles a newest-edge window refresh (from `chats:settled`, detached
 * settlement, or observed-run catch-up) with an active paged window so
 * background refreshes never collapse the user's scrolled history back to 50
 * messages or yank their viewport out of older history.
 */
export function mergeRefreshedLocalWindow(
  current: Chat | null | undefined,
  incoming: Chat | null,
  options?: { preserveActiveWindow?: boolean; maxMessages?: number },
): Chat | null {
  if (!incoming) return null;
  if (!current || current.id !== incoming.id || !options?.preserveActiveWindow) {
    return incoming;
  }
  const incomingTotal = incoming.totalMessageCount ?? incoming.messages.length;
  const incomingRevision = incoming.windowRevision ?? `${incoming.updatedAt}:${incomingTotal}`;

  // User is scrolled back in history (newest messages were evicted): keep their
  // loaded window untouched and update metadata/totals/revision only.
  if (current.windowHasNewer) {
    return {
      ...current,
      ...incoming,
      messages: current.messages,
      windowHasOlder: current.windowHasOlder,
      windowHasNewer: true,
      ...(current.windowStartIndex !== undefined
        ? { windowStartIndex: current.windowStartIndex }
        : {}),
      totalMessageCount: incomingTotal,
      windowRevision: incomingRevision,
    };
  }

  // User paged upward while still connected to the newest tail (> 1 page loaded).
  if (current.messages.length > incoming.messages.length && incoming.messages.length > 0) {
    const firstIncomingId = incoming.messages[0]!.id;
    const overlapIdx = current.messages.findIndex((message) => message.id === firstIncomingId);
    if (overlapIdx >= 0) {
      const cap = Math.max(1, options.maxMessages ?? LOCAL_CHAT_MAX_WINDOW_MESSAGES);
      const combined = [...current.messages.slice(0, overlapIdx), ...incoming.messages];
      const evictedOlderCount = Math.max(0, combined.length - cap);
      const messages = evictedOlderCount > 0 ? combined.slice(evictedOlderCount) : combined;
      const incomingStart =
        incoming.windowStartIndex ?? Math.max(0, incomingTotal - incoming.messages.length);
      const nextStartIndex = Math.max(0, incomingStart - (overlapIdx - evictedOlderCount));
      return {
        ...current,
        ...incoming,
        messages,
        windowHasOlder: evictedOlderCount > 0 || nextStartIndex > 0,
        windowHasNewer: Boolean(incoming.windowHasNewer),
        totalMessageCount: incomingTotal,
        windowStartIndex: nextStartIndex,
        windowRevision: incomingRevision,
      };
    }
    const currentTotal = current.totalMessageCount ?? current.messages.length;
    if (incomingTotal > currentTotal) {
      // More than one page of new messages arrived while scrolled up; keep the
      // user's current view and mark newer pages available below.
      return {
        ...current,
        ...incoming,
        messages: current.messages,
        windowHasOlder: current.windowHasOlder,
        windowHasNewer: true,
        ...(current.windowStartIndex !== undefined
          ? { windowStartIndex: current.windowStartIndex }
          : {}),
        totalMessageCount: incomingTotal,
        windowRevision: incomingRevision,
      };
    }
  }

  return incoming;
}

/**
 * Installs a full mutated chat snapshot (from `appendMessage`, `createWithFirstMessage`,
 * or generation `onDone`/`onError`) into the windowed query cache without
 * jumping a 1-page window straight to the 150-message eviction cap or clobbering
 * an open history view (`windowHasNewer`).
 */
export function mergeSettledLocalChatSnapshot(
  current: Chat | null | undefined,
  updated: Chat,
  options?: {
    preserveHistoryWindow?: boolean;
    maxMessages?: number;
    pageSize?: number;
  },
): Chat {
  const total = updated.messages.length;
  const revision = `${updated.updatedAt}:${total}`;
  const pageSize = Math.max(1, options?.pageSize ?? LOCAL_CHAT_WINDOW_PAGE_SIZE);
  const maxMessages = Math.max(pageSize, options?.maxMessages ?? LOCAL_CHAT_MAX_WINDOW_MESSAGES);

  if (
    options?.preserveHistoryWindow &&
    current &&
    current.id === updated.id &&
    current.windowHasNewer
  ) {
    return {
      ...current,
      ...updated,
      messages: current.messages,
      windowHasOlder: current.windowHasOlder,
      windowHasNewer: true,
      ...(current.windowStartIndex !== undefined
        ? { windowStartIndex: current.windowStartIndex }
        : {}),
      totalMessageCount: total,
      windowRevision: revision,
    };
  }

  // Keep the user's current top message anchored (clamped to `maxMessages`)
  // rather than expanding a 50-message window straight to the 150-message cap.
  let startIndex = Math.max(0, total - pageSize);
  if (
    current &&
    current.id === updated.id &&
    !current.windowHasNewer &&
    current.messages.length > 0
  ) {
    const firstId = current.messages[0]!.id;
    const existingStart = updated.messages.findIndex((message) => message.id === firstId);
    if (existingStart >= 0) {
      startIndex = Math.max(existingStart, total - maxMessages);
    } else {
      const desiredLimit = Math.min(maxMessages, Math.max(pageSize, current.messages.length + 1));
      startIndex = Math.max(0, total - desiredLimit);
    }
  }
  const messages = startIndex > 0 ? updated.messages.slice(startIndex) : updated.messages;
  return {
    ...updated,
    messages,
    windowHasOlder: startIndex > 0,
    windowHasNewer: false,
    totalMessageCount: total,
    windowStartIndex: startIndex,
    windowRevision: revision,
  };
}

/**
 * Trims an inactive (or freshly updated full) local chat snapshot to at most
 * the newest `tailLimit` messages so background chats stay bounded in memory.
 */
export function trimChatToTailWindow(
  chat: Chat | null | undefined,
  tailLimit = LOCAL_CHAT_WINDOW_PAGE_SIZE,
): Chat | null | undefined {
  if (!chat) return chat;
  const cap = Math.max(1, tailLimit);
  if (chat.messages.length <= cap) return chat;
  const total = Math.max(chat.totalMessageCount ?? 0, chat.messages.length);
  const trimmedCount = chat.messages.length - cap;
  return {
    ...chat,
    messages: chat.messages.slice(trimmedCount),
    windowHasOlder: true,
    totalMessageCount: total,
    ...(chat.windowStartIndex !== undefined
      ? { windowStartIndex: chat.windowStartIndex + trimmedCount }
      : { windowStartIndex: Math.max(0, total - cap) }),
  };
}
