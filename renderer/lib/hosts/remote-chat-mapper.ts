import type { Attachment, Chat, ChatMessage } from "../types";
import { parseChatInputSource } from "../../shared/chat-input-source";
import type { ChatImagePlacementV1 } from "../../shared/chat-artifacts";
import {
  AIDEN_UI_CATALOG_VERSION,
  AIDEN_UI_LIMITS,
  type AidenUiNodeV1,
  type ChatUiVisualV1,
} from "../../shared/aiden-ui/types";
import { parseChatUiVisualV1 } from "../../shared/aiden-ui/visual";
import { cleanPrefix, clipUnits } from "../../shared/aiden-ui/fallback-text";
import { MAX_HTML_ARTIFACT_TITLE_CHARS } from "../../shared/generative-ui";
import {
  isToolStep,
  parseGenerationTimeline,
  type GenerationTimeline,
} from "../../shared/generation-timeline";
import {
  parseProviderFailureV1,
  PROVIDER_FAILURE_VERSION,
  type ProviderFailureV1,
} from "../../shared/provider-failure";

/**
 * Pure mapping from a paired host's transcript projections (contract revision
 * 19) into the local `Chat` and `ChatMessage` shapes the transcript renders.
 * Anything the local components would resolve through a local API, such as
 * attachment bytes or HTML artifact media, is left out rather than faked.
 */

/** One `GET /chats/{chatId}/messages` page, mapped. Messages are oldest first. */
export interface RemoteMessagesWindow {
  chatId: string;
  revision: string;
  messages: ChatMessage[];
  hasOlder: boolean;
  /** The chat's model, carried by hosts with `chat-messages-window-metadata-v1`. */
  model?: { providerId: string; modelId: string };
}

/** The paged transcript of one open remote chat. */
export interface RemoteTranscript {
  chatId: string;
  /** Revision of the newest window read. */
  revision: string | null;
  messages: ChatMessage[];
  hasOlder: boolean;
  /** The chat's model as the newest window reported it, when the host says. */
  model?: { providerId: string; modelId: string };
}

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" ? value : undefined;
}

function millis(value: unknown): number | undefined {
  if (typeof value !== "string") return undefined;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : undefined;
}

function mapAttachment(value: unknown): Attachment | null {
  const input = record(value);
  if (!input) return null;
  const id = text(input.id);
  const name = text(input.name);
  const mimeType = text(input.mimeType);
  const kind = input.kind;
  const size = input.size;
  if (!id || name === undefined || !mimeType || (kind !== "image" && kind !== "text")) return null;
  if (typeof size !== "number" || !Number.isSafeInteger(size) || size < 0) return null;
  // Metadata only: the bytes stay on the host and the chip renders without them.
  return { id, name, mimeType, kind, size };
}

/** A failed outcome becomes the local failure notice; anything else is left to the timeline. */
function mapOutcome(value: unknown): ProviderFailureV1 | undefined {
  const outcome = record(value);
  if (outcome?.status !== "failed") return undefined;
  // The host projects a stored ProviderFailureV1 field for field; validate it
  // against the same closed schema the local store uses.
  return parseProviderFailureV1({
    version: PROVIDER_FAILURE_VERSION,
    category: outcome.category,
    attempts: outcome.attempts,
    retryExhausted: outcome.retryExhausted,
  });
}

/** Lines drawn for one remote visual; anything past them joins the last line, so the tree stays inside the node cap. */
const MAX_REMOTE_VISUAL_LINES = 400;

// Direction marks, embeddings, overrides and isolates could reorder the rest of a
// line; C0 and C1 controls draw as nothing or as boxes; and the zero-width
// space, the word joiner and invisible operators U+2060-U+2064, the BOM, the
// interlinear annotation marks U+FFF9-U+FFFB and a lone half of a surrogate pair
// draw as nothing. A tab stays (as a space in the title); a line break only
// separates lines. The zero-width joiner and non-joiner stay: they shape emoji
// and the spelling of Persian and Indic words.
/* eslint-disable no-control-regex -- strip hidden control and bidi formatting characters from remote text */
const REMOTE_VISUAL_HIDDEN =
  /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200b\u200e\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069\ufeff\ufff9-\ufffb]|\p{Cs}/gu;
/* eslint-enable no-control-regex */

// A line or paragraph separator would break a line where the host's text has no
// line break; it reads as a space instead.
const REMOTE_VISUAL_SEPARATOR = /[\u2028\u2029]/gu;

