import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type { Attachment, Chat, ChatMessage, ChatTurnSettlement } from "./types.js";
import type {
  ChatMessage as SharedChatMessage,
  ChatMeta as SharedChatMeta,
  ChatSearchMatch,
  ChatSearchResponse,
  ChatWindowRequest,
} from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import { isFailedAssistantTurn } from "../../renderer/shared/chat-row-state.js";
import { chatSummaryRevision } from "./chat-summary-revision.js";
import type { SkillProvenanceV1 } from "../../renderer/shared/slash-commands.js";
import { storedImageHashOf } from "./chat-image-store.js";
import { imagePixelSize } from "../../renderer/shared/image-dimensions.js";
import { chatDocumentUrl, chatImageUrl } from "./chat-attachment-request-handler.js";
import type { GrabbedElementContextV1 } from "../../renderer/shared/browser-element-grab.js";
import type { AgentNoticeV1 } from "../../renderer/shared/agent-notices.js";
import { hookBlockedField, type HookBlockedPromptV1 } from "./hook-blocked-prompt.js";
import type { ChatInputSourceV1 } from "../../renderer/shared/chat-input-source.js";
import {
  parseProviderFailureV1,
  type ProviderFailureV1,
} from "../../renderer/shared/provider-failure.js";
import { parseStoredMessageFields } from "./stored-message-fields.js";
import {
  MAX_CHAT_ID_BYTES,
  MAX_CHAT_ID_CHARS,
  MAX_MODEL_ID_BYTES,
  MAX_MODEL_ID_CHARS,
  MAX_PROVIDER_ID_BYTES,
  MAX_PROVIDER_ID_CHARS,
  MAX_WORKSPACE_ID_BYTES,
  MAX_WORKSPACE_ID_CHARS,
} from "../../renderer/shared/chat-message-contract.js";

export const MAX_VISIBLE_MESSAGE_CONTENT_CHARS = 64 * 1024 * 1024;
export const MAX_VISIBLE_CHAT_TITLE_CHARS = 1_024;
export const MAX_VISIBLE_CHAT_TITLE_BYTES = 4_096;

export interface VisibleChatMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  createdAt: number;
  model?: string;
  attachments?: Attachment[];
  grabbedElements?: GrabbedElementContextV1[];
  appPanels?: import("../../renderer/shared/app-controls.js").AppControlPanel[];
  appProposals?: import("../../renderer/shared/app-proposals.js").AppProposalRef[];
  htmlArtifacts?: import("../../renderer/shared/chat-artifacts.js").ChatHtmlArtifactV1[];
  htmlArtifactPlacements?: import("../../renderer/shared/chat-artifacts.js").HtmlArtifactPlacementV1[];
  imagePlacements?: import("../../renderer/shared/chat-artifacts.js").ChatImagePlacementV1[];
  uiVisuals?: import("../../renderer/shared/aiden-ui/types.js").ChatUiVisualV1[];
  visualSnapshots?: import("../../renderer/shared/visual-snapshots.js").VisualSnapshotRefV1[];
  skill?: SkillProvenanceV1;
  /** A follow-up notice from a background job, followed pull request or check. */
  notice?: AgentNoticeV1;
  /** Aiden Live sent this user message for the person ("By voice"). */
  inputSource?: ChatInputSourceV1;
  /** A UserPromptSubmit hook blocked this prompt; copies keep it out of every model's context. */
  hookBlocked?: HookBlockedPromptV1;
  providerFailure?: ProviderFailureV1;
}

/**
 * A stored image crosses into the renderer as a private `aiden-attachment:`
 * link instead of its base64 bytes; an image only held inline (an older chat
 * not saved since) keeps its bytes.
 */
