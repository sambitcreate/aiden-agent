import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type { Attachment, Chat, ChatMessage } from "./types.js";
import type {
  ChatSearchMatch,
  ChatSearchResponse,
  ChatWindowRequest,
} from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type { SkillProvenanceV1 } from "../../renderer/shared/slash-commands.js";
import { storedImageHashOf } from "./chat-image-store.js";
import { imagePixelSize } from "../../renderer/shared/image-dimensions.js";
import { chatImageUrl } from "./chat-attachment-request-handler.js";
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
    !attachments?.some((attachment) => attachment.kind === "image" && storedImageHashOf(attachment))
  ) {
    return attachments;
  }
  return attachments.map((attachment) => {
    const sha256 = attachment.kind === "image" ? storedImageHashOf(attachment) : undefined;
    if (!sha256) return attachment;
    const { data, ...reference } = attachment;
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

/** Strip private provider protocol and image bytes from a single message. */
export function chatMessageForRenderer(chatId: string, message: ChatMessage): ChatMessage {
  const { pi: _privatePiProtocol, ...visible } = message;
  return {
    ...visible,
    attachments: attachmentsForRenderer(chatId, message.attachments),
    providerFailure:
      message.role === "assistant" ? parseProviderFailureV1(message.providerFailure) : undefined,
  };
}

/** Strip private provider protocol and image bytes before a Chat crosses into the renderer. */
export function chatForRenderer(chat: Chat | null): Chat | null {
  if (!chat) return null;
  const { firstMessageCommit: _privateFirstMessageCommit, ...visibleChat } = chat;
  return {
    ...visibleChat,
    messages: chat.messages.map((message) => chatMessageForRenderer(chat.id, message)),
  };
}

export interface ChatWindowSliceBounds {
  startIndex: number;
  endIndex: number;
  hasOlder: boolean;
  hasNewer: boolean;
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
    return { startIndex: 0, endIndex: 0, hasOlder: false, hasNewer: false };
  }

  let startIndex: number;
  let endIndex: number;
  if (request?.before) {
    const cursorIndex = messages.findIndex((message) => message.id === request.before);
    if (cursorIndex <= 0) {
      return {
        startIndex: 0,
        endIndex: 0,
        hasOlder: false,
        hasNewer: total > 0,
      };
    }
    endIndex = cursorIndex;
    startIndex = Math.max(0, endIndex - limit);
  } else if (request?.after) {
    const cursorIndex = messages.findIndex((message) => message.id === request.after);
    if (cursorIndex < 0 || cursorIndex >= total - 1) {
      return {
        startIndex: total,
        endIndex: total,
        hasOlder: total > 0,
        hasNewer: false,
      };
    }
    startIndex = cursorIndex + 1;
    endIndex = Math.min(total, startIndex + limit);
  } else if (request?.around) {
    const cursorIndex = messages.findIndex((message) => message.id === request.around);
    if (cursorIndex < 0) {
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
  };
}

export interface ChatWindowProjection {
  chat: Chat | null;
  hasOlder: boolean;
  hasNewer: boolean;
  totalMessageCount: number;
  windowStartIndex: number;
  revision: string;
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
    projectedMessages.push(chatMessageForRenderer(chat.id, chat.messages[i]!));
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
  };
}

function isAsciiText(text: string): boolean {
  for (let at = 0; at < text.length; at += 1) {
    if (text.charCodeAt(at) > 0x7f) return false;
  }
  return true;
}

function foldSearchText(original: string): string {
  if (isAsciiText(original)) return original.toLowerCase();
  let folded = "";
  for (let at = 0; at < original.length; ) {
    const ch = String.fromCodePoint(original.codePointAt(at)!);
    const lower = ch.toLocaleLowerCase();
    folded += lower === "ς" ? "σ" : lower;
    at += ch.length;
  }
  return folded;
}

/**
 * Case-insensitive search across all visible messages in a chat transcript.
 * Returns message-level match positions without mutating `chat`.
 */
export function searchChatMessages(
  chat: Chat | null,
  query: string,
  limit = DEFAULT_CHAT_SEARCH_LIMIT,
): ChatSearchResponse {
  const needle = foldSearchText(query);
  if (!chat || !needle.trim()) {
    return { totalMatches: 0, truncated: false, matches: [] };
  }
  const cap = Math.max(
    1,
    Math.min(
      DEFAULT_CHAT_SEARCH_LIMIT,
      Number.isFinite(limit) ? Math.floor(limit) : DEFAULT_CHAT_SEARCH_LIMIT,
    ),
  );
  const matches: ChatSearchMatch[] = [];
  let truncated = false;

  for (let messageIndex = 0; messageIndex < chat.messages.length; messageIndex++) {
    const message = chat.messages[messageIndex]!;
    if (message.role !== "user" && message.role !== "assistant") continue;
    let matchIndexInMessage = 0;
    const contentFolded = foldSearchText(message.content);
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
    if (
      message.role === "assistant" &&
      typeof message.reasoning === "string" &&
      message.reasoning
    ) {
      const reasoningFolded = foldSearchText(message.reasoning);
      for (
        let at = reasoningFolded.indexOf(needle);
        at >= 0;
        at = reasoningFolded.indexOf(needle, at + needle.length)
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
