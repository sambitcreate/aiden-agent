import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import type { Attachment, Chat, ChatMessage, ChatTurnSettlement } from "./types.js";
import type {
  ChatMessage as SharedChatMessage,
  ChatMeta as SharedChatMeta,
} from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import { isFailedAssistantTurn } from "../../renderer/shared/chat-row-state.js";
import { chatSummaryRevision } from "./chat-summary-revision.js";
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
import type { GenerationTimeline } from "../../renderer/shared/generation-timeline.js";

export const MAX_VISIBLE_MESSAGE_CONTENT_CHARS = 64 * 1024 * 1024;
export const MAX_VISIBLE_CHAT_TITLE_CHARS = 1_024;
export const MAX_VISIBLE_CHAT_TITLE_BYTES = 4_096;
export const LOCAL_CHAT_WINDOW_DEFAULT_LIMIT = 60;
export const LOCAL_CHAT_WINDOW_MAX_LIMIT = 200;
/** Matches `AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES` (1 MiB) at the IPC boundary. */
export const LOCAL_CHAT_WINDOW_MAX_JSON_BYTES = 1_048_576;
export const LOCAL_CHAT_SEARCH_MAX_MATCHES = 1_000;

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
    return {
      ...reference,
      sha256,
      ...(pixels ?? {}),
      url: chatImageUrl(chatId, sha256),
    };
  });
}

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

function withoutThinkingOffsets(timeline: GenerationTimeline): GenerationTimeline {
  return {
    ...timeline,
    steps: timeline.steps.map((step) => {
      if (step.kind !== "thinking") return step;
      const { reasoningStartOffset: _start, reasoningEndOffset: _end, ...safeStep } = step;
      return safeStep;
    }),
  };
}

function withoutReasoningForBudget(message: ChatMessage): ChatMessage {
  if (!message.reasoning) return message;
  const { reasoning: _omitted, ...rest } = message;
  return {
    ...rest,
    ...(rest.timeline ? { timeline: withoutThinkingOffsets(rest.timeline) } : {}),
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

export interface ChatWindowOptions {
  before?: string;
  limit?: number;
  maxJsonBytes?: number;
}

export interface ChatWindowProjection {
  chat: Chat | null;
  hasOlder: boolean;
  oldestMessageId: string | null;
  totalMessageCount: number;
  cursorFound: boolean;
}

export function normalizeChatWindowLimit(limit: number | undefined): number {
  if (typeof limit !== "number" || !Number.isFinite(limit)) return LOCAL_CHAT_WINDOW_DEFAULT_LIMIT;
  const rounded = Math.floor(limit);
  if (rounded < 1) return 1;
  return Math.min(rounded, LOCAL_CHAT_WINDOW_MAX_LIMIT);
}

/**
 * Slices and projects only the requested message window within the 1 MiB JSON
 * budget, matching `projectAidenRemoteChatMessagesWindow`.
 */
export function chatWindowForRenderer(
  chat: Chat | null,
  options: ChatWindowOptions = {},
): ChatWindowProjection {
  if (!chat) {
    return {
      chat: null,
      hasOlder: false,
      oldestMessageId: null,
      totalMessageCount: 0,
      cursorFound: true,
    };
  }
  const { firstMessageCommit: _privateFirstMessageCommit, ...visibleChat } = chat;
  const totalMessageCount = chat.messages.length;
  const limit = normalizeChatWindowLimit(options.limit);
  const maxJsonBytes =
    typeof options.maxJsonBytes === "number" &&
    Number.isFinite(options.maxJsonBytes) &&
    options.maxJsonBytes > 0
      ? Math.floor(options.maxJsonBytes)
      : LOCAL_CHAT_WINDOW_MAX_JSON_BYTES;

  let end = totalMessageCount;
  if (options.before !== undefined) {
    const cursorIndex = chat.messages.findIndex((message) => message.id === options.before);
    if (cursorIndex < 0) {
      return {
        chat: { ...visibleChat, messages: [] },
        hasOlder: false,
        oldestMessageId: null,
        totalMessageCount,
        cursorFound: false,
      };
    }
    end = cursorIndex;
  }

  let first = Math.max(0, end - limit);
  const messages = chat.messages
    .slice(first, end)
    .map((message) => messageForRenderer(chat.id, message));

  const projected: Chat = { ...visibleChat, messages };
  let hasOlder = first > 0;
  let bytes = Buffer.byteLength(JSON.stringify(projected), "utf8");
  let dropped = 0;
  while (bytes > maxJsonBytes && dropped < messages.length - 1) {
    // Each removed leading message also removes its following comma.
    bytes -= Buffer.byteLength(JSON.stringify(messages[dropped]), "utf8") + 1;
    dropped += 1;
  }
  if (dropped > 0) {
    messages.splice(0, dropped);
    first += dropped;
    hasOlder = true;
  }
  if (bytes > maxJsonBytes && messages[0]?.reasoning) {
    messages[0] = withoutReasoningForBudget(messages[0]);
  }
  hasOlder = first > 0;
  return {
    chat: projected,
    hasOlder,
    oldestMessageId: messages[0]?.id ?? null,
    totalMessageCount,
    cursorFound: true,
  };
}

export interface ChatSearchMessageMatch {
  messageId: string;
  count: number;
}

export interface ChatSearchProjection {
  matches: ChatSearchMessageMatch[];
  totalMatches: number;
  truncated: boolean;
}

function foldSearchText(text: string): string {
  let ascii = true;
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) > 0x7f) {
      ascii = false;
      break;
    }
  }
  if (ascii) return text.toLowerCase();
  let out = "";
  for (let i = 0; i < text.length; ) {
    const ch = String.fromCodePoint(text.codePointAt(i)!);
    i += ch.length;
    const lower = ch.toLocaleLowerCase();
    out += lower === "ς" ? "σ" : lower;
  }
  return out;
}

/** Case-insensitive search across all visible messages of a chat without transferring full text. */
export function searchChatMessages(
  chat: Chat | null,
  query: string,
  limit = LOCAL_CHAT_SEARCH_MAX_MATCHES,
): ChatSearchProjection {
  const needle = foldSearchText(query);
  if (!chat || !needle.trim()) {
    return { matches: [], totalMatches: 0, truncated: false };
  }
  const cap = Math.max(1, Math.min(Math.floor(limit), LOCAL_CHAT_SEARCH_MAX_MATCHES));
  const matches: ChatSearchMessageMatch[] = [];
  let totalMatches = 0;
  let truncated = false;
  for (const message of chat.messages) {
    if (message.role !== "user" && message.role !== "assistant") continue;
    if (!message.content) continue;
    const haystack = foldSearchText(message.content);
    let count = 0;
    for (
      let at = haystack.indexOf(needle);
      at >= 0;
      at = haystack.indexOf(needle, at + needle.length)
    ) {
      count += 1;
      totalMatches += 1;
      if (totalMatches >= cap) {
        truncated = true;
        break;
      }
    }
    if (count > 0) matches.push({ messageId: message.id, count });
    if (truncated) break;
  }
  return { matches, totalMatches, truncated };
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