function attachmentsForRenderer(
  chatId: string,
  attachments: Attachment[] | undefined,
): Attachment[] | undefined {
  if (
    !attachments?.some(
      (attachment) =>
        (attachment.kind === "image" || attachment.kind === "document") &&
        storedImageHashOf(attachment),
    )
  ) {
    return attachments;
  }
  return attachments.map((attachment) => {
    const sha256 =
      attachment.kind === "image" || attachment.kind === "document"
        ? storedImageHashOf(attachment)
        : undefined;
    if (!sha256) return attachment;
    const { data, ...reference } = attachment;
    if (attachment.kind === "document") {
      return { ...reference, sha256, url: chatDocumentUrl(chatId, sha256) };
    }
    const pixels =
      reference.width === undefined && data !== undefined
        ? imagePixelSize(attachment.mimeType, data)
        : undefined;
    return { ...reference, sha256, ...(pixels ?? {}), url: chatImageUrl(chatId, sha256) };
  });
}

export const DEFAULT_CHAT_WINDOW_LIMIT = 50;
export const MAX_CHAT_WINDOW_LIMIT = 200;
const DEFAULT_CHAT_SEARCH_LIMIT = 1_000;
export const MAX_CHAT_SEARCH_QUERY_CHARS = 512;
export const MAX_CHAT_SEARCH_SCAN_CHARS = 16 * 1024 * 1024;

/** Strip private provider protocol and image bytes for a single message crossing into the renderer. */
export function messageForRenderer(chatId: string, message: ChatMessage): SharedChatMessage {
  const { pi: _privatePiProtocol, ...visible } = message;
  return {
    ...visible,
    attachments: attachmentsForRenderer(chatId, message.attachments),
    providerFailure:
      message.role === "assistant" ? parseProviderFailureV1(message.providerFailure) : undefined,
  };
}

/** Project updated renderer-safe chat metadata from a persisted Chat without cloning its messages. */
export function chatMetaForRenderer(chat: Chat): SharedChatMeta {
  let lastAssistant: ChatMessage | undefined;
  let lastAssistantSequence = -1;
  for (let i = chat.messages.length - 1; i >= 0; i--) {
    const candidate = chat.messages[i]!;
    if (
      candidate.role === "assistant" &&
      (candidate.content.trim().length > 0 ||
        candidate.providerFailure !== undefined ||
        (candidate.attachments?.length ?? 0) > 0 ||
        (candidate.htmlArtifacts?.length ?? 0) > 0 ||
        (candidate.uiVisuals?.length ?? 0) > 0 ||
        (candidate.appPanels?.length ?? 0) > 0 ||
        candidate.subagents !== undefined ||
        candidate.timeline !== undefined)
    ) {
      lastAssistant = candidate;
      lastAssistantSequence = i;
      break;
    }
  }
  return {
    id: chat.id,
    title: chat.title,
    workspaceId: chat.workspaceId,
    ...(chat.botId ? { botId: chat.botId } : {}),
    ...(chat.owner ? { owner: chat.owner } : {}),
    providerId: chat.providerId,
    model: chat.model,
    ...(chat.thinkingLevel ? { thinkingLevel: chat.thinkingLevel } : {}),
    ...(lastAssistant !== undefined
      ? {
          lastAssistantAt: lastAssistant.createdAt,
          lastAssistantSequence,
          lastAssistantMessageId: lastAssistant.id,
        }
      : {}),
    ...(lastAssistant && isFailedAssistantTurn(lastAssistant) ? { lastAssistantFailed: true } : {}),
    ...(chat.forkedFrom ? { forkedFrom: chat.forkedFrom } : {}),
    ...(chat.startedBy ? { startedBy: chat.startedBy } : {}),
    ...(chat.ephemeral === true ? { ephemeral: true as const } : {}),
    ...(chat.designMode === true ? { designMode: true as const } : {}),
    createdAt: chat.createdAt,
    updatedAt: chat.updatedAt,
  };
}