/** The host's title as one clean line within the title cap, or "Visual" when nothing is left. */
function remoteVisualTitle(value: unknown): string {
  // Hidden characters are removed before the title is clipped, so they never use
  // up its length, and only as much is read as the clip can show (two more units
  // allow for the space a collapsed run can leave at either end).
  const title = cleanPrefix(
    text(value) ?? "",
    REMOTE_VISUAL_HIDDEN,
    MAX_HTML_ARTIFACT_TITLE_CHARS + 2,
    /\s+/gu,
  ).trim();
  if (!title) return "Visual";
  return title.length > MAX_HTML_ARTIFACT_TITLE_CHARS
    ? `${clipUnits(title, MAX_HTML_ARTIFACT_TITLE_CHARS - 1).trimEnd()}…`
    : title;
}

/**
 * A native visual from the host as the text it projects. The host sends no
 * markup, so this Mac draws the fallback text phones show: one plain
 * paragraph per line (never Markdown or markup, since the text is the host's),
 * placed where the visual's tool call ran.
 */
function mapRemoteTextVisual(value: unknown): ChatUiVisualV1 | null {
  const input = record(value);
  // A visual the host pictured already shows as that picture among the message's images.
  if (input?.kind !== "ui" || input.snapshotAttachmentId !== undefined) return null;
  const raw = text(input.fallbackText);
  // Only as much of the text is read as the cap can show, after hidden characters are dropped.
  const fallbackText =
    raw === undefined
      ? ""
      : clipUnits(
          cleanPrefix(raw, REMOTE_VISUAL_HIDDEN, AIDEN_UI_LIMITS.fallbackChars).replace(
            REMOTE_VISUAL_SEPARATOR,
            " ",
          ),
          AIDEN_UI_LIMITS.fallbackChars,
        ).trim();
  if (!fallbackText) return null;
  const lines = fallbackText
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
  const shown =
    lines.length > MAX_REMOTE_VISUAL_LINES
      ? [
          ...lines.slice(0, MAX_REMOTE_VISUAL_LINES - 1),
          lines.slice(MAX_REMOTE_VISUAL_LINES - 1).join(" "),
        ]
      : lines;
  const title = remoteVisualTitle(input.title);
  const tree: AidenUiNodeV1 = {
    t: "Visual",
    k: "0",
    p: { title: { op: "lit", v: title } },
    c: shown.map((line, index) => ({
      t: "Text",
      k: `0.${index}`,
      c: [{ t: "#text", k: `0.${index}.0`, s: line }],
    })),
  };
  const toolCallId = text(input.toolCallId);
  return (
    parseChatUiVisualV1({
      version: 1,
      kind: "ui",
      id: input.id,
      ...(toolCallId && /^call-[1-9][0-9]{0,8}$/u.test(toolCallId) ? { toolCallId } : {}),
      title,
      catalogVersion: AIDEN_UI_CATALOG_VERSION,
      tree,
      fallbackText,
      ...(input.layout === "wide" ? { layout: "wide" } : {}),
    }) ?? null
  );
}

/** Maps one projected message; returns null for a row the transcript cannot show. */
export function mapRemoteMessage(value: unknown): ChatMessage | null {
  const input = record(value);
  if (!input) return null;
  const id = text(input.id);
  const role = input.role;
  const content = text(input.text);
  const createdAt = millis(input.createdAt);
  if (
    !id ||
    (role !== "user" && role !== "assistant") ||
    content === undefined ||
    createdAt === undefined
  )
    return null;
  const message: ChatMessage = { id, role, content, createdAt };
  const reasoning = text(input.reasoning);
  if (role === "assistant" && reasoning) message.reasoning = reasoning;
  if (Array.isArray(input.attachments)) {
    const attachments: Attachment[] = [];
    const placements: ChatImagePlacementV1[] = [];
    for (const value of input.attachments) {
      const attachment = mapAttachment(value);
      if (!attachment) continue;
      attachments.push(attachment);
      const toolCallId = record(value)?.toolCallId;
      if (
        role === "assistant" &&
        attachment.kind === "image" &&
        typeof toolCallId === "string" &&
        toolCallId.length <= 128 &&
        /^call-[1-9][0-9]*$/u.test(toolCallId)
      ) {
        placements.push({ attachmentId: attachment.id, toolCallId });
      }
    }
    if (attachments.length > 0) message.attachments = attachments;
    if (placements.length > 0) message.imagePlacements = placements;
  }
  // Contract revision 60: a message Aiden Live sent on the host shows "By voice".
  if (role === "user" && parseChatInputSource(input.inputSource)) message.inputSource = "voice";
  const failure = mapOutcome(input.outcome);
  if (failure) message.providerFailure = failure;
  if (role === "assistant") {
    const timeline = parseGenerationTimeline(
      input.timeline,
      content.length,
      reasoning?.length ?? 0,
    );
    if (timeline) message.timeline = withoutHostLocalRecaps(timeline);
    if (Array.isArray(input.visuals)) {
      const visuals: ChatUiVisualV1[] = [];
      const seen = new Set<string>();
      for (const value of input.visuals.slice(0, AIDEN_UI_LIMITS.perChat)) {
        const visual = mapRemoteTextVisual(value);
        if (!visual || seen.has(visual.id)) continue;
        seen.add(visual.id);
        visuals.push(visual);
      }
      if (visuals.length > 0) message.uiVisuals = visuals;
    }
  }
  return message;
}

