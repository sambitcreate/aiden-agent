// On-demand local chat window paging, opposite-end eviction, and jump helpers.
// Dynamically imported by ChatPane when the user pages through history, jumps
// to oldest/newest, or jumps to an unloaded search match so the paging logic
// stays out of the main window's initial JS bundle.

import type { QueryClient } from "@tanstack/react-query";
import { LOCAL_CHAT_MAX_WINDOW_MESSAGES, LOCAL_CHAT_WINDOW_PAGE_SIZE } from "./chat-window";
import { chatsApi } from "./ipc";
import { queryKeys } from "./queries";
import type { Chat, ChatMessage } from "./types";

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

export interface LocalWindowPagingContext {
  qc: QueryClient;
  chatIdRef: { current: string };
  windowLoadInFlightRef: { current: string | null };
  windowEpochRef: { current: number };
  windowRequestSeqRef: { current: number };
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

function toLocalChatWindowPage(page: Chat): LocalChatWindowPage {
  return {
    chat: page,
    hasOlder: Boolean(page.windowHasOlder),
    hasNewer: Boolean(page.windowHasNewer),
    totalMessageCount: page.totalMessageCount ?? page.messages.length,
    windowStartIndex: page.windowStartIndex,
    revision: page.windowRevision ?? `${page.updatedAt}:${page.messages.length}`,
    cursorFound: page.windowCursorFound,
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

export async function jumpToNewestLocalWindow(ctx: LocalWindowPagingContext): Promise<void> {
  const activeChatId = ctx.chatIdRef.current;
  const epoch = ++ctx.windowEpochRef.current;
  const seq = ++ctx.windowRequestSeqRef.current;
  const token = `newest:${activeChatId}:${seq}`;
  ctx.windowLoadInFlightRef.current = token;
  try {
    const page = await chatsApi.getWindow(activeChatId, {
      edge: "newest",
      limit: LOCAL_CHAT_WINDOW_PAGE_SIZE,
    });
    if (
      !page ||
      ctx.chatIdRef.current !== activeChatId ||
      ctx.windowEpochRef.current !== epoch ||
      ctx.windowRequestSeqRef.current !== seq
    ) {
      return;
    }
    ctx.qc.setQueryData<Chat | null>(
      queryKeys.chat(activeChatId),
      replaceLocalWindow(toLocalChatWindowPage(page)),
    );
  } catch {
    // Ignore transient read errors; the current window stays intact.
  } finally {
    if (ctx.windowLoadInFlightRef.current === token) {
      ctx.windowLoadInFlightRef.current = null;
    }
  }
}

export async function loadOlderLocalWindow(
  ctx: LocalWindowPagingContext,
  pendingToken?: string,
): Promise<void> {
  if (ctx.windowLoadInFlightRef.current && ctx.windowLoadInFlightRef.current !== pendingToken) {
    return;
  }
  const activeChatId = ctx.chatIdRef.current;
  const cached = ctx.qc.getQueryData<Chat | null>(queryKeys.chat(activeChatId));
  if (!cached || !cached.windowHasOlder || cached.messages.length === 0) {
    if (pendingToken && ctx.windowLoadInFlightRef.current === pendingToken) {
      ctx.windowLoadInFlightRef.current = null;
    }
    return;
  }
  const firstId = cached.messages[0]!.id;
  const expectedRevision = cached.windowRevision;
  const epoch = ctx.windowEpochRef.current;
  const seq = ++ctx.windowRequestSeqRef.current;
  const token = `older:${activeChatId}:${firstId}:${seq}`;
  ctx.windowLoadInFlightRef.current = token;
  try {
    const page = await chatsApi.getWindow(activeChatId, {
      before: firstId,
      limit: LOCAL_CHAT_WINDOW_PAGE_SIZE,
    });
    if (!page || ctx.chatIdRef.current !== activeChatId || ctx.windowEpochRef.current !== epoch) {
      return;
    }
    if (page.windowCursorFound === false) {
      // Cursor disappeared on disk (e.g. rewritten/compacted); resync to newest
      // instead of silently disabling paging.
      void jumpToNewestLocalWindow(ctx);
      return;
    }
    ctx.qc.setQueryData<Chat | null>(queryKeys.chat(activeChatId), (current) =>
      current
        ? mergeOlderLocalWindow(current, toLocalChatWindowPage(page), {
            maxMessages: LOCAL_CHAT_MAX_WINDOW_MESSAGES,
            expectedBeforeId: firstId,
            expectedRevision,
          })
        : page,
    );
  } catch {
    // Ignore transient read errors; the current window stays intact.
  } finally {
    if (ctx.windowLoadInFlightRef.current === token) {
      ctx.windowLoadInFlightRef.current = null;
    }
  }
}

export async function loadNewerLocalWindow(
  ctx: LocalWindowPagingContext,
  pendingToken?: string,
): Promise<void> {
  if (ctx.windowLoadInFlightRef.current && ctx.windowLoadInFlightRef.current !== pendingToken) {
    return;
  }
  const activeChatId = ctx.chatIdRef.current;
  const cached = ctx.qc.getQueryData<Chat | null>(queryKeys.chat(activeChatId));
  if (!cached || !cached.windowHasNewer || cached.messages.length === 0) {
    if (pendingToken && ctx.windowLoadInFlightRef.current === pendingToken) {
      ctx.windowLoadInFlightRef.current = null;
    }
    return;
  }
  const lastId = cached.messages[cached.messages.length - 1]!.id;
  const expectedRevision = cached.windowRevision;
  const epoch = ctx.windowEpochRef.current;
  const seq = ++ctx.windowRequestSeqRef.current;
  const token = `newer:${activeChatId}:${lastId}:${seq}`;
  ctx.windowLoadInFlightRef.current = token;
  try {
    const page = await chatsApi.getWindow(activeChatId, {
      after: lastId,
      limit: LOCAL_CHAT_WINDOW_PAGE_SIZE,
    });
    if (!page || ctx.chatIdRef.current !== activeChatId || ctx.windowEpochRef.current !== epoch) {
      return;
    }
    if (page.windowCursorFound === false) {
      void jumpToNewestLocalWindow(ctx);
      return;
    }
    ctx.qc.setQueryData<Chat | null>(queryKeys.chat(activeChatId), (current) =>
      current
        ? mergeNewerLocalWindow(current, toLocalChatWindowPage(page), {
            maxMessages: LOCAL_CHAT_MAX_WINDOW_MESSAGES,
            expectedAfterId: lastId,
            expectedRevision,
          })
        : page,
    );
  } catch {
    // Ignore transient read errors; the current window stays intact.
  } finally {
    if (ctx.windowLoadInFlightRef.current === token) {
      ctx.windowLoadInFlightRef.current = null;
    }
  }
}

export async function jumpToOldestLocalWindow(ctx: LocalWindowPagingContext): Promise<void> {
  const activeChatId = ctx.chatIdRef.current;
  const epoch = ++ctx.windowEpochRef.current;
  const seq = ++ctx.windowRequestSeqRef.current;
  const token = `oldest:${activeChatId}:${seq}`;
  ctx.windowLoadInFlightRef.current = token;
  try {
    const page = await chatsApi.getWindow(activeChatId, {
      edge: "oldest",
      limit: LOCAL_CHAT_WINDOW_PAGE_SIZE,
    });
    if (
      !page ||
      ctx.chatIdRef.current !== activeChatId ||
      ctx.windowEpochRef.current !== epoch ||
      ctx.windowRequestSeqRef.current !== seq
    ) {
      return;
    }
    ctx.qc.setQueryData<Chat | null>(
      queryKeys.chat(activeChatId),
      replaceLocalWindow(toLocalChatWindowPage(page)),
    );
  } catch {
    // Ignore transient read errors; the current window stays intact.
  } finally {
    if (ctx.windowLoadInFlightRef.current === token) {
      ctx.windowLoadInFlightRef.current = null;
    }
  }
}

export async function jumpToLocalWindowMessage(
  ctx: LocalWindowPagingContext,
  messageId: string,
): Promise<boolean> {
  const activeChatId = ctx.chatIdRef.current;
  const cached = ctx.qc.getQueryData<Chat | null>(queryKeys.chat(activeChatId));
  if (cached?.messages.some((message) => message.id === messageId)) {
    // Supersede any in-flight async window jump so a late response cannot overwrite this selection.
    ctx.windowEpochRef.current += 1;
    ctx.windowRequestSeqRef.current += 1;
    return true;
  }
  const epoch = ++ctx.windowEpochRef.current;
  const seq = ++ctx.windowRequestSeqRef.current;
  const token = `around:${activeChatId}:${messageId}:${seq}`;
  ctx.windowLoadInFlightRef.current = token;
  try {
    const page = await chatsApi.getWindow(activeChatId, {
      around: messageId,
      limit: LOCAL_CHAT_WINDOW_PAGE_SIZE,
    });
    if (
      !page ||
      ctx.chatIdRef.current !== activeChatId ||
      ctx.windowEpochRef.current !== epoch ||
      ctx.windowRequestSeqRef.current !== seq
    ) {
      return false;
    }
    ctx.qc.setQueryData<Chat | null>(
      queryKeys.chat(activeChatId),
      replaceLocalWindow(toLocalChatWindowPage(page)),
    );
    return true;
  } finally {
    if (ctx.windowLoadInFlightRef.current === token) {
      ctx.windowLoadInFlightRef.current = null;
    }
  }
}