/** Build a constant-size delta settlement payload for terminal `chat:done` / `chat:error` events. */
export function chatTurnSettlementForRenderer(
  chat: Chat | null | undefined,
  message?: ChatMessage,
  previousSummaryRevision?: string,
): ChatTurnSettlement | undefined {
  if (!chat) return undefined;
  const meta = chatMetaForRenderer(chat);
  return {
    chatId: chat.id,
    ...(message ? { message: messageForRenderer(chat.id, message) } : {}),
    meta,
    summaryRevision: chatSummaryRevision(chat),
    ...(previousSummaryRevision !== undefined ? { previousSummaryRevision } : {}),
    messageCount: chat.messages.length,
  };
}
/** Strip private provider protocol and image bytes before a Chat crosses into the renderer. */
export function chatForRenderer(chat: Chat | null): Chat | null {
  if (!chat) return null;
  const { firstMessageCommit: _privateFirstMessageCommit, ...visibleChat } = chat;
  return {
    ...visibleChat,
    messages: chat.messages.map((message) => messageForRenderer(chat.id, message)),
  };
}

export interface ChatWindowSliceBounds {
  startIndex: number;
  endIndex: number;
  hasOlder: boolean;
  hasNewer: boolean;
  cursorFound: boolean;
}

/** Compute the half-open `[startIndex, endIndex)` slice for a cursor window request. */
export function computeChatWindowSliceBounds(
  messages: readonly Pick<ChatMessage, "id">[],
  request?: ChatWindowRequest,
): ChatWindowSliceBounds {
  const total = messages.length;
  const rawLimit = request?.limit ?? DEFAULT_CHAT_WINDOW_LIMIT;
  const limit = Math.max(
    1,
    Math.min(
      MAX_CHAT_WINDOW_LIMIT,
      Number.isFinite(rawLimit) ? Math.floor(rawLimit) : DEFAULT_CHAT_WINDOW_LIMIT,
    ),
  );
  if (total === 0) {
    return {
      startIndex: 0,
      endIndex: 0,
      hasOlder: false,
      hasNewer: false,
      cursorFound: !(request?.before || request?.after || request?.around),
    };
  }

  let startIndex: number;
  let endIndex: number;
  let cursorFound = true;
  if (request?.before) {
    const cursorIndex = messages.findIndex((message) => message.id === request.before);
    if (cursorIndex < 0) {
      return {
        startIndex: 0,
        endIndex: 0,
        hasOlder: total > 0,
        hasNewer: total > 0,
        cursorFound: false,
      };
    }
    if (cursorIndex === 0) {
      return {
        startIndex: 0,
        endIndex: 0,
        hasOlder: false,
        hasNewer: total > 1,
        cursorFound: true,
      };
    }
    endIndex = cursorIndex;
    startIndex = Math.max(0, endIndex - limit);
  } else if (request?.after) {
    const cursorIndex = messages.findIndex((message) => message.id === request.after);
    if (cursorIndex < 0) {
      return {
        startIndex: total,
        endIndex: total,
        hasOlder: total > 0,
        hasNewer: total > 0,
        cursorFound: false,
      };
    }
    if (cursorIndex >= total - 1) {
      return {
        startIndex: total,
        endIndex: total,
        hasOlder: total > 1,
        hasNewer: false,
        cursorFound: true,
      };
    }
    startIndex = cursorIndex + 1;
    endIndex = Math.min(total, startIndex + limit);
  } else if (request?.around) {
    const cursorIndex = messages.findIndex((message) => message.id === request.around);
    if (cursorIndex < 0) {
      cursorFound = false;
      endIndex = total;
      startIndex = Math.max(0, endIndex - limit);
    } else {
      const halfBefore = Math.floor(limit / 2);
      startIndex = Math.max(0, cursorIndex - halfBefore);
      endIndex = Math.min(total, startIndex + limit);
      if (endIndex - startIndex < limit) {
        startIndex = Math.max(0, endIndex - limit);
      }
    }
  } else if (request?.edge === "oldest") {
    startIndex = 0;
    endIndex = Math.min(total, limit);
  } else {
    endIndex = total;
    startIndex = Math.max(0, endIndex - limit);
  }

  return {
    startIndex,
    endIndex,
    hasOlder: startIndex > 0,
    hasNewer: endIndex < total,
    cursorFound,
  };
}

export interface ChatWindowProjection {
  chat: Chat | null;
  hasOlder: boolean;
  hasNewer: boolean;
  totalMessageCount: number;
  windowStartIndex: number;
  revision: string;
  cursorFound: boolean;
}

