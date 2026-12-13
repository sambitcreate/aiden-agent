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
  revision: string;
}

/**
 * Prepends an older page read with `before = current.messages[0].id`.
 * When the combined window exceeds `maxMessages`, evicts messages from the
 * newest (bottom) end and sets `windowHasNewer = true`.
 */
export function mergeOlderLocalWindow(
  current: Chat,
  page: LocalChatWindowPage,
  maxMessages = LOCAL_CHAT_MAX_WINDOW_MESSAGES,
): Chat {
  const known = new Set(current.messages.map((message) => message.id));
  const older = page.chat.messages.filter((message) => !known.has(message.id));
  const combined: ChatMessage[] = [...older, ...current.messages];
  const cap = Math.max(1, maxMessages);
  const evictedNewer = combined.length > cap;
  const messages = evictedNewer ? combined.slice(0, cap) : combined;
  return {
    ...current,
    ...page.chat,
    messages,
    windowHasOlder: page.hasOlder,
    windowHasNewer: evictedNewer ? true : Boolean(current.windowHasNewer),
    totalMessageCount: page.totalMessageCount,
    windowRevision: page.revision,
  };
}

/**
 * Appends a newer page read with `after = current.messages[last].id`.
 * When the combined window exceeds `maxMessages`, evicts messages from the
 * oldest (top) end and sets `windowHasOlder = true`.
 */
export function mergeNewerLocalWindow(
  current: Chat,
  page: LocalChatWindowPage,
  maxMessages = LOCAL_CHAT_MAX_WINDOW_MESSAGES,
): Chat {
  const known = new Set(current.messages.map((message) => message.id));
  const newer = page.chat.messages.filter((message) => !known.has(message.id));
  const combined: ChatMessage[] = [...current.messages, ...newer];
  const cap = Math.max(1, maxMessages);
  const evictedOlder = combined.length > cap;
  const messages = evictedOlder ? combined.slice(combined.length - cap) : combined;
  return {
    ...current,
    ...page.chat,
    messages,
    windowHasOlder: evictedOlder ? true : Boolean(current.windowHasOlder),
    windowHasNewer: page.hasNewer,
    totalMessageCount: page.totalMessageCount,
    windowRevision: page.revision,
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
    windowRevision: page.revision,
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
  return {
    ...chat,
    messages: chat.messages.slice(chat.messages.length - cap),
    windowHasOlder: true,
    totalMessageCount: total,
  };
}
