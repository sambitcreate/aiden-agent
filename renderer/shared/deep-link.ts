// Canonical aiden:// deep-link parser, allowlist validator, and formatter.
// Dependency-free so Electron main, the renderer, and node:test share the exact
// same rules.

import { isUserVisibleChat, type ChatSurfaceInput } from "./chat-visibility.js";

export const AIDEN_PROTOCOL_SCHEME = "aiden";
export const DEEP_LINK_CHAT_NOT_FOUND_PATH = "/deep-link/chat-not-found";

const AIDEN_CHAT_PREFIX = `${AIDEN_PROTOCOL_SCHEME}://chat/`;
const SAFE_CHAT_ID = /^[A-Za-z0-9._:-]+$/u;
const MAX_CHAT_ID_LENGTH = 160;
const MAX_DEEP_LINK_LENGTH = 512;

export interface ParsedChatDeepLink {
  kind: "chat";
  chatId: string;
}

/** Matches chat-store-core SAFE_CHAT_ID rules plus rejecting dot path segments. */
export function isSafeDeepLinkChatId(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= MAX_CHAT_ID_LENGTH &&
    value !== "." &&
    value !== ".." &&
    value.normalize("NFKC") === value &&
    SAFE_CHAT_ID.test(value)
  );
}

/**
 * Strictly parses an `aiden://chat/<id>` deep link.
 *
 * Rejects any scheme other than `aiden:`, any host other than `chat`, any extra
 * path segments, trailing slashes, credentials, ports, query parameters,
 * fragments, percent-encoded sequences, path traversal, or chat IDs failing
 * `SAFE_CHAT_ID`.
 */
export function parseChatDeepLink(raw: unknown): ParsedChatDeepLink | null {
  if (typeof raw !== "string" || raw.length === 0 || raw.length > MAX_DEEP_LINK_LENGTH) {
    return null;
  }
  if (raw.includes("?") || raw.includes("#") || raw.includes("%") || raw.includes("\\")) {
    return null;
  }
  if (raw.slice(0, AIDEN_CHAT_PREFIX.length).toLowerCase() !== AIDEN_CHAT_PREFIX) {
    return null;
  }
  const chatId = raw.slice(AIDEN_CHAT_PREFIX.length);
  if (!isSafeDeepLinkChatId(chatId)) {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    return null;
  }
  if (
    parsed.protocol !== `${AIDEN_PROTOCOL_SCHEME}:` ||
    parsed.hostname.toLowerCase() !== "chat" ||
    parsed.username !== "" ||
    parsed.password !== "" ||
    parsed.port !== "" ||
    parsed.search !== "" ||
    parsed.hash !== "" ||
    parsed.pathname !== `/${chatId}`
  ) {
    return null;
  }
  return { kind: "chat", chatId };
}

/** Formats a canonical `aiden://chat/<id>` deep link for a valid chat ID. */
export function formatChatDeepLink(chatId: string): string | null {
  if (!isSafeDeepLinkChatId(chatId)) return null;
  return `${AIDEN_CHAT_PREFIX}${chatId}`;
}

/**
 * Returns the copyable deep link for a chat only when it is an ordinary saved
 * chat (not Temporary, Assistant, Bot or feature-owned) in an existing
 * workspace. Those are exactly the chats the main-window deep-link intake opens.
 */
export function formatCopyableChatDeepLink(
  chat: (ChatSurfaceInput & { id: string }) | undefined,
  hasWorkspace: boolean,
): string | null {
  if (!chat || !hasWorkspace || !isUserVisibleChat(chat)) return null;
  return formatChatDeepLink(chat.id);
}

/**
 * Returns the first CLI argument that looks like an `aiden:` protocol URL, or
 * `null` if none is present. The returned string is untrusted and must still be
 * validated with `parseChatDeepLink`.
 */
export function extractDeepLinkCandidateFromArgv(argv: readonly string[]): string | null {
  for (const arg of argv) {
    if (
      typeof arg === "string" &&
      arg.slice(0, AIDEN_PROTOCOL_SCHEME.length + 1).toLowerCase() === `${AIDEN_PROTOCOL_SCHEME}:`
    ) {
      return arg;
    }
  }
  return null;
}