/**
 * Project ONLY the requested message slice of `chat` for the renderer.
 * Does not map messages outside `[startIndex, endIndex)` and does not mutate `chat`.
 */
export function chatWindowForRenderer(
  chat: Chat | null,
  request?: ChatWindowRequest,
): ChatWindowProjection {
  if (!chat) {
    return {
      chat: null,
      hasOlder: false,
      hasNewer: false,
      totalMessageCount: 0,
      windowStartIndex: 0,
      revision: "0:0",
      cursorFound: false,
    };
  }
  const totalMessageCount = chat.messages.length;
  const bounds = computeChatWindowSliceBounds(chat.messages, request);
  const {
    firstMessageCommit: _privateFirstMessageCommit,
    messages: _allMessages,
    ...visibleMeta
  } = chat;
  const projectedMessages: ChatMessage[] = [];
  for (let i = bounds.startIndex; i < bounds.endIndex; i++) {
    projectedMessages.push(messageForRenderer(chat.id, chat.messages[i]!));
  }
  const revision = `${chat.updatedAt}:${totalMessageCount}`;
  return {
    chat: {
      ...visibleMeta,
      messages: projectedMessages,
    },
    hasOlder: bounds.hasOlder,
    hasNewer: bounds.hasNewer,
    totalMessageCount,
    windowStartIndex: bounds.startIndex,
    revision,
    cursorFound: bounds.cursorFound,
  };
}

function isAsciiText(text: string): boolean {
  for (let at = 0; at < text.length; at += 1) {
    if (text.charCodeAt(at) > 0x7f) return false;
  }
  return true;
}

// Unicode SpecialCasing defines two locale-dependent context-sensitive lowercase
// families beyond Greek Final_Sigma (normalized via ς -> σ), and V8's Latin-1
// fast-path for no-arg `toLocaleLowerCase()` can also diverge from multi-byte
// ICU folding on `I` (tr/az) and `Ì`/`Í` (lt):
// - Turkish / Azerbaijani (`tr`, `az`): `I` in non-ASCII strings and `I` + `\u0307`
// - Lithuanian (`lt`): `I`/`J`/`Į` followed by a combining mark above, plus `Ì`/`Í`
const LOCALE_DIVERGES_ON_TURKIC_I =
  "I—".toLocaleLowerCase() !== "I".toLocaleLowerCase() + "—".toLocaleLowerCase();
const LOCALE_DIVERGES_ON_COMBINING_OR_LATIN1 =
  "I\u0307".toLocaleLowerCase() !== "I".toLocaleLowerCase() + "\u0307".toLocaleLowerCase() ||
  "J\u0301".toLocaleLowerCase() !== "J".toLocaleLowerCase() + "\u0301".toLocaleLowerCase() ||
  "Ì—".toLocaleLowerCase() !== "Ì".toLocaleLowerCase() + "—".toLocaleLowerCase() ||
  "Í—".toLocaleLowerCase() !== "Í".toLocaleLowerCase() + "—".toLocaleLowerCase();
const LOCALE_CONTEXT_SENSITIVE_LOWERCASE_RE = /[IJĮ]\p{M}|[ÌÍ]/u;

function foldSearchTextPerCodePoint(original: string): string {
  let folded = "";
  for (let at = 0; at < original.length; ) {
    const ch = String.fromCodePoint(original.codePointAt(at)!);
    const lower = ch.toLocaleLowerCase();
    folded += lower === "ς" ? "σ" : lower;
    at += ch.length;
  }
  return folded;
}

function foldSearchText(original: string): string {
  if (isAsciiText(original)) return original.toLowerCase();
  if (
    (LOCALE_DIVERGES_ON_TURKIC_I && original.includes("I")) ||
    (LOCALE_DIVERGES_ON_COMBINING_OR_LATIN1 && LOCALE_CONTEXT_SENSITIVE_LOWERCASE_RE.test(original))
  ) {
    return foldSearchTextPerCodePoint(original);
  }
  const lowered = original.toLocaleLowerCase();
  return lowered.includes("ς") ? lowered.replace(/ς/gu, "σ") : lowered;
}