/**
 * A browser recording stays on the computer that made it, and this Mac's
 * player reads only its own, so another computer's chat shows the activity
 * line without the card.
 */
export function withoutHostLocalRecaps(timeline: GenerationTimeline): GenerationTimeline {
  if (!timeline.steps.some((step) => isToolStep(step) && step.recording)) return timeline;
  return {
    ...timeline,
    steps: timeline.steps.map((step) => {
      if (!isToolStep(step) || !step.recording) return step;
      const { recording: _recording, ...rest } = step;
      return rest;
    }),
  };
}

/** Validates and maps a messages window; throws when the page itself is malformed. */
export function mapRemoteMessagesWindow(value: unknown): RemoteMessagesWindow {
  const input = record(value);
  const chatId = text(input?.chatId);
  const revision = text(input?.revision);
  if (
    !input ||
    !chatId ||
    !revision ||
    !Array.isArray(input.messages) ||
    typeof input.hasOlder !== "boolean"
  )
    throw new Error("That computer returned an unreadable transcript page.");
  const providerId = text(input.providerId);
  const modelId = text(input.modelId);
  return {
    chatId,
    revision,
    messages: input.messages
      .map(mapRemoteMessage)
      .filter((message): message is ChatMessage => message !== null),
    hasOlder: input.hasOlder,
    // The host sends the pair together or not at all.
    ...(providerId && modelId ? { model: { providerId, modelId } } : {}),
  };
}

/**
 * Maps a remote chat projection, or a feed summary row, to the local chat
 * shape. The transcript is never taken from the projection: pages arrive
 * through the messages window, so `messages` starts empty.
 */
export function mapRemoteChat(value: unknown): Chat | null {
  const input = record(value);
  const id = text(input?.id);
  if (!input || !id) return null;
  const createdAt = millis(input.createdAt) ?? 0;
  const chat: Chat = {
    id,
    title: text(input.title)?.trim() || "Remote chat",
    createdAt,
    updatedAt: millis(input.updatedAt) ?? createdAt,
    messages: [],
  };
  const workspaceId = text(input.workspaceId);
  if (workspaceId) chat.workspaceId = workspaceId;
  const botId = text(input.botId);
  if (botId) chat.botId = botId;
  return chat;
}

export function emptyRemoteTranscript(chatId: string): RemoteTranscript {
  return { chatId, revision: null, messages: [], hasOlder: false };
}

/**
 * Applies a fresh newest window. Older pages already loaded are kept when the
 * new window still overlaps them; otherwise the window replaces the transcript.
 */
export function mergeNewestWindow(
  current: RemoteTranscript,
  window: RemoteMessagesWindow,
): RemoteTranscript {
  const first = window.messages[0];
  // The newest window is the current word on the chat's model.
  const model = window.model ? { model: window.model } : {};
  if (!first) {
    // An empty newest window means the chat has no visible messages at all.
    return {
      chatId: window.chatId,
      revision: window.revision,
      messages: [],
      hasOlder: false,
      ...model,
    };
  }
  const overlap = current.messages.findIndex((message) => message.id === first.id);
  if (overlap <= 0 || !window.hasOlder) {
    return {
      chatId: window.chatId,
      revision: window.revision,
      messages: window.messages,
      hasOlder: window.hasOlder,
      ...model,
    };
  }
  const latestIds = new Set(window.messages.map((message) => message.id));
  const earlier = current.messages
    .slice(0, overlap)
    .filter((message) => !latestIds.has(message.id));
  return {
    chatId: window.chatId,
    revision: window.revision,
    messages: [...earlier, ...window.messages],
    hasOlder: current.hasOlder,
    ...model,
  };
}

/** Prepends an older page read with `before = current.messages[0].id`. */
export function mergeOlderWindow(
  current: RemoteTranscript,
  window: RemoteMessagesWindow,
): RemoteTranscript {
  const known = new Set(current.messages.map((message) => message.id));
  const older = window.messages.filter((message) => !known.has(message.id));
  return {
    ...current,
    messages: [...older, ...current.messages],
    hasOlder: window.hasOlder,
  };
}