const UNICODE_WHITESPACE_RE = /\s/u;

function isSearchWhitespaceAt(text: string, index: number): boolean {
  const code = text.charCodeAt(index);
  if (code <= 0x7f) {
    return code === 0x20 || (code >= 0x09 && code <= 0x0d);
  }
  return UNICODE_WHITESPACE_RE.test(text[index]!);
}

function isEmphasisOpenBeforeAt(text: string, index: number): boolean {
  const code = text.charCodeAt(index);
  if (code <= 0x7f) {
    return (
      code === 0x20 ||
      (code >= 0x09 && code <= 0x0d) ||
      code === 0x28 || // (
      code === 0x5b || // [
      code === 0x7b || // {
      code === 0x22 || // "
      code === 0x27 // '
    );
  }
  return UNICODE_WHITESPACE_RE.test(text[index]!);
}

function isEmphasisCloseAfterAt(text: string, index: number): boolean {
  const code = text.charCodeAt(index);
  if (code <= 0x7f) {
    return (
      code === 0x20 ||
      (code >= 0x09 && code <= 0x0d) ||
      code === 0x29 || // )
      code === 0x5d || // ]
      code === 0x7d || // }
      code === 0x22 || // "
      code === 0x27 || // '
      code === 0x2e || // .
      code === 0x2c || // ,
      code === 0x21 || // !
      code === 0x3f || // ?
      code === 0x3b || // ;
      code === 0x3a // :
    );
  }
  return UNICODE_WHITESPACE_RE.test(text[index]!);
}

function stripOpenEmphasisMarker(text: string, marker: "*" | "_"): string {
  let idx = text.indexOf(marker);
  if (idx < 0) return text;
  let out = "";
  let lastCopied = 0;
  const len = text.length;
  while (idx >= 0) {
    if (
      idx + 1 < len &&
      !isSearchWhitespaceAt(text, idx + 1) &&
      (idx === 0 || isEmphasisOpenBeforeAt(text, idx - 1))
    ) {
      out += text.slice(lastCopied, idx);
      lastCopied = idx + 1;
    }
    idx = text.indexOf(marker, idx + 1);
  }
  return lastCopied === 0 ? text : out + text.slice(lastCopied);
}

function stripCloseEmphasisMarker(text: string, marker: "*" | "_"): string {
  let idx = text.indexOf(marker);
  if (idx < 0) return text;
  let out = "";
  let lastCopied = 0;
  const len = text.length;
  while (idx >= 0) {
    if (
      idx > 0 &&
      !isSearchWhitespaceAt(text, idx - 1) &&
      (idx + 1 === len || isEmphasisCloseAfterAt(text, idx + 1))
    ) {
      out += text.slice(lastCopied, idx);
      lastCopied = idx + 1;
    }
    idx = text.indexOf(marker, idx + 1);
  }
  return lastCopied === 0 ? text : out + text.slice(lastCopied);
}

function stripMarkdownImagesForSearch(text: string): string {
  let open = text.indexOf("![");
  if (open < 0) return text;
  let out = "";
  let lastCopied = 0;
  let nextParen = -2;
  let nextNewline = -2;
  const len = text.length;
  while (open >= 0) {
    const closeBracket = text.indexOf("]", open + 2);
    if (closeBracket < 0 || closeBracket + 2 >= len) break;
    if (text.charCodeAt(closeBracket + 1) !== 0x28) {
      open = text.indexOf("![", closeBracket + 1);
      continue;
    }
    const urlStart = closeBracket + 2;
    if (nextParen !== -1 && nextParen < urlStart) {
      nextParen = text.indexOf(")", urlStart);
    }
    if (nextParen < 0) break;
    if (nextNewline !== -1 && nextNewline < urlStart) {
      nextNewline = text.indexOf("\n", urlStart);
    }
    if (nextNewline !== -1 && nextNewline < nextParen) {
      open = text.indexOf("![", urlStart);
      continue;
    }
    out += text.slice(lastCopied, open) + " ";
    lastCopied = nextParen + 1;
    open = text.indexOf("![", lastCopied);
  }
  return lastCopied === 0 ? text : out + text.slice(lastCopied);
}

function stripMarkdownLinksForSearch(text: string): string {
  let open = text.indexOf("[");
  if (open < 0) return text;
  let out = "";
  let lastCopied = 0;
  let nextParen = -2;
  let nextNewline = -2;
  const len = text.length;
  while (open >= 0) {
    const closeBracket = text.indexOf("]", open + 1);
    if (closeBracket < 0 || closeBracket + 2 >= len) break;
    if (closeBracket === open + 1 || text.charCodeAt(closeBracket + 1) !== 0x28) {
      open = text.indexOf("[", closeBracket + 1);
      continue;
    }
    const urlStart = closeBracket + 2;
    if (nextParen !== -1 && nextParen < urlStart) {
      nextParen = text.indexOf(")", urlStart);
    }
    if (nextParen < 0) break;
    if (nextNewline !== -1 && nextNewline < urlStart) {
      nextNewline = text.indexOf("\n", urlStart);
    }
    if (nextNewline !== -1 && nextNewline < nextParen) {
      open = text.indexOf("[", urlStart);
      continue;
    }
    out += text.slice(lastCopied, open) + text.slice(open + 1, closeBracket);
    lastCopied = nextParen + 1;
    open = text.indexOf("[", lastCopied);
  }
  return lastCopied === 0 ? text : out + text.slice(lastCopied);
}

function stripProseMarkdownForSearch(part: string): string {
  let text = part;
  if (text.includes("](")) {
    // Images render no text node in DOM.
    if (text.includes("![")) {
      text = stripMarkdownImagesForSearch(text);
    }
    // Links render their visible label, not the target URL.
    if (text.includes("](")) {
      text = stripMarkdownLinksForSearch(text);
    }
  }
  // Strip heading, blockquote, and list markers at line starts.
  text = text.replace(/^[ \t]*(?:#{1,6}[ \t]+|>[ \t]?|[-*+][ \t]+|\d+\.[ \t]+)/gmu, "");
  // Strip strong/strikethrough delimiters.
  if (text.includes("**") || text.includes("__") || text.includes("~~")) {
    text = text.replace(/\*\*|__|~~/gu, "");
  }
  // Strip emphasis markers only at word/whitespace boundaries (preserve `NEEDLE_ALPHA`).
  if (text.includes("*")) {
    text = stripOpenEmphasisMarker(text, "*");
    text = stripCloseEmphasisMarker(text, "*");
  }
  if (text.includes("_")) {
    text = stripOpenEmphasisMarker(text, "_");
    text = stripCloseEmphasisMarker(text, "_");
  }
  return text;
}

/**
 * Project assistant Markdown prose to the plain visible text rendered in the
 * transcript DOM (preserving code block & inline code contents while stripping
 * non-visible URLs, images, and Markdown syntax punctuation) so main-process
 * match counts agree with DOM highlights.
 */
function stripInlineMarkdownForSearch(segment: string): string {
  if (!segment.includes("`")) {
    return stripProseMarkdownForSearch(segment);
  }
  // Split out inline code spans so literal code text is preserved verbatim.
  const parts = segment.split(/(`+[^`]*?`+)/gu);
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]!;
    if (part.startsWith("`") && part.endsWith("`")) {
      parts[i] = part.replace(/^`+|`+$/gu, "");
      continue;
    }
    parts[i] = stripProseMarkdownForSearch(part);
  }
  return parts.join("");
}

function visibleAssistantTextForSearch(content: string): string {
  if (!content.includes("```") && !content.includes("~~~")) {
    return stripInlineMarkdownForSearch(content);
  }
  const lines = content.split("\n");
  const out: string[] = [];
  let inFence = false;
  let fenceChar = "";
  let fenceLen = 0;
  let proseBuffer: string[] = [];

  const flushProse = () => {
    if (proseBuffer.length === 0) return;
    out.push(stripInlineMarkdownForSearch(proseBuffer.join("\n")));
    proseBuffer = [];
  };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    const fenceMatch = /^[ \t]{0,3}(`{3,}|~{3,})/u.exec(line);
    if (!inFence && fenceMatch) {
      flushProse();
      inFence = true;
      fenceChar = fenceMatch[1]![0]!;
      fenceLen = fenceMatch[1]!.length;
      continue;
    }
    if (inFence) {
      const trimmed = line.trim();
      if (
        trimmed.length >= fenceLen &&
        trimmed.startsWith(fenceChar.repeat(fenceLen)) &&
        trimmed.split("").every((ch) => ch === fenceChar)
      ) {
        inFence = false;
        continue;
      }
      out.push(line);
      continue;
    }
    proseBuffer.push(line);
  }
  flushProse();
  return out.join("\n");
}

interface CachedFoldedMessageSearchText {
  content: string;
  role: "user" | "assistant";
  folded: string;
}

/**
 * Memoizes the folded searchable projection per `ChatMessage` instance without
 * mutating the message. Entries are automatically reclaimed by GC when the
 * owning chat is evicted from `chatStore`'s bounded cache, and validated
 * against `(content, role)` so in-place edits/streaming never return stale text.
 */
const foldedMessageSearchTextCache = new WeakMap<ChatMessage, CachedFoldedMessageSearchText>();

function foldedMessageSearchText(message: ChatMessage, role: "user" | "assistant"): string {
  const rawContent = message.content;
  const cached = foldedMessageSearchTextCache.get(message);
  if (cached && cached.content === rawContent && cached.role === role) {
    return cached.folded;
  }
  const searchable = role === "assistant" ? visibleAssistantTextForSearch(rawContent) : rawContent;
  const folded = foldSearchText(searchable);
  foldedMessageSearchTextCache.set(message, { content: rawContent, role, folded });
  return folded;
}

/**
 * Case-insensitive search across visible messages in a chat transcript.
 * Matches visible rendered text (skipping collapsed reasoning and non-visible
 * Markdown syntax) with bounded query length and scan budget, without mutating `chat`.
 */
export function searchChatMessages(
  chat: Chat | null,
  query: string,
  limit = DEFAULT_CHAT_SEARCH_LIMIT,
  maxScanChars = MAX_CHAT_SEARCH_SCAN_CHARS,
): ChatSearchResponse {
  if (!chat || query.length > MAX_CHAT_SEARCH_QUERY_CHARS) {
    return { totalMatches: 0, truncated: false, matches: [] };
  }
  const needle = foldSearchText(query);
  if (!needle.trim()) {
    return { totalMatches: 0, truncated: false, matches: [] };
  }
  const cap = Math.max(
    1,
    Math.min(
      DEFAULT_CHAT_SEARCH_LIMIT,
      Number.isFinite(limit) ? Math.floor(limit) : DEFAULT_CHAT_SEARCH_LIMIT,
    ),
  );
  const scanBudget = Math.max(1, Math.floor(maxScanChars));
  const matches: ChatSearchMatch[] = [];
  let truncated = false;
  let scannedChars = 0;

  for (let messageIndex = 0; messageIndex < chat.messages.length; messageIndex++) {
    const message = chat.messages[messageIndex]!;
    if (message.role !== "user" && message.role !== "assistant") continue;
    const rawContent = message.content;
    if (!rawContent) continue;
    scannedChars += rawContent.length;
    if (scannedChars > scanBudget) {
      truncated = true;
      break;
    }
    const contentFolded = foldedMessageSearchText(message, message.role);
    let matchIndexInMessage = 0;
    for (
      let at = contentFolded.indexOf(needle);
      at >= 0;
      at = contentFolded.indexOf(needle, at + needle.length)
    ) {
      if (matches.length >= cap) {
        truncated = true;
        return { totalMatches: matches.length, truncated, matches };
      }
      matches.push({
        messageId: message.id,
        messageIndex,
        matchIndexInMessage,
      });
      matchIndexInMessage += 1;
    }
  }

  return { totalMatches: matches.length, truncated, matches };
}

function boundedString(
  value: unknown,
  label: string,
  maxChars: number,
  maxBytes: number,
  optional = false,
): string | undefined {
  if (value === undefined && optional) return undefined;
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > maxChars ||
    Buffer.byteLength(value, "utf8") > maxBytes
  ) {
    throw new Error(`This chat contains an invalid ${label}.`);
  }
  return value;
}

export function projectVisibleChatMetadata(input: {
  title: unknown;
  workspaceId?: unknown;
  botId?: unknown;
  providerId?: unknown;
  model?: unknown;
}): {
  title: string;
  workspaceId?: string;
  botId?: string;
  providerId?: string;
  model?: string;
} {
  return {
    title: boundedString(
      input.title,
      "title",
      MAX_VISIBLE_CHAT_TITLE_CHARS,
      MAX_VISIBLE_CHAT_TITLE_BYTES,
    )!,
    workspaceId: boundedString(
      input.workspaceId,
      "workspace identifier",
      MAX_WORKSPACE_ID_CHARS,
      MAX_WORKSPACE_ID_BYTES,
      true,
    ),
    botId: boundedString(input.botId, "bot identifier", MAX_CHAT_ID_CHARS, MAX_CHAT_ID_BYTES, true),
    providerId: boundedString(
      input.providerId,
      "provider identifier",
      MAX_PROVIDER_ID_CHARS,
      MAX_PROVIDER_ID_BYTES,
      true,
    ),
    model: boundedString(
      input.model,
      "model identifier",
      MAX_MODEL_ID_CHARS,
      MAX_MODEL_ID_BYTES,
      true,
    ),
  };
}

export function projectVisibleChatMessage(value: unknown): VisibleChatMessage | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("This chat contains an invalid visible message.");
  }
  const message = value as Record<string, unknown>;
  if (message.role !== "user" && message.role !== "assistant") return undefined;
  const id = boundedString(message.id, "message identifier", MAX_CHAT_ID_CHARS, MAX_CHAT_ID_BYTES)!;
  if (
    typeof message.content !== "string" ||
    message.content.length > MAX_VISIBLE_MESSAGE_CONTENT_CHARS
  ) {
    throw new Error("This chat contains invalid or oversized visible message text.");
  }
  if (!Number.isSafeInteger(message.createdAt) || (message.createdAt as number) < 0) {
    throw new Error("This chat contains an invalid visible message timestamp.");
  }
  const model = boundedString(
    message.model,
    "message model identifier",
    MAX_MODEL_ID_CHARS,
    MAX_MODEL_ID_BYTES,
    true,
  );
  return {
    id,
    role: message.role,
    content: message.content,
    createdAt: message.createdAt as number,
    model,
    ...parseStoredMessageFields(message),
    ...hookBlockedField(message),
    providerFailure:
      message.role === "assistant" ? parseProviderFailureV1(message.providerFailure) : undefined,
  };
}

/**
 * Filter hidden ephemeral-only No workspace entries out of the Remote/phone
 * workspace list using at most one chat-store scan (avoiding N+1 disk reads
 * when a user has hundreds of No workspace chats).
 */
export async function filterRemoteVisibleWorkspaces<
  W extends { id: string; noWorkspace?: boolean },
>(
  workspaces: readonly W[],
  listAllChats: () => Promise<readonly { workspaceId?: string; ephemeral?: true }[]>,
): Promise<W[]> {
  const hasCandidateNoWorkspace = workspaces.some(
    (workspace) => workspace.noWorkspace === true && workspace.id !== "default",
  );
  if (!hasCandidateNoWorkspace) return [...workspaces];
  const allChats = await listAllChats();
  const hasAnyChat = new Set<string>();
  const hasNonEphemeralChat = new Set<string>();
  for (const meta of allChats) {
    const wsId = persistedChatWorkspaceId(meta.workspaceId);
    hasAnyChat.add(wsId);
    if (meta.ephemeral !== true) {
      hasNonEphemeralChat.add(wsId);
    }
  }
  return workspaces.filter(
    (workspace) =>
      workspace.noWorkspace !== true ||
      workspace.id === "default" ||
      !hasAnyChat.has(workspace.id) ||
      hasNonEphemeralChat.has(workspace.id),
  );
}
