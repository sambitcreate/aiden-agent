import type { AidenRemoteNewWorktreeOptions } from "./aiden-remote-new-worktree.js";
import { mapWithConcurrency } from "../shared/concurrency.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { parseChatInputSource } from "../../renderer/shared/chat-input-source.js";
import type { WorkspaceChatAssignment } from "./workspace-application-service.js";
import { agentNoticeDisplayText, parseAgentNoticeV1 } from "../../renderer/shared/agent-notices.js";
import { reportChatMessageSent } from "./analytics/analytics-feature-reports.js";
import {
  parseAppControlPanels,
  REMOTE_APP_CONTROL_TOPICS,
} from "../../renderer/shared/app-controls.js";
import {
  parseAppProposalRefs,
  REMOTE_APP_PROPOSAL_KINDS,
} from "../../renderer/shared/app-proposals.js";
import { createHash, createHmac, randomBytes, randomUUID, timingSafeEqual } from "node:crypto";
import { ASSISTANT_WORKSPACE_ID } from "../../renderer/shared/assistant.js";
import { CHILD_CHATS_TOOL_NAME } from "../../renderer/shared/child-chats.js";
import { chatSurface } from "../../renderer/shared/chat-visibility.js";
import {
  hostInboxPlacement,
  type HostInboxSignals,
  type InboxBucket,
} from "../../renderer/shared/inbox-state.js";
import { persistedChatWorkspaceId } from "../../renderer/shared/chat-workspace.js";
import {
  isGenerationThinkingLevel,
  type GenerationThinkingLevel,
} from "../../renderer/shared/generation-thinking.js";
import {
  isToolStep,
  parseGenerationTimeline,
  type GenerationTimeline,
} from "../../renderer/shared/generation-timeline.js";
import { isBrowserRecordingId } from "../../renderer/shared/browser-recording.js";
import { parseProviderFailureV1 } from "../../renderer/shared/provider-failure.js";
import { parseChatUiVisuals } from "../../renderer/shared/aiden-ui/visual.js";
import type { InlineVisualsMode } from "../../renderer/shared/appearance.js";
import {
  parseChatImagePlacements,
  parseHtmlArtifactPlacements,
} from "../../renderer/shared/chat-artifacts.js";
import { withInferredImagePlacements } from "../../renderer/shared/image-placements.js";
import { parseVisualSnapshots } from "../../renderer/shared/visual-snapshots.js";
import { visualSnapshotImages } from "./visual-snapshot-core.js";
import type { VisualViewerAppearance, VisualViewerSource } from "./visual-viewer-document.js";
import {
  MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
  parseChatForkLineageV1,
  type ChatForkPosition,
  type ChatForkSummaryState,
  type ChatForkSummaryV1,
} from "../../renderer/shared/chat-copy-contract.js";
import {
  FORK_SUMMARY_AIDEN_ERRORS,
  FORK_SUMMARY_FAILURES,
  ForkSummaryStateError,
  isChatForkError,
  type ChatForkError,
} from "./chat-fork-error.js";
import {
  continueInNewChatForkPoint,
  type ChatForkService,
  type ChatForkWorkspaceAdmission,
} from "./chat-fork-service.js";
import type { WorkspaceFolderRemoteRefusal } from "./workspace-folder-presence.js";
import { isChatCreateReconciliationRequiredError } from "./chat-store-core.js";
import type { ChatActivitySnapshot } from "../../renderer/shared/chat-activity.js";
import {
  chatRowState,
  isChatUnread,
  type ChatReadMarkersSnapshot,
  type ChatRowState,
} from "../../renderer/shared/chat-row-state.js";
import type {
  ChatTriageEntry,
  ChatTriagePatch,
  ChatTriageResult,
  ChatTriageSnapshot,
  ChatTriageWrite,
} from "../../renderer/shared/chat-triage.js";
import {
  appendChatMessageWithReconciliation,
  isAppendReconciliationRequiredError,
} from "./chat-append-commit.js";
import type { createChatApplicationService } from "./chat-application-service.js";
import type { ChatGenerationOwner } from "./chat-generation-owner.js";
import { executeAidenDurableOperation } from "./aiden-remote-durable-operation.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AidenIdempotencyLedger,
  type AidenIdempotencySnapshot,
  AidenOperationContractError,
  AidenOperationNotExecutedError,
  AidenOperationUnknownOutcomeError,
  assertDurableOperationResult,
  assertRevision,
} from "./aiden-remote-operation-contract.js";
import { fittedThinkingLevel, type AidenRemoteModelService } from "./aiden-remote-models.js";
import type { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import {
  AidenRemoteAttachmentStore,
  MAX_AIDEN_REMOTE_ATTACHMENTS_PER_TURN,
  type AidenRemoteAttachmentProjection,
} from "./aiden-remote-attachments.js";
import { attachmentRepresentationBytes, safeStoredAttachments } from "./attachment-contract.js";
import { imageBytesMatchMime, MAX_IMAGE_BYTES } from "./attachments.js";
import type { Attachment, Chat, ChatMessage, ChatStartParams } from "./types.js";
import type { ChatMeta } from "./types.js";
import type { ChatStartedByV1 } from "../../renderer/shared/chat-started-by.js";
import type { BotStore } from "./bot-store-core.js";
import type { BotMutationGate } from "./bot-mutation-gate.js";
import {
  AIDEN_REMOTE_CONTRACT_REVISION,
  AIDEN_REMOTE_MAX_CHAT_MESSAGES,
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT,
  AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH,
  AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT,
  parseAidenRemoteChatSummaryPage,
  parseAidenRemoteChatProjection,
  parseAidenRemoteSkillCatalog,
  parseAidenRemoteChatContextPressure,
  parseAidenRemoteChatNewWorktreeRequest,
  type AidenRemoteChatNewWorktreeRequest,
  projectAidenRemoteContextPressure,
  type AidenRemoteChatContextPressure,
  type AidenRemoteContextPressure,
} from "./aiden-remote-protocol.js";
import {
  beginSurfaceGeneration,
  remoteGenerationSurface,
  startSurfaceGeneration,
} from "./conversation-surface-generation.js";
import { chatSummaryRevision, isChatSummaryRevision } from "./chat-summary-revision.js";
import {
  parseSkillInvocationV1,
  SkillInvocationError,
  type SkillCatalogEntry,
  type SkillInvocationV1,
} from "../../renderer/shared/slash-commands.js";
import {
  prepareSkillInvocationForAppend,
  reportSkillUsed,
  requireSkillInvocationWorkspace,
  type PreparedSkillInvocation,
} from "./skill-invocation-turn.js";
import type { RegisteredSkill } from "./skill-registry.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import { chatAudienceLead, isChatAudience } from "./chat-orchestration/audience.js";

/** Tools an outside MCP app's turns are never offered (Phase 5 review). */
const OUTSIDE_APP_EXCLUDED_TOOLS: ReadonlySet<string> = new Set([CHILD_CHATS_TOOL_NAME]);

const SAFE_ID = /^[A-Za-z0-9._:-]{1,128}$/u;
const IDEMPOTENCY_KEY = /^[\x21-\x7e]{16,128}$/u;
const SUMMARY_CURSOR = /^cur_([A-Za-z0-9_-]{1,384})\.([A-Za-z0-9_-]{43})$/u;
const SUMMARY_CURSOR_TTL_MS = 5 * 60_000;
const MAX_SUMMARY_SNAPSHOTS = 16;
type ChatApplicationService = ReturnType<typeof createChatApplicationService>;

function remoteImageHasCompleteTrailer(
  bytes: Uint8Array,
  mimeType: "image/png" | "image/jpeg",
): boolean {
  if (mimeType === "image/jpeg") {
    return (
      bytes.length >= 2 && bytes[bytes.length - 2] === 0xff && bytes[bytes.length - 1] === 0xd9
    );
  }
  const iend = [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130];
  return (
    bytes.length >= iend.length &&
    iend.every((value, index) => bytes[bytes.length - iend.length + index] === value)
  );
}

export interface AidenRemoteMessageProjection {
  id: string;
  role: "user" | "assistant";
  text: string;
  /** Already displayable parent reasoning; never Pi's private journal. */
  reasoning?: string;
  createdAt: string;
  attachments?: AidenRemoteMessageAttachmentProjection[];
  appPanels?: import("../../renderer/shared/app-controls.js").AppControlPanel[];
  appProposals?: import("../../renderer/shared/app-proposals.js").AppProposalRef[];
  htmlArtifacts?: AidenRemoteHtmlArtifactProjection[];
  /** Additive (contract revision 28): inline visuals, in reply order. */
  visuals?: AidenRemoteVisualProjection[];
  outcome?: AidenRemoteMessageOutcomeProjection;
  timeline?: GenerationTimeline;
  /**
   * Additive (contract revision 60): a user message Aiden Live sent for the
   * person on this Mac. Clients show a small "By voice" label; older ones ignore it.
   */
  inputSource?: "voice";
}

/**
 * An inline visual as a paired device sees it: where it sits in the reply,
 * a snapshot image to show, and text for when there is no image. The
 * markup, data, and saved state stay on the Mac.
 */
export interface AidenRemoteVisualProjection {
  id: string;
  kind: "ui" | "html";
  title: string;
  /** The timeline tool step that drew it. */
  toolCallId?: string;
  fallbackText?: string;
  /** A projected attachment id on the same message. */
  snapshotAttachmentId?: string;
  layout?: "wide";
}

export interface AidenRemoteHtmlArtifactProjection {
  id: string;
  title: string;
}

export interface AidenRemoteMessageAttachmentProjection {
  id: string;
  name: string;
  mimeType: string;
  kind: "image" | "text" | "document";
  size: number;
  /**
   * Additive (contract revision 44): on an assistant image, the timeline tool
   * step that produced it, so a phone draws the image at that step.
   */
  toolCallId?: string;
}

export interface AidenRemoteMessageOutcomeProjection {
  status: "failed" | "cancelled";
  category?: string;
  attempts?: number;
  retryExhausted?: boolean;
}

export interface AidenRemoteAttachmentContent {
  bytes: Buffer;
  mimeType: string;
  /** SHA-256 of a stored image's bytes, sent as the response's ETag. */
  sha256?: string;
}

/**
 * Additive (protocol revision 21): a fork summary as a paired device sees it.
 * File paths and provider failure text stay on the Mac.
 */
export interface AidenRemoteChatForkSummaryProjection {
  state: ChatForkSummaryState;
  afterMessageId: string;
  /** The "Focus the summary on…" text the fork was created with. */
  focus?: string;
  text?: string;
  /** Why the last attempt failed, in Aiden's words. */
  error?: string;
}

/** Additive (protocol revision 21): the chat this one was forked from. */
export interface AidenRemoteChatForkLineageProjection {
  chatId: string;
  messageId: string;
  position: ChatForkPosition;
  at: string;
  /** Fork with summary only; list rows never carry it. */
  summary?: AidenRemoteChatForkSummaryProjection;
}

export interface AidenRemoteChatProjection {
  id: string;
  workspaceId: string;
  botId?: string;
  title: string;
  providerId?: string;
  modelId?: string;
  /** Additive (protocol revision 70): the chat's own thinking level, with its model. */
  thinkingLevel?: GenerationThinkingLevel;
  messages: AidenRemoteMessageProjection[];
  createdAt: string;
  updatedAt: string;
  revision: string;
  titlePending?: true;
  forkedFrom?: AidenRemoteChatForkLineageProjection;
}

export interface AidenRemoteChatSummaryProjection {
  id: string;
  workspaceId: string;
  title: string;
  titlePending: boolean;
  createdAt: string;
  updatedAt: string;
  revision: string;
  activity: "idle" | "active";
  /** Additive (protocol revision 18): richer list-row state. */
  rowState?: ChatRowState;
  /** Additive (protocol revision 18): assistant output arrived after the last view. */
  unread?: boolean;
  /**
   * Additive (protocol revision 36): the newest assistant output is a failed
   * turn. Present only when true; clients say Failed while the row is unread.
   */
  lastRunFailed?: true;
  /** Additive (protocol revision 21): fork lineage, without its summary. */
  forkedFrom?: Omit<AidenRemoteChatForkLineageProjection, "summary">;
  /**
   * Additive (protocol revision 52, `inbox-signals-v1`): when the live run's
   * oldest pending approval was raised, or else its oldest question. Absent
   * without one.
   */
  attentionSince?: string;
  /** Additive (protocol revision 52): when the chat's live run started. Absent without a live run. */
  runStartedAt?: string;
  /** Additive (protocol revision 52): when the newest assistant output arrived. */
  lastAssistantAt?: string;
  /** Exact reply a read from this summary may acknowledge. */
  lastAssistantMessageId?: string;
  /**
   * Additive (protocol revision 52): the chat's triage revision, which a
   * client compares with its own writes. Present whenever the chat has a
   * triage entry, with `pinnedAt`, `doneAt` and `snoozedUntil` as set.
   */
  triageRevision?: number;
  pinnedAt?: string;
  doneAt?: string;
  snoozedUntil?: string;
  /**
   * Additive (protocol revision 52, `inbox-signals-v1`): the Inbox bucket the
   * host's own placement rules give the row (`hostInboxPlacement`), with the
   * time it orders by within that bucket. Computed from state as the host
   * knows it: the row counts as not open, no recent window applies (an old
   * read chat is `earlier`), and a snooze is judged on the host's clock, so a
   * client rechecks `snoozedUntil` and the recent window against its own.
   */
  inboxBucket?: InboxBucket;
  inboxSortAt?: string;
}

/** The revision-50 fields `freezeSummaryPage` adds to a row. */
type InboxSignalField =
  | "attentionSince"
  | "runStartedAt"
  | "lastAssistantAt"
  | "triageRevision"
  | "pinnedAt"
  | "doneAt"
  | "snoozedUntil"
  | "inboxBucket"
  | "inboxSortAt";

type SafeSummaryRow = Omit<
  AidenRemoteChatSummaryProjection,
  "titlePending" | "activity" | "rowState" | "unread" | "lastRunFailed" | InboxSignalField
> & {
  updatedAtMs: number;
  lastAssistantAt?: number;
  lastAssistantSequence?: number;
  lastAssistantFailed?: boolean;
};

/** Shared, main-owned read markers used for honest unread summaries. */
export interface AidenRemoteChatReadMarkers {
  snapshot(): Promise<ChatReadMarkersSnapshot>;
  /** Resolves false when the chat or message no longer exists. */
  markRead(chatId: string, throughMessageId?: string): Promise<boolean>;
}

/** Shared, main-owned Inbox triage (Pin, Done, Snooze) behind `POST /chats/{chatId}/triage`. */
export interface AidenRemoteChatTriage {
  snapshot(): Promise<ChatTriageSnapshot>;
  set(chatId: string, patch: ChatTriagePatch, write?: ChatTriageWrite): Promise<ChatTriageResult>;
  /** Clear a snooze, and only a snooze, because the person wrote in the chat. */
  wake?(chatId: string): Promise<unknown>;
}

/** The answer to a triage write: the chat's triage after it, times in RFC 3339. */
export interface AidenRemoteChatTriageProjection {
  chatId: string;
  revision: number;
  updatedAt: string;
  pinnedAt?: string;
  doneAt?: string;
  snoozedUntil?: string;
}

/** A chat's live-run times (revision 51), epoch milliseconds. */
export interface AidenRemoteChatRunTimes {
  /** When the run's oldest pending approval was raised, or else its oldest question. */
  attentionSince?: number;
  /** When the run started. */
  runStartedAt?: number;
}

const MAX_DATE_TIME_MS = 8_640_000_000_000_000;

function isValidDateMs(at: number): boolean {
  return Number.isFinite(at) && Math.abs(Math.trunc(at)) <= MAX_DATE_TIME_MS;
}

function isValidIsoTime(at: number | undefined): at is number {
  return at !== undefined && Number.isSafeInteger(at) && at >= 0 && at <= MAX_DATE_TIME_MS;
}

function isoTime(at: number | undefined): string | undefined {
  if (!isValidIsoTime(at)) return undefined;
  return new Date(at).toISOString();
}

/**
 * A summary row's revision-50 fields: each time in RFC 3339, and the triage
 * entry's revision with whichever of Pin, Done and Snooze it holds. A field
 * whose time is unknown or out of range is left out. With `placement` (the
 * row's state and the host's clock) it adds `inboxBucket` and `inboxSortAt`,
 * placed from exactly the fields the row reports.
 */
export function inboxSignalFields(
  lastAssistantAt: number | undefined,
  run: AidenRemoteChatRunTimes | undefined,
  triage: ChatTriageEntry | undefined,
  placement?: {
    rowState: ChatRowState;
    unread: boolean;
    failed: boolean;
    updatedAt: string;
    updatedAtMs?: number;
    now: number;
  },
): Pick<AidenRemoteChatSummaryProjection, InboxSignalField> {
  const fields: Pick<AidenRemoteChatSummaryProjection, InboxSignalField> = {};
  const validAttentionSince = isValidIsoTime(run?.attentionSince) ? run.attentionSince : undefined;
  const validRunStartedAt = isValidIsoTime(run?.runStartedAt) ? run.runStartedAt : undefined;
  const validLastAssistantAt = isValidIsoTime(lastAssistantAt) ? lastAssistantAt : undefined;
  const triageUsable =
    triage && Number.isSafeInteger(triage.revision) && triage.revision > 0 ? triage : undefined;
  const validPinnedAt = isValidIsoTime(triageUsable?.pinnedAt) ? triageUsable.pinnedAt : undefined;
  const validDoneAt = isValidIsoTime(triageUsable?.doneAt) ? triageUsable.doneAt : undefined;
  const validSnoozedUntil = isValidIsoTime(triageUsable?.snoozedUntil)
    ? triageUsable.snoozedUntil
    : undefined;

  const attentionSinceIso =
    validAttentionSince !== undefined ? new Date(validAttentionSince).toISOString() : undefined;
  const runStartedAtIso =
    validRunStartedAt !== undefined ? new Date(validRunStartedAt).toISOString() : undefined;
  const lastAssistantIso =
    validLastAssistantAt !== undefined ? new Date(validLastAssistantAt).toISOString() : undefined;
  const pinnedAtIso =
    validPinnedAt !== undefined ? new Date(validPinnedAt).toISOString() : undefined;
  const doneAtIso = validDoneAt !== undefined ? new Date(validDoneAt).toISOString() : undefined;
  const snoozedUntilIso =
    validSnoozedUntil !== undefined ? new Date(validSnoozedUntil).toISOString() : undefined;

  const updatedAt = placement
    ? (placement.updatedAtMs ?? Date.parse(placement.updatedAt))
    : Number.NaN;
  if (placement && Number.isSafeInteger(updatedAt)) {
    // Only the times this row reports, so the bucket never reads a time the row leaves out.
    const signals: HostInboxSignals = {
      rowState: placement.rowState,
      unread: placement.unread,
      failed: placement.failed,
      updatedAt,
    };
    if (validLastAssistantAt !== undefined) signals.lastAssistantAt = validLastAssistantAt;
    if (validAttentionSince !== undefined) signals.attentionSince = validAttentionSince;
    if (validRunStartedAt !== undefined) signals.runStartedAt = validRunStartedAt;
    if (validPinnedAt !== undefined) signals.pinnedAt = validPinnedAt;
    if (validDoneAt !== undefined) signals.doneAt = validDoneAt;
    if (validSnoozedUntil !== undefined) signals.snoozedUntil = validSnoozedUntil;

    const { bucket, sortAt } = hostInboxPlacement(signals, placement.now);
    let inboxSortAt: string | undefined;
    if (sortAt === validLastAssistantAt) inboxSortAt = lastAssistantIso;
    else if (sortAt === validAttentionSince) inboxSortAt = attentionSinceIso;
    else if (sortAt === validRunStartedAt) inboxSortAt = runStartedAtIso;
    else if (sortAt === validPinnedAt) inboxSortAt = pinnedAtIso;
    else if (
      sortAt === updatedAt &&
      placement.updatedAtMs !== undefined &&
      isValidIsoTime(sortAt)
    ) {
      inboxSortAt = placement.updatedAt;
    } else {
      inboxSortAt = isoTime(sortAt);
    }
    if (inboxSortAt) {
      fields.inboxBucket = bucket;
      fields.inboxSortAt = inboxSortAt;
    }
  }
  if (attentionSinceIso) fields.attentionSince = attentionSinceIso;
  if (runStartedAtIso) fields.runStartedAt = runStartedAtIso;
  if (lastAssistantIso) fields.lastAssistantAt = lastAssistantIso;
  if (triageUsable) {
    fields.triageRevision = triageUsable.revision;
    if (pinnedAtIso) fields.pinnedAt = pinnedAtIso;
    if (doneAtIso) fields.doneAt = doneAtIso;
    if (snoozedUntilIso) fields.snoozedUntil = snoozedUntilIso;
  }
  return fields;
}

export function projectAidenRemoteChatTriage(
  chatId: string,
  entry: ChatTriageEntry | null,
): AidenRemoteChatTriageProjection {
  const iso = (at: number) => new Date(at).toISOString();
  return {
    chatId,
    revision: entry?.revision ?? 0,
    updatedAt: iso(entry?.updatedAt ?? 0),
    ...(entry?.pinnedAt !== undefined ? { pinnedAt: iso(entry.pinnedAt) } : {}),
    ...(entry?.doneAt !== undefined ? { doneAt: iso(entry.doneAt) } : {}),
    ...(entry?.snoozedUntil !== undefined ? { snoozedUntil: iso(entry.snoozedUntil) } : {}),
  };
}

export interface AidenRemoteChatSummaryPage {
  summaries: AidenRemoteChatSummaryProjection[];
  nextCursor?: string;
}

interface AidenRemoteChatSummarySnapshot {
  id: string;
  expiresAt: number;
  summaries: AidenRemoteChatSummaryProjection[];
  pages: Map<string, { summaries: AidenRemoteChatSummaryProjection[]; nextOffset?: number }>;
}

interface AidenRemoteChatSummaryCursor {
  v: 1;
  snapshotId: string;
  offset: number;
  expiresAt: number;
}

export interface AidenRemoteChatClassification {
  botId?: string;
}

export interface AidenRemoteRetainedBotChatAuthorizationRequest {
  deviceId: string;
  chatId: string;
  botId: string;
  access: "read" | "write";
  /**
   * Whose view of the Bot to check. `host-owner` is used only for reads by a
   * paired desktop holding `host:events`, which sees Bot chats as the person
   * at the host does; every write and every other caller uses the device.
   */
  audience?: "device" | "host-owner";
}

export type AidenRemoteRetainedBotChatAuthorizer = (
  request: Readonly<AidenRemoteRetainedBotChatAuthorizationRequest>,
) => boolean | Promise<boolean>;

export interface AidenRemoteBotTurnAuthorityPreflightRequest {
  audienceId: string;
  botId: string;
  chatId: string;
  providerId: string;
  model: string;
}

export type AidenRemoteBotTurnAuthorityPreflight = (
  request: Readonly<AidenRemoteBotTurnAuthorityPreflightRequest>,
) => Promise<{ supportsCompanionImages: boolean } | void>;

function boundedString(value: unknown, maximum: number): value is string {
  return typeof value === "string" && value.length > 0 && Array.from(value).length <= maximum;
}

/** Return at most `maximum` Unicode scalars without splitting a surrogate pair. */
function boundedUnicodeScalarPrefix(value: string, maximum: number): string {
  if (value.length <= maximum) return value;
  let end = 0;
  let scalars = 0;
  while (end < value.length && scalars < maximum) {
    const leading = value.charCodeAt(end);
    const trailing = value.charCodeAt(end + 1);
    end +=
      leading >= 0xd800 && leading <= 0xdbff && trailing >= 0xdc00 && trailing <= 0xdfff ? 2 : 1;
    scalars += 1;
  }
  return end >= value.length ? value : value.slice(0, end);
}

function safeId(value: string, label: string): string {
  if (!SAFE_ID.test(value)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      `The ${label} identifier is invalid.`,
      400,
    );
  }
  return value;
}

function safeAttachmentDisplayName(value: string): string {
  const segments = value.replace(/\\/gu, "/").split("/");
  const leaf = segments[segments.length - 1] ?? "";
  const cleaned = Array.from(leaf)
    .filter((character) => {
      const code = character.charCodeAt(0);
      return code > 0x1f && code !== 0x7f;
    })
    .slice(0, 255)
    .join("")
    .trim();
  return cleaned || "Attachment";
}

function projectedAttachmentId(value: string): string {
  return /^[A-Za-z0-9._:-]{1,256}$/u.test(value)
    ? value
    : `legacy_${createHash("sha256").update(value).digest("base64url")}`;
}

const UNPARSED_TIMELINE = Symbol("UNPARSED_TIMELINE");
type MaybeParsedTimeline = GenerationTimeline | undefined | typeof UNPARSED_TIMELINE;
const MAX_CACHED_CHAT_PROJECTIONS = 64;
const MAX_CACHED_CHAT_PROJECTION_BYTES = 32 * 1024 * 1024;
/** Conservative V8 OrderedHashMap overhead for `CachedChatProjection.visibleIndexById`. */
const VISIBLE_INDEX_MAP_BASE_BYTES = 128;
const VISIBLE_INDEX_MAP_ENTRY_BYTES = 64;
const LEGACY_LIST_CHAT_CONCURRENCY = 12;

function resolveMessageTimeline(
  message: ChatMessage,
  parsedTimeline: MaybeParsedTimeline,
): GenerationTimeline | undefined {
  return parsedTimeline === UNPARSED_TIMELINE ? projectMessageTimeline(message) : parsedTimeline;
}

function projectMessageAttachments(
  message: ChatMessage,
  parsedTimeline: MaybeParsedTimeline = UNPARSED_TIMELINE,
): AidenRemoteMessageAttachmentProjection[] {
  const attachments = safeStoredAttachments(message.attachments) ?? [];
  const placements = assistantImagePlacements(message, attachments, parsedTimeline);
  return attachments.map((attachment) => {
    const toolCallId = attachment.kind === "image" ? placements?.get(attachment.id) : undefined;
    return {
      id: projectedAttachmentId(attachment.id),
      name: safeAttachmentDisplayName(attachment.name),
      mimeType: /^[\x21-\x7e]{1,120}$/u.test(attachment.mimeType)
        ? attachment.mimeType
        : attachment.kind === "image"
          ? "image/unknown"
          : "text/plain",
      kind: attachment.kind,
      size: attachment.size,
      ...(toolCallId && VISUAL_TOOL_CALL_ID.test(toolCallId) ? { toolCallId } : {}),
    };
  });
}

/**
 * Contract revision 44: the call that produced each assistant image, as the
 * desktop places it (stored placements, plus the in-order pairing for replies
 * saved before every image recorded its call).
 */
function assistantImagePlacements(
  message: ChatMessage,
  attachments: readonly Attachment[],
  parsedTimeline: MaybeParsedTimeline = UNPARSED_TIMELINE,
): ReadonlyMap<string, string> | undefined {
  if (message.role !== "assistant") return undefined;
  const stored = new Map(
    (parseChatImagePlacements(message.imagePlacements) ?? []).map((placement) => [
      placement.attachmentId,
      placement.toolCallId,
    ]),
  );
  return withInferredImagePlacements(
    resolveMessageTimeline(message, parsedTimeline),
    attachments,
    stored,
  );
}

const MAX_PROJECTED_VISUALS = 40;
const VISUAL_TOOL_CALL_ID = /^call-[1-9]\d*$/u;
const VISUAL_ID = /^[A-Za-z0-9._:-]{1,256}$/u;

function projectedVisualTitle(value: string): string {
  return boundedUnicodeScalarPrefix(value.replace(/\s+/gu, " ").trim(), 120).trim() || "Visual";
}

/**
 * A cheap pre-check for one visual id: false only when the message cannot
 * project it (not an assistant message, or no raw html artifact or ui visual
 * entry carries that id), so the full projection runs on candidates only.
 */
function messageMayHoldVisual(message: ChatMessage, visualId: string): boolean {
  if (message.role !== "assistant") return false;
  const hasId = (entries: unknown, key: "mediaId" | "id") =>
    Array.isArray(entries) && entries.some((entry) => isRecord(entry) && entry[key] === visualId);
  return hasId(message.htmlArtifacts, "mediaId") || hasId(message.uiVisuals, "id");
}

function projectMessageVisuals(
  message: ChatMessage,
  attachments: readonly AidenRemoteMessageAttachmentProjection[],
  parsedTimeline: MaybeParsedTimeline = UNPARSED_TIMELINE,
): AidenRemoteVisualProjection[] {
  if (message.role !== "assistant") return [];
  const attachmentIds = new Set(attachments.map((attachment) => attachment.id));
  const snapshots = new Map<string, string>();
  for (const ref of parseVisualSnapshots(message.visualSnapshots) ?? []) {
    const projected = projectedAttachmentId(ref.attachmentId);
    if (attachmentIds.has(projected)) snapshots.set(ref.visualId, projected);
  }
  const placements = new Map(
    (parseHtmlArtifactPlacements(message.htmlArtifactPlacements) ?? []).map((placement) => [
      placement.mediaId,
      placement,
    ]),
  );
  const visuals: AidenRemoteVisualProjection[] = [];
  const seen = new Set<string>();
  const add = (visual: AidenRemoteVisualProjection) => {
    if (!VISUAL_ID.test(visual.id) || seen.has(visual.id)) return;
    seen.add(visual.id);
    visuals.push(visual);
  };
  for (const artifact of Array.isArray(message.htmlArtifacts) ? message.htmlArtifacts : []) {
    if (!artifact || typeof artifact.mediaId !== "string" || typeof artifact.title !== "string")
      continue;
    const placement = placements.get(artifact.mediaId);
    const snapshot = snapshots.get(artifact.mediaId);
    add({
      id: artifact.mediaId,
      kind: "html",
      title: projectedVisualTitle(artifact.title),
      ...(placement && VISUAL_TOOL_CALL_ID.test(placement.toolCallId)
        ? { toolCallId: placement.toolCallId }
        : {}),
      ...(snapshot ? { snapshotAttachmentId: snapshot } : {}),
      ...(placement?.layout === "wide" ? { layout: "wide" as const } : {}),
    });
  }
  for (const visual of parseChatUiVisuals(message.uiVisuals) ?? []) {
    const snapshot = snapshots.get(visual.id);
    const fallbackText = boundedUnicodeScalarPrefix(visual.fallbackText.trim(), 4_000).trim();
    add({
      id: visual.id,
      kind: "ui",
      title: projectedVisualTitle(visual.title),
      ...(visual.toolCallId && VISUAL_TOOL_CALL_ID.test(visual.toolCallId)
        ? { toolCallId: visual.toolCallId }
        : {}),
      ...(fallbackText ? { fallbackText } : {}),
      ...(snapshot ? { snapshotAttachmentId: snapshot } : {}),
      ...(visual.layout === "wide" ? { layout: "wide" as const } : {}),
    });
  }
  // Reply order: the order their tool calls ran in, when the timeline knows it.
  const order = new Map<string, number>();
  const timeline = resolveMessageTimeline(message, parsedTimeline);
  timeline?.steps.forEach((step, index) => {
    if (step.kind === "tool") order.set(step.toolCallId, index);
  });
  return visuals
    .map((visual, index) => ({
      visual,
      index,
      at: visual.toolCallId ? order.get(visual.toolCallId) : undefined,
    }))
    .sort(
      (left, right) =>
        (left.at ?? Number.MAX_SAFE_INTEGER) - (right.at ?? Number.MAX_SAFE_INTEGER) ||
        left.index - right.index,
    )
    .slice(0, MAX_PROJECTED_VISUALS)
    .map((entry) => entry.visual);
}

function projectMessageOutcome(
  message: ChatMessage,
  parsedTimeline: MaybeParsedTimeline = UNPARSED_TIMELINE,
): AidenRemoteMessageOutcomeProjection | undefined {
  const failure = parseProviderFailureV1(message.providerFailure);
  if (failure) {
    return {
      status: "failed",
      category: failure.category,
      attempts: failure.attempts,
      retryExhausted: failure.retryExhausted,
    };
  }
  const timeline = resolveMessageTimeline(message, parsedTimeline);
  if (timeline?.status === "failed" || timeline?.status === "cancelled") {
    return { status: timeline.status };
  }
  return undefined;
}

function projectMessageTimeline(message: ChatMessage): GenerationTimeline | undefined {
  if (message.role !== "assistant") return undefined;
  return parseGenerationTimeline(message.timeline, message.content.length);
}

/** The lineage a paired device may see; a damaged lineage is omitted. */
function projectForkLineage(
  chat: Pick<Chat, "botId" | "forkedFrom">,
  includeSummary: boolean,
): AidenRemoteChatForkLineageProjection | undefined {
  if (chat.botId) return undefined;
  const lineage = parseChatForkLineageV1(chat.forkedFrom);
  if (!lineage || !SAFE_ID.test(lineage.chatId) || !SAFE_ID.test(lineage.messageId)) {
    return undefined;
  }
  const at = new Date(lineage.at);
  if (!Number.isFinite(at.getTime())) return undefined;
  return {
    chatId: lineage.chatId,
    messageId: lineage.messageId,
    position: lineage.position,
    at: at.toISOString(),
    ...(includeSummary && lineage.summary ? { summary: projectForkSummary(lineage.summary) } : {}),
  };
}

function projectForkSummary(summary: ChatForkSummaryV1): AidenRemoteChatForkSummaryProjection {
  return {
    state: summary.state,
    afterMessageId: summary.afterMessageId,
    ...(summary.instructions ? { focus: summary.instructions } : {}),
    ...(summary.text ? { text: summary.text } : {}),
    ...(summary.state === "failed"
      ? {
          error:
            summary.error && FORK_SUMMARY_AIDEN_ERRORS.has(summary.error)
              ? summary.error
              : FORK_SUMMARY_FAILURES.generic,
        }
      : {}),
  };
}

/**
 * The chat's own model selection. Its thinking level (revision 70) belongs to
 * its model, so it is shown only with one, and never for a Bot chat.
 */
function projectChatModelSelection(
  chat: Pick<Chat, "providerId" | "model" | "thinkingLevel" | "botId">,
): { providerId?: string; modelId?: string; thinkingLevel?: GenerationThinkingLevel } {
  if (!chat.providerId || !chat.model) return {};
  return {
    providerId: chat.providerId,
    modelId: chat.model,
    ...(!chat.botId && isGenerationThinkingLevel(chat.thinkingLevel)
      ? { thinkingLevel: chat.thinkingLevel }
      : {}),
  };
}

interface ProjectedVisibleMessagePair {
  revisionItem: Record<string, unknown>;
  projected: AidenRemoteMessageProjection;
}

function projectVisibleMessagePair(
  chat: Chat,
  message: ChatMessage & { role: "user" | "assistant" },
): ProjectedVisibleMessagePair {
  const storedTimeline = projectMessageTimeline(message);
  const attachments = projectMessageAttachments(message, storedTimeline);
  const visuals = projectMessageVisuals(message, attachments, storedTimeline);
  const outcome = projectMessageOutcome(message, storedTimeline);
  const baseText = remoteMessageText(message);
  const reasoning =
    !chat.botId &&
    message.role === "assistant" &&
    message.reasoning &&
    message.reasoning.length <= 100_000
      ? message.reasoning
      : undefined;
  const htmlArtifacts =
    message.htmlArtifacts && message.htmlArtifacts.length > 0
      ? message.htmlArtifacts.map((artifact) => ({
          id: artifact.mediaId,
          title: artifact.title,
        }))
      : undefined;
  const revisionItem = {
    id: message.id,
    role: message.role,
    content: baseText,
    reasoning: reasoning ?? null,
    createdAt: message.createdAt,
    attachments,
    htmlArtifacts: htmlArtifacts ?? [],
    visuals,
    outcome: outcome ?? null,
    timeline: storedTimeline ?? null,
  };
  const allPanels = parseAppControlPanels(message.appPanels);
  // Phones understand only the v1 card topics; newer cards reach them as text.
  const phonePanels = allPanels?.filter((panel) => REMOTE_APP_CONTROL_TOPICS.has(panel.topic));
  const appPanels = phonePanels?.length ? phonePanels : undefined;
  const textOnlyPanels =
    allPanels?.filter((panel) => !REMOTE_APP_CONTROL_TOPICS.has(panel.topic)) ?? [];
  const allProposals =
    !chat.botId && message.role === "assistant"
      ? parseAppProposalRefs(message.appProposals)
      : undefined;
  // Phones understand only the rev-75 proposal kinds; newer desktop-only cards reach them as text.
  const phoneProposals = allProposals?.filter((proposal) =>
    REMOTE_APP_PROPOSAL_KINDS.has(proposal.kind),
  );
  const appProposals = phoneProposals?.length ? phoneProposals : undefined;
  const textOnlyProposals =
    allProposals?.filter((proposal) => !REMOTE_APP_PROPOSAL_KINDS.has(proposal.kind)) ?? [];
  const text = boundedUnicodeScalarPrefix(
    [
      baseText,
      ...textOnlyPanels.map((panel) => panel.fallback),
      ...textOnlyProposals.map((proposal) => proposal.fallback),
    ]
      .filter(Boolean)
      .join("\n\n"),
    200_000,
  );
  // A stored timeline can be valid for the full assistant message while
  // pointing beyond the prefix exposed to Remote. Omit it as a unit in
  // that case instead of clamping or fabricating offsets.
  const publicTimeline =
    storedTimeline && !reasoning ? withoutThinkingOffsets(storedTimeline) : storedTimeline;
  const reasoningLength = reasoning?.length ?? 0;
  const timeline = !publicTimeline
    ? undefined
    : publicTimeline.steps.every(
          (step) =>
            (step.contentOffset ?? 0) <= text.length &&
            (step.kind !== "thinking" ||
              ((step.reasoningStartOffset ?? 0) <= reasoningLength &&
                (step.reasoningEndOffset ?? 0) <= reasoningLength)),
        )
      ? publicTimeline
      : (parseGenerationTimeline(publicTimeline, text.length, reasoningLength) ?? undefined);
  const projected: AidenRemoteMessageProjection = {
    id: message.id,
    role: message.role,
    text,
    ...(reasoning ? { reasoning } : {}),
    createdAt: new Date(message.createdAt).toISOString(),
    ...(attachments.length > 0 ? { attachments } : {}),
    ...(appPanels ? { appPanels } : {}),
    ...(appProposals ? { appProposals } : {}),
    ...(htmlArtifacts ? { htmlArtifacts } : {}),
    ...(visuals.length > 0 ? { visuals } : {}),
    ...(outcome ? { outcome } : {}),
    ...(timeline ? { timeline } : {}),
    ...(message.role === "user" && !message.notice && parseChatInputSource(message.inputSource)
      ? { inputSource: "voice" as const }
      : {}),
  };
  return { revisionItem, projected };
}

function buildChatRevisionFromItems(
  chat: Chat,
  revisionItems: readonly Record<string, unknown>[],
): string {
  const hasModelSelection = Boolean(chat.providerId && chat.model);
  const forkedFrom = projectForkLineage(chat, true);
  const visibleHeader = {
    ...(forkedFrom ? { forkedFrom } : {}),
    id: chat.id,
    workspaceId: persistedChatWorkspaceId(chat.workspaceId),
    ...(chat.botId ? { botId: chat.botId } : {}),
    title: chat.title,
    providerId: hasModelSelection ? chat.providerId : null,
    model: hasModelSelection ? chat.model : null,
    // Only when present, so chats without their own level keep their revision.
    ...(projectChatModelSelection(chat).thinkingLevel ? { thinkingLevel: chat.thinkingLevel } : {}),
    createdAt: chat.createdAt,
    updatedAt: chat.updatedAt,
    messages: [],
  };
  const hash = createHash("sha256");
  // `messages: []` is always the final property, so removing `]}` produces the
  // exact JSON byte prefix of `{ ...visibleHeader, messages: revisionItems }`.
  hash.update(JSON.stringify(visibleHeader).slice(0, -2));
  for (let index = 0; index < revisionItems.length; index += 1) {
    if (index > 0) hash.update(",");
    const serialized = JSON.stringify(revisionItems[index]);
    hash.update(serialized === undefined ? "null" : serialized);
  }
  hash.update("]}");
  return `rev_${hash.digest("base64url")}`;
}

function chatRevision(
  chat: Chat,
  visibleMessages?: readonly (ChatMessage & { role: "user" | "assistant" })[],
): string {
  const items = (visibleMessages ?? visibleChatMessages(chat)).map((message) => {
    const storedTimeline = projectMessageTimeline(message);
    const attachments = projectMessageAttachments(message, storedTimeline);
    return {
      id: message.id,
      role: message.role,
      content: remoteMessageText(message),
      reasoning:
        !chat.botId &&
        message.role === "assistant" &&
        message.reasoning &&
        message.reasoning.length <= 100_000
          ? message.reasoning
          : null,
      createdAt: message.createdAt,
      attachments,
      htmlArtifacts: (message.htmlArtifacts ?? []).map((artifact) => ({
        id: artifact.mediaId,
        title: artifact.title,
      })),
      visuals: projectMessageVisuals(message, attachments, storedTimeline),
      outcome: projectMessageOutcome(message, storedTimeline) ?? null,
      timeline: storedTimeline ?? null,
    };
  });
  return buildChatRevisionFromItems(chat, items);
}

function chatPanelsHash(chat: Chat): string {
  let hasAny = false;
  let hash: ReturnType<typeof createHash> | null = null;
  for (let i = 0; i < chat.messages.length; i += 1) {
    const m = chat.messages[i]!;
    if (m.appPanels === undefined && m.appProposals === undefined) continue;
    if (!hash) {
      hash = createHash("sha256");
      hasAny = true;
    }
    hash.update(JSON.stringify([i, m.id, m.appPanels ?? null, m.appProposals ?? null]));
  }
  return hasAny && hash ? hash.digest("base64url") : "0";
}

function chatCacheFingerprint(chat: Chat): string {
  const hash = createHash("sha256");
  hash.update(
    JSON.stringify([
      chat.id,
      chat.workspaceId,
      chat.botId ?? null,
      chat.title,
      chat.providerId ?? null,
      chat.model ?? null,
      chat.thinkingLevel ?? null,
      chat.createdAt,
      chat.updatedAt,
      chat.forkedFrom ?? null,
    ]),
  );
  for (const m of chat.messages) {
    hash.update("\n");
    hash.update(
      JSON.stringify([
        m.id,
        m.role,
        m.content,
        m.reasoning ?? null,
        m.createdAt,
        m.notice ?? null,
        m.attachments ?? null,
        m.imagePlacements ?? null,
        m.htmlArtifacts ?? null,
        m.htmlArtifactPlacements ?? null,
        m.uiVisuals ?? null,
        m.visualSnapshots ?? null,
        m.providerFailure ?? null,
        m.timeline ?? null,
        m.inputSource ?? null,
        m.appPanels ?? null,
        m.appProposals ?? null,
      ]),
    );
  }
  return hash.digest("base64url");
}

/**
 * O(1) key for a token-bearing chat. The store rotates `summaryRevision` on
 * every committed chat write (`writeChatAndMeta` in chat-store-core.ts), so a
 * projected-field change always changes this key; chats without a valid token
 * keep the full-content fingerprint.
 */
function chatCacheKey(chat: Chat): string {
  if (isChatSummaryRevision(chat.summaryRevision)) {
    const last = chat.messages[chat.messages.length - 1];
    return `rev:${JSON.stringify([
      chat.summaryRevision,
      chat.id,
      chat.workspaceId ?? null,
      chat.botId ?? null,
      chat.title,
      chat.providerId ?? null,
      chat.model ?? null,
      chat.thinkingLevel ?? null,
      chat.createdAt,
      chat.updatedAt,
      chat.forkedFrom ?? null,
      chat.messages.length,
      last?.id ?? null,
      last?.createdAt ?? null,
    ])}`;
  }
  return `fp:${chatCacheFingerprint(chat)}`;
}

interface CachedChatProjection {
  cacheKey: string;
  revision: string;
  panelsHash: string;
  projectedMessages: readonly AidenRemoteMessageProjection[];
  visibleIndexById: ReadonlyMap<string, number>;
  estimatedBytes: number;
}

/** Bounded recursive byte estimator for projected JSON fields (timelines, app panels/proposals). */
function estimateUnknownBytes(value: unknown, depth = 0): number {
  if (value === null || value === undefined) return 0;
  const kind = typeof value;
  if (kind === "string") return (value as string).length * 2;
  if (kind === "number" || kind === "boolean" || kind === "bigint") return 8;
  if (kind !== "object") return 0;
  if (depth >= 12) return 256;
  if (Array.isArray(value)) {
    let bytes = 32;
    for (let i = 0; i < value.length; i += 1) {
      bytes += estimateUnknownBytes(value[i], depth + 1);
    }
    return bytes;
  }
  let bytes = 64;
  const record = value as Record<string, unknown>;
  for (const key in record) {
    if (!Object.prototype.hasOwnProperty.call(record, key)) continue;
    bytes += key.length * 2 + estimateUnknownBytes(record[key], depth + 1);
  }
  return bytes;
}

/** Fast upper-bound byte estimate for a cached remote chat projection in main-process V8 heap. */
function estimateCachedChatProjectionBytes(
  cacheKey: string,
  revision: string,
  panelsHash: string,
  projectedMessages: readonly AidenRemoteMessageProjection[],
  visibleIndexById: ReadonlyMap<string, number>,
): number {
  let bytes =
    256 +
    (cacheKey.length + revision.length + panelsHash.length) * 2 +
    VISIBLE_INDEX_MAP_BASE_BYTES +
    visibleIndexById.size * VISIBLE_INDEX_MAP_ENTRY_BYTES;
  for (let i = 0; i < projectedMessages.length; i += 1) {
    const message = projectedMessages[i]!;
    bytes += 256 + (message.id.length + message.text.length + message.createdAt.length) * 2;
    if (message.reasoning) bytes += message.reasoning.length * 2;
    if (message.attachments) {
      for (let j = 0; j < message.attachments.length; j += 1) {
        const attachment = message.attachments[j]!;
        bytes +=
          128 +
          (attachment.id.length +
            attachment.name.length +
            attachment.mimeType.length +
            (attachment.toolCallId?.length ?? 0)) *
            2;
      }
    }
    if (message.htmlArtifacts) {
      for (let j = 0; j < message.htmlArtifacts.length; j += 1) {
        const artifact = message.htmlArtifacts[j]!;
        bytes += 64 + (artifact.id.length + artifact.title.length) * 2;
      }
    }
    if (message.visuals) {
      for (let j = 0; j < message.visuals.length; j += 1) {
        const visual = message.visuals[j]!;
        bytes +=
          128 +
          (visual.id.length +
            visual.title.length +
            (visual.fallbackText?.length ?? 0) +
            (visual.toolCallId?.length ?? 0) +
            (visual.snapshotAttachmentId?.length ?? 0)) *
            2;
      }
    }
    if (message.outcome) bytes += 96;
    if (message.timeline) bytes += estimateUnknownBytes(message.timeline);
    if (message.appPanels) bytes += estimateUnknownBytes(message.appPanels);
    if (message.appProposals) bytes += estimateUnknownBytes(message.appProposals);
  }
  return bytes;
}

/** Bump when the projected chat or window wire shape changes without a contract revision bump. */
const CHAT_READ_PROJECTION_SCHEMA = "chat:v2";

/**
 * Deterministic weak ETag computed from the chat's revision, wire/schema
 * versions, and projection inputs *before* projecting messages or calling
 * `JSON.stringify` on a multi-megabyte payload.
 */
function chatReadEtag(
  chat: Chat,
  revision: string,
  options: {
    titlePending: boolean;
    before?: string;
    limit?: number;
    appControls: boolean;
    appProposals?: boolean;
    precomputedPanelsHash?: string;
  },
): string {
  const panels = options.precomputedPanelsHash ?? chatPanelsHash(chat);
  const composite = [
    CHAT_READ_PROJECTION_SCHEMA,
    `p${AIDEN_REMOTE_PROTOCOL_VERSION}`,
    `r${AIDEN_REMOTE_CONTRACT_REVISION}`,
    revision,
    options.titlePending ? "1" : "0",
    options.before ?? "",
    options.limit ?? "all",
    options.appControls ? "1" : "0",
    options.appProposals ? "1" : "0",
    panels,
  ].join(":");
  return `W/"${createHash("sha256").update(composite).digest("base64url")}"`;
}

export type AidenRemoteConditionalRead<T> =
  | { etag: string; notModified: true }
  | { etag: string; notModified: false; value: T };

/** Weak comparison (RFC 9110 §13.1.2) of `If-None-Match` against the response ETag. */
export function ifNoneMatchSatisfied(header: string | string[] | undefined, etag: string): boolean {
  if (!header) return false;
  const opaque = etag.replace(/^W\//u, "");
  const raw = Array.isArray(header) ? header.join(",") : header;
  return raw
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part.length > 0)
    .some((member) => member === "*" || member.replace(/^W\//u, "") === opaque);
}

interface CachedSummaryEntry {
  /** Immutable validated static metadata row and the raw `ChatMeta` inputs it came from. */
  readonly row: SafeSummaryRow;
  readonly rawWorkspaceId: string | undefined;
  readonly rawTitle: string;
  readonly rawCreatedAt: number;
  readonly rawUpdatedAt: number;
  readonly rawSummaryRevision: string | undefined;
  readonly rawLastAssistantAt: number | undefined;
  readonly rawLastAssistantSequence: number | undefined;
  readonly rawLastAssistantMessageId: string | undefined;
  readonly rawLastAssistantFailed: boolean | undefined;
  readonly hasForkedFrom: boolean;
  /** Latest frozen wire projection and the exact row + dynamic inputs that produced it. */
  projectedRow: SafeSummaryRow | undefined;
  projection: AidenRemoteChatSummaryProjection | undefined;
  active: boolean;
  rowState: ChatRowState;
  unread: boolean;
  titlePending: boolean;
  attentionSince: number | undefined;
  runStartedAt: number | undefined;
  triageRevision: number | undefined;
  pinnedAt: number | undefined;
  doneAt: number | undefined;
  snoozedUntil: number | undefined;
  snoozedActive: boolean;
  lastSeenGeneration: number;
}

function metaMatchesCachedSummary(meta: Readonly<ChatMeta>, cached: CachedSummaryEntry): boolean {
  return (
    meta.owner === undefined &&
    meta.botId === undefined &&
    meta.ephemeral !== true &&
    meta.workspaceId === cached.rawWorkspaceId &&
    meta.title === cached.rawTitle &&
    meta.createdAt === cached.rawCreatedAt &&
    meta.updatedAt === cached.rawUpdatedAt &&
    meta.summaryRevision === cached.rawSummaryRevision &&
    meta.lastAssistantAt === cached.rawLastAssistantAt &&
    meta.lastAssistantSequence === cached.rawLastAssistantSequence &&
    meta.lastAssistantMessageId === cached.rawLastAssistantMessageId &&
    meta.lastAssistantFailed === cached.rawLastAssistantFailed &&
    meta.forkedFrom === undefined &&
    !cached.hasForkedFrom
  );
}

/** Newest first, then by id, exactly as `/chat-summaries` orders them. */
function compareSafeSummaryRows(left: SafeSummaryRow, right: SafeSummaryRow): number {
  const byUpdatedAt = right.updatedAtMs - left.updatedAtMs;
  if (byUpdatedAt !== 0) return byUpdatedAt;
  return left.id < right.id ? -1 : left.id > right.id ? 1 : 0;
}

/** Fast transcript-free validity predicate matching `safeSummaryMetadata(meta) !== null`. */
function isSafeSummaryMetadata(meta: Readonly<ChatMeta>): boolean {
  const workspaceId = persistedChatWorkspaceId(meta.workspaceId);
  return (
    chatSurface(meta) === "regular" &&
    SAFE_ID.test(meta.id) &&
    SAFE_ID.test(workspaceId) &&
    isValidDateMs(meta.createdAt) &&
    isValidDateMs(meta.updatedAt) &&
    meta.updatedAt >= meta.createdAt
  );
}

function safeSummaryMetadata(meta: Readonly<ChatMeta>): SafeSummaryRow | null {
  const workspaceId = persistedChatWorkspaceId(meta.workspaceId);
  if (
    chatSurface(meta) !== "regular" ||
    !SAFE_ID.test(meta.id) ||
    !SAFE_ID.test(workspaceId) ||
    !isValidDateMs(meta.createdAt) ||
    !isValidDateMs(meta.updatedAt) ||
    meta.updatedAt < meta.createdAt
  ) {
    return null;
  }
  const forkedFrom = projectForkLineage(meta, false);
  const updatedAtMs = Math.trunc(meta.updatedAt) || 0;
  return {
    id: meta.id,
    workspaceId,
    title: boundedUnicodeScalarPrefix(meta.title, 1_024),
    createdAt: new Date(meta.createdAt).toISOString(),
    updatedAt: new Date(updatedAtMs).toISOString(),
    updatedAtMs,
    revision: chatSummaryRevision(meta),
    ...(forkedFrom ? { forkedFrom } : {}),
    ...(typeof meta.lastAssistantAt === "number" && Number.isSafeInteger(meta.lastAssistantAt)
      ? {
          lastAssistantAt: meta.lastAssistantAt,
          lastAssistantSequence: meta.lastAssistantSequence,
          ...(meta.lastAssistantMessageId && SAFE_ID.test(meta.lastAssistantMessageId)
            ? { lastAssistantMessageId: meta.lastAssistantMessageId }
            : {}),
          ...(meta.lastAssistantFailed === true ? { lastAssistantFailed: true } : {}),
        }
      : {}),
  };
}

/**
 * Phones draw a follow-up notice as one readable line; its full text (with
 * fenced command output) stays model-facing on the Mac.
 */
function remoteMessageText(message: ChatMessage): string {
  const notice = message.role === "user" ? parseAgentNoticeV1(message.notice) : undefined;
  return notice ? agentNoticeDisplayText(notice) : message.content;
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

function forkLineagesEqual(
  left: AidenRemoteChatSummaryProjection["forkedFrom"],
  right: AidenRemoteChatSummaryProjection["forkedFrom"],
): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.chatId === right.chatId &&
    left.messageId === right.messageId &&
    left.position === right.position &&
    left.at === right.at
  );
}

function summaryProjectionsEqual(
  left: AidenRemoteChatSummaryProjection,
  right: AidenRemoteChatSummaryProjection,
): boolean {
  return (
    left.id === right.id &&
    left.workspaceId === right.workspaceId &&
    left.title === right.title &&
    left.titlePending === right.titlePending &&
    left.createdAt === right.createdAt &&
    left.updatedAt === right.updatedAt &&
    left.revision === right.revision &&
    left.activity === right.activity &&
    left.rowState === right.rowState &&
    left.unread === right.unread &&
    left.lastRunFailed === right.lastRunFailed &&
    left.lastAssistantMessageId === right.lastAssistantMessageId &&
    left.attentionSince === right.attentionSince &&
    left.runStartedAt === right.runStartedAt &&
    left.lastAssistantAt === right.lastAssistantAt &&
    left.triageRevision === right.triageRevision &&
    left.pinnedAt === right.pinnedAt &&
    left.doneAt === right.doneAt &&
    left.snoozedUntil === right.snoozedUntil &&
    left.inboxBucket === right.inboxBucket &&
    left.inboxSortAt === right.inboxSortAt &&
    forkLineagesEqual(left.forkedFrom, right.forkedFrom)
  );
}

function visibleChatMessages(chat: Chat): (ChatMessage & { role: "user" | "assistant" })[] {
  return chat.messages.filter(
    (message): message is ChatMessage & { role: "user" | "assistant" } =>
      message.role === "user" || message.role === "assistant",
  );
}

function resolveMessagesWindowCursor(
  chat: Chat,
  before: string | undefined,
): { visible: (ChatMessage & { role: "user" | "assistant" })[]; end: number } {
  const visible = visibleChatMessages(chat);
  if (before === undefined) {
    return { visible, end: visible.length };
  }
  const end = visible.findIndex((message) => message.id === before);
  if (end < 0) {
    throw new AidenRemoteServiceError(
      "revision_conflict",
      "That message is no longer in this chat. Reload the newest window.",
      409,
    );
  }
  return { visible, end };
}

/** Drop presentation-only reasoning from a message copy, keeping its timeline valid. */
function withoutReasoningCopy(message: AidenRemoteMessageProjection): AidenRemoteMessageProjection {
  if (!message.reasoning) return message;
  const { reasoning: _omitted, ...rest } = message;
  return {
    ...rest,
    ...(rest.timeline ? { timeline: withoutThinkingOffsets(rest.timeline) } : {}),
  };
}

function projectChatHeader<
  Middle extends Record<string, unknown> = Record<never, never>,
  AfterTimestamps extends Record<string, unknown> = Record<never, never>,
>(
  chat: Chat,
  options: { titlePending?: boolean },
  middle: Middle = {} as Middle,
  afterTimestamps: AfterTimestamps = {} as AfterTimestamps,
) {
  const forkedFrom = projectForkLineage(chat, true);
  return {
    workspaceId: persistedChatWorkspaceId(chat.workspaceId),
    ...(chat.botId ? { botId: chat.botId } : {}),
    title: boundedUnicodeScalarPrefix(chat.title, 1_024),
    ...projectChatModelSelection(chat),
    ...middle,
    createdAt: new Date(chat.createdAt).toISOString(),
    updatedAt: new Date(chat.updatedAt).toISOString(),
    ...afterTimestamps,
    ...(options.titlePending === true ? { titlePending: true as const } : {}),
    ...(forkedFrom ? { forkedFrom } : {}),
  };
}

export interface AidenRemoteChatMessagesWindow {
  chatId: string;
  revision: string;
  /** Oldest first, ending just before `before` (or at the newest message). */
  messages: AidenRemoteMessageProjection[];
  /** Older visible messages exist before the first returned message. */
  hasOlder: boolean;
  /**
   * Additive (contract revision 23, `chat-messages-window-metadata-v1`): the
   * chat's mutable metadata, exactly as `GET /chats/{chatId}` projects it, so
   * a windowed reader learns renames and model changes without reading the
   * whole transcript. `revision` covers these fields as well as the messages.
   */
  workspaceId: string;
  botId?: string;
  title: string;
  providerId?: string;
  modelId?: string;
  /** Additive (protocol revision 70): the chat's own thinking level, with its model. */
  thinkingLevel?: GenerationThinkingLevel;
  createdAt: string;
  updatedAt: string;
  titlePending?: true;
  /** Additive (protocol revision 21): present on a fork, with its summary. */
  forkedFrom?: AidenRemoteChatForkLineageProjection;
}

/**
 * One page of a chat's visible messages (`chat-messages-window-v1`). The page
 * ends just before `before`, holds at most `limit` messages, and drops its
 * oldest messages (then reasoning) to stay within the 1 MiB JSON budget, so a
 * chat too large for `GET /chats/{chatId}` stays readable page by page.
 */
export function projectAidenRemoteChatMessagesWindow(
  chat: Chat,
  input: { before?: string; limit: number },
  options: {
    titlePending?: boolean;
    precomputedRevision?: string;
    precomputedProjectedMessages?: readonly AidenRemoteMessageProjection[];
    precomputedCursor?: {
      visible: readonly (ChatMessage & { role: "user" | "assistant" })[];
      end: number;
    };
  } = {},
): AidenRemoteChatMessagesWindow {
  let end: number;
  let visible: readonly (ChatMessage & { role: "user" | "assistant" })[] | undefined;
  if (options.precomputedCursor) {
    visible = options.precomputedCursor.visible;
    end = options.precomputedCursor.end;
  } else if (options.precomputedProjectedMessages && input.before === undefined) {
    end = options.precomputedProjectedMessages.length;
  } else {
    ({ visible, end } = resolveMessagesWindowCursor(chat, input.before));
  }
  let first = Math.max(0, end - input.limit);
  try {
    let messages: AidenRemoteMessageProjection[];
    let revision = options.precomputedRevision;
    if (options.precomputedProjectedMessages) {
      messages = options.precomputedProjectedMessages.slice(first, end);
      revision ??= chatRevision(chat, visible);
    } else if (revision) {
      messages = visible!
        .slice(first, end)
        .map((message) => projectVisibleMessagePair(chat, message).projected);
    } else {
      const pairs = visible!.map((message) => projectVisibleMessagePair(chat, message));
      revision = buildChatRevisionFromItems(
        chat,
        pairs.map((pair) => pair.revisionItem),
      );
      messages = pairs.slice(first, end).map((pair) => pair.projected);
    }
    const window: AidenRemoteChatMessagesWindow = {
      chatId: chat.id,
      revision,
      messages,
      hasOlder: first > 0,
      ...projectChatHeader(chat, options),
    };
    let bytes = Buffer.byteLength(JSON.stringify(window), "utf8");
    let dropped = 0;
    while (bytes > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES && dropped < messages.length - 1) {
      // Each removed leading message also removes its following comma.
      bytes -= Buffer.byteLength(JSON.stringify(messages[dropped]), "utf8") + 1;
      if (dropped === 0 && !window.hasOlder) bytes -= 1; // false becomes true.
      dropped += 1;
    }
    if (dropped) {
      window.hasOlder = true;
      messages.splice(0, dropped);
      first += dropped;
    }
    if (bytes > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES && messages[0]?.reasoning) {
      messages[0] = withoutReasoningCopy(messages[0]);
      bytes = Buffer.byteLength(JSON.stringify(window), "utf8");
    }
    if (bytes > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES) {
      throw new AidenRemoteServiceError(
        "payload_too_large",
        "This message exceeds the Aiden Remote JSON limit.",
        413,
      );
    }
    window.hasOlder = first > 0;
    return window;
  } catch (error) {
    if (error instanceof AidenRemoteServiceError) throw error;
    throw new AidenRemoteServiceError(
      "internal_error",
      "Aiden could not safely project this chat.",
      500,
    );
  }
}

export function projectAidenRemoteChat(
  chat: Chat,
  options: {
    titlePending?: boolean;
    precomputedRevision?: string;
    precomputedProjectedMessages?: readonly AidenRemoteMessageProjection[];
    precomputedVisibleMessages?: readonly (ChatMessage & { role: "user" | "assistant" })[];
  } = {},
): AidenRemoteChatProjection {
  try {
    let messages: AidenRemoteMessageProjection[];
    let revision = options.precomputedRevision;
    if (options.precomputedProjectedMessages) {
      if (options.precomputedProjectedMessages.length > AIDEN_REMOTE_MAX_CHAT_MESSAGES) {
        throw new AidenRemoteServiceError(
          "payload_too_large",
          "This chat exceeds the Aiden Remote message limit.",
          413,
        );
      }
      messages = [...options.precomputedProjectedMessages];
      revision ??= chatRevision(chat, options.precomputedVisibleMessages);
    } else {
      const visibleMessages = options.precomputedVisibleMessages ?? visibleChatMessages(chat);
      if (visibleMessages.length > AIDEN_REMOTE_MAX_CHAT_MESSAGES) {
        throw new AidenRemoteServiceError(
          "payload_too_large",
          "This chat exceeds the Aiden Remote message limit.",
          413,
        );
      }
      const pairs = visibleMessages.map((message) => projectVisibleMessagePair(chat, message));
      messages = pairs.map((pair) => pair.projected);
      revision ??= buildChatRevisionFromItems(
        chat,
        pairs.map((pair) => pair.revisionItem),
      );
    }
    const projection: AidenRemoteChatProjection = {
      id: chat.id,
      ...projectChatHeader(chat, options, { messages }, { revision }),
    };
    // Reasoning is optional presentation data. Keep the existing chat available
    // when several otherwise valid assistant messages exceed the response cap.
    let responseBytes = Buffer.byteLength(JSON.stringify(projection), "utf8");
    for (
      let index = projection.messages.length - 1;
      index >= 0 && responseBytes > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES;
      index -= 1
    ) {
      const message = projection.messages[index]!;
      if (!message.reasoning) continue;
      const previousBytes = Buffer.byteLength(JSON.stringify(message), "utf8");
      const stripped = withoutReasoningCopy(message);
      projection.messages[index] = stripped;
      responseBytes -= previousBytes - Buffer.byteLength(JSON.stringify(stripped), "utf8");
    }
    if (responseBytes > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES) {
      throw new AidenRemoteServiceError(
        "payload_too_large",
        "This response exceeds the Aiden Remote JSON limit.",
        413,
      );
    }
    // aiden-remote-protocol.ts refers back to this projection with an erased
    // `import type`; keep this as the only runtime dependency direction.
    parseAidenRemoteChatProjection(projection, "Aiden Remote Chat projection");
    return projection;
  } catch (error) {
    if (error instanceof AidenRemoteServiceError) throw error;
    throw new AidenRemoteServiceError(
      "internal_error",
      "Aiden could not safely project this chat.",
      500,
    );
  }
}

function parseCreate(input: unknown): {
  workspaceId: string;
  providerId?: string;
  model?: string;
  noWorkspace?: true;
} {
  const record = isRecord(input) ? input : null;
  if (
    !record ||
    !hasExactKeys(record, ["workspaceId"], ["providerId", "modelId", "noWorkspace"]) ||
    !boundedString(record.workspaceId, 128) ||
    (record.noWorkspace !== undefined && record.noWorkspace !== true) ||
    (record.providerId !== undefined && !boundedString(record.providerId, 256)) ||
    (record.modelId !== undefined && !boundedString(record.modelId, 256))
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The chat creation request is invalid.",
      400,
    );
  }
  return {
    workspaceId: safeId(record.workspaceId, "workspace"),
    ...(typeof record.providerId === "string" ? { providerId: record.providerId } : {}),
    ...(typeof record.modelId === "string" ? { model: record.modelId } : {}),
    ...(record.noWorkspace === true ? { noWorkspace: true as const } : {}),
  };
}

function parseTitle(input: unknown): string {
  const record = isRecord(input) ? input : null;
  if (!record || !hasExactKeys(record, ["title"]) || !boundedString(record.title, 200)) {
    throw new AidenRemoteServiceError("invalid_request", "The chat title is invalid.", 400);
  }
  const title = record.title.trim();
  if (!title) {
    throw new AidenRemoteServiceError("invalid_request", "The chat title is invalid.", 400);
  }
  return title;
}

function parseMove(input: unknown): { workspaceId: string; confirmedForeground: true } {
  const record = isRecord(input) ? input : null;
  if (
    !record ||
    !hasExactKeys(record, ["workspaceId", "confirmedForeground"]) ||
    !boundedString(record.workspaceId, 128) ||
    record.confirmedForeground !== true
  ) {
    throw new AidenRemoteServiceError("invalid_request", "The chat move request is invalid.", 400);
  }
  return { workspaceId: safeId(record.workspaceId, "workspace"), confirmedForeground: true };
}

type ParsedFork =
  | {
      messageId: string;
      position: ChatForkPosition;
      summary?: { instructions?: string };
      continueIn?: undefined;
    }
  | {
      continueIn: { workspaceId: string };
      messageId?: undefined;
      position?: undefined;
      summary?: undefined;
    };

function parseFork(input: unknown): ParsedFork {
  const record = isRecord(input) ? input : null;
  if (record && Object.prototype.hasOwnProperty.call(record, "continueIn")) {
    // Revision 64: the whole conversation, into another workspace.
    const continueIn = isRecord(record.continueIn) ? record.continueIn : null;
    if (
      !hasExactKeys(record, ["continueIn"]) ||
      !continueIn ||
      !hasExactKeys(continueIn, ["workspaceId"]) ||
      !boundedString(continueIn.workspaceId, 128) ||
      !SAFE_ID.test(continueIn.workspaceId)
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat fork request is invalid.",
        400,
      );
    }
    return { continueIn: { workspaceId: continueIn.workspaceId } };
  }
  const summary =
    record?.summary === undefined ? undefined : isRecord(record.summary) ? record.summary : null;
  const focus = summary?.focus;
  if (
    !record ||
    !hasExactKeys(record, ["messageId", "position"], ["summary"]) ||
    !boundedString(record.messageId, 128) ||
    !SAFE_ID.test(record.messageId) ||
    (record.position !== "after" && record.position !== "before") ||
    (record.summary !== undefined && (!summary || !hasExactKeys(summary, [], ["focus"]))) ||
    (focus !== undefined &&
      (typeof focus !== "string" ||
        !focus.trim() ||
        focus.length > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS))
  ) {
    throw new AidenRemoteServiceError("invalid_request", "The chat fork request is invalid.", 400);
  }
  return {
    messageId: record.messageId,
    position: record.position,
    ...(summary
      ? { summary: typeof focus === "string" ? { instructions: focus.trim() } : {} }
      : {}),
  };
}

/** The largest projection staging can return for a stored attachment. */
function largestStagedAttachment(attachment: Attachment): AidenRemoteAttachmentProjection {
  return {
    id: `att_${"x".repeat(43)}`,
    name: attachment.name,
    mimeType: attachment.mimeType,
    kind: attachment.kind,
    size: Number.MAX_SAFE_INTEGER,
    expiresAt: new Date(8.64e15).toISOString(),
  };
}

function forkRemoteError(error: ChatForkError): AidenRemoteServiceError {
  switch (error.code) {
    case "busy":
      return new AidenRemoteServiceError("operation_in_progress", error.message, 409, true);
    case "not_found":
    case "message_not_found":
      return new AidenRemoteServiceError("not_found", error.message, 404);
    case "ineligible":
      return new AidenRemoteServiceError("invalid_request", error.message, 400);
    case "too_large":
      return new AidenRemoteServiceError("payload_too_large", error.message, 413);
    case "unavailable":
      return new AidenRemoteServiceError("operation_in_progress", error.message, 409);
    case "folder_missing":
      // The same code as a turn in a chat whose folder is gone, without details:
      // nothing is in progress, and another workspace may still work.
      return new AidenRemoteServiceError("workspace_unavailable", error.message, 409);
  }
}

/** `POST /chats/{chatId}/fork` (`chat-fork-v1`). */
export interface AidenRemoteChatForkResult {
  chat: AidenRemoteChatProjection;
  /**
   * A `before` fork leaves the chosen prompt out so it can be edited. Its text
   * and any attachments that still fit come back for the composer; the
   * attachments are held for this device like fresh uploads.
   */
  prefill?: { text: string; attachments?: AidenRemoteAttachmentProjection[] };
}

function parseMarkRead(input: unknown): { throughMessageId?: string } {
  const record = isRecord(input) ? input : null;
  if (
    !record ||
    !hasExactKeys(record, hasOwnKey(record, "throughMessageId") ? ["throughMessageId"] : []) ||
    (hasOwnKey(record, "throughMessageId") && !boundedString(record.throughMessageId, 128))
  ) {
    throw new AidenRemoteServiceError("invalid_request", "The chat read request is invalid.", 400);
  }
  return hasOwnKey(record, "throughMessageId")
    ? { throughMessageId: safeId(record.throughMessageId as string, "message") }
    : {};
}

const RFC3339_TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?(?:Z|[+-]\d{2}:\d{2})$/u;

/**
 * `POST /chats/{chatId}/triage` body: `{pinned?, done?, snoozeUntil?, ifRevision?}`.
 * The acting device computes a snooze preset on its own clock and sends the
 * absolute time; `snoozeUntil: null` wakes the chat.
 */
export function parseAidenRemoteChatTriage(input: unknown): {
  patch: ChatTriagePatch;
  ifRevision?: number;
} {
  const invalid = () =>
    new AidenRemoteServiceError("invalid_request", "The chat triage request is invalid.", 400);
  const record = isRecord(input) ? input : null;
  if (
    !record ||
    !hasExactKeys(record, [], ["pinned", "done", "snoozeUntil", "restoreDoneAt", "ifRevision"])
  )
    throw invalid();
  const patch: ChatTriagePatch = {};
  if (hasOwnKey(record, "pinned")) {
    if (typeof record.pinned !== "boolean") throw invalid();
    patch.pinned = record.pinned;
  }
  if (hasOwnKey(record, "done")) {
    if (typeof record.done !== "boolean") throw invalid();
    patch.done = record.done;
  }
  if (hasOwnKey(record, "restoreDoneAt")) {
    const value = record.restoreDoneAt;
    if (
      patch.done !== true ||
      !hasOwnKey(record, "ifRevision") ||
      typeof value !== "string" ||
      value.length > 40 ||
      !RFC3339_TIME.test(value)
    )
      throw invalid();
    patch.restoreDoneAt = Date.parse(value);
    if (!Number.isSafeInteger(patch.restoreDoneAt) || patch.restoreDoneAt < 0) throw invalid();
  }
  if (hasOwnKey(record, "snoozeUntil")) {
    const value = record.snoozeUntil;
    if (value === null) patch.snoozeUntil = null;
    else {
      if (typeof value !== "string" || value.length > 40 || !RFC3339_TIME.test(value))
        throw invalid();
      const at = Date.parse(value);
      if (!Number.isSafeInteger(at) || at <= 0) throw invalid();
      patch.snoozeUntil = at;
    }
  }
  if (Object.keys(patch).length === 0) throw invalid();
  if (!hasOwnKey(record, "ifRevision")) return { patch };
  const ifRevision = record.ifRevision;
  if (typeof ifRevision !== "number" || !Number.isSafeInteger(ifRevision) || ifRevision < 0)
    throw invalid();
  return { patch, ifRevision };
}

function hasOwnKey(record: Record<string, unknown>, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(record, key);
}

function parseTurn(input: unknown): {
  text: string;
  providerId?: string;
  modelId?: string;
  thinkingLevel?: ChatStartParams["thinkingLevel"];
  attachmentIds?: string[];
  skill?: SkillInvocationV1;
  saveSelection?: true;
} {
  const record = isRecord(input) ? input : null;
  const attachmentIds = record?.attachmentIds;
  const structurallyValidAttachmentIds =
    attachmentIds === undefined ||
    (Array.isArray(attachmentIds) &&
      attachmentIds.length > 0 &&
      attachmentIds.length <= MAX_AIDEN_REMOTE_ATTACHMENTS_PER_TURN &&
      attachmentIds.every((value) => typeof value === "string"));
  if (
    !record ||
    !hasExactKeys(
      record,
      ["text"],
      ["providerId", "modelId", "thinkingLevel", "attachmentIds", "skill", "saveSelection"],
    ) ||
    typeof record.text !== "string" ||
    Array.from(record.text).length > 200_000 ||
    (!record.text.trim() && (!Array.isArray(attachmentIds) || attachmentIds.length === 0)) ||
    (record.providerId !== undefined && !boundedString(record.providerId, 256)) ||
    (record.modelId !== undefined && !boundedString(record.modelId, 256)) ||
    (record.thinkingLevel !== undefined && !isGenerationThinkingLevel(record.thinkingLevel)) ||
    (record.saveSelection !== undefined && typeof record.saveSelection !== "boolean") ||
    !structurallyValidAttachmentIds
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The turn must contain bounded text or valid attachment references.",
      400,
    );
  }
  let skill: SkillInvocationV1 | undefined;
  if (record.skill !== undefined) {
    try {
      skill = parseSkillInvocationV1(record.skill);
    } catch {
      throw new AidenRemoteServiceError("invalid_request", "The skill invocation is invalid.", 400);
    }
  }
  return {
    text: record.text,
    ...(typeof record.providerId === "string" ? { providerId: record.providerId } : {}),
    ...(typeof record.modelId === "string" ? { modelId: record.modelId } : {}),
    ...(isGenerationThinkingLevel(record.thinkingLevel)
      ? { thinkingLevel: record.thinkingLevel }
      : {}),
    ...(Array.isArray(attachmentIds) ? { attachmentIds: [...attachmentIds] as string[] } : {}),
    ...(skill ? { skill } : {}),
    ...(record.saveSelection === true ? { saveSelection: true as const } : {}),
  };
}

/** Maps skill-lease failures onto the remote error vocabulary exactly once. */
function skillInvocationRemoteError(error: unknown): AidenRemoteServiceError {
  if (error instanceof AidenRemoteServiceError) return error;
  if (error instanceof SkillInvocationError) {
    if (error.code === "instructions_too_large") {
      return new AidenRemoteServiceError("payload_too_large", error.message, 413);
    }
    if (error.code === "turn_unavailable") {
      return new AidenRemoteServiceError("rate_limited", error.message, 429, true);
    }
    if (error.code === "invalid_reference") {
      return new AidenRemoteServiceError("invalid_request", error.message, 400);
    }
    return new AidenRemoteServiceError("skill_unavailable", error.message, 409);
  }
  return new AidenRemoteServiceError(
    "internal_error",
    "The skill could not be prepared. Try again.",
    500,
    true,
  );
}

/** Maps append/skill reservation failures onto the remote error vocabulary. */
function turnReservationRemoteError(error: unknown): AidenRemoteServiceError {
  if (error instanceof SkillInvocationError) return skillInvocationRemoteError(error);
  return new AidenRemoteServiceError(
    "rate_limited",
    error instanceof Error ? error.message : "This message turn is no longer available.",
    429,
    true,
  );
}

function ephemeralOwner(deviceId: string, operationId: string): ChatGenerationOwner {
  const destroyed = false;
  const listeners = new Set<() => void>();
  return {
    id: 0,
    documentId: `remote-chat:${createHash("sha256").update(`${deviceId}:${operationId}`).digest("base64url")}`,
    isDestroyed: () => destroyed,
    send: () => undefined,
    onInvalidated: (listener) => {
      if (destroyed) listener();
      else listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

function assertChatRevision(
  expected: string,
  chat: Chat,
  resolveRevision: (chat: Chat) => string,
): void {
  if (expected === chatSummaryRevision(chat)) return;
  const currentRevision = resolveRevision(chat);
  try {
    assertRevision(expected, currentRevision);
  } catch {
    throw new AidenRemoteServiceError(
      "revision_conflict",
      "The chat changed. Refresh it before trying again.",
      409,
      false,
      { currentRevision },
    );
  }
}

/** What an older Mac sees when it sends to a Bot through the workspace chat routes. */
export const AIDEN_REMOTE_LEGACY_BOT_TURN_MESSAGE =
  "Update Aiden on this device to chat with this Bot. Bots now keep one conversation on the computer that runs them.";

export class AidenRemoteChatService {
  private readonly idempotency: AidenIdempotencyLedger;
  private readonly attachments: AidenRemoteAttachmentStore;
  private readonly summaryCursorSecret: Buffer;
  private readonly summarySnapshots = new Map<string, AidenRemoteChatSummarySnapshot>();
  private readonly chatCache = new Map<string, CachedChatProjection>();
  private chatCacheBytes = 0;
  private readonly summaryEntries = new Map<string, CachedSummaryEntry>();
  private summaryResolveGeneration = 0;
  private summaryPassGeneration = 0;

  constructor(
    private readonly options: {
      application: Pick<
        ChatApplicationService,
        "list" | "listRegular" | "get" | "create" | "rename" | "moveEmptyToWorkspace" | "remove"
      > &
        Partial<Pick<ChatApplicationService, "listSummaryMetadata" | "getSummaryMetadata">>;
      chatStore: {
        get(id: string): Promise<Chat | null>;
        /** Evict cached projections when any surface deletes a chat. */
        onChatRemoved?(listener: (chatId: string) => void): () => void;
        /** A stored image's bytes; chats reach this service with stored images by hash only. */
        readImage?(sha256: string, size: number): Promise<Uint8Array | undefined>;
        appendMessage(
          id: string,
          message: Omit<ChatMessage, "id" | "createdAt"> & { id?: string; createdAt?: number },
          meta?: {
            providerId?: string;
            model?: string;
            expectedWorkspaceId?: string;
            isCurrent?: () => boolean;
            /** Revision 70: the chat's own level, saved in the same write as the message. */
            thinkingLevel?: GenerationThinkingLevel | null;
          },
        ): Promise<Chat>;
      };
      generation: {
        beginChatTurn(
          chatId: string,
          turnId: string,
          ownerId: string,
        ): {
          isActive(): boolean;
          reserveAppendPayload(bytes: number): void;
          reserveSkillPreparation(): void;
          prepareSkillInvocation(invocation: PreparedSkillInvocation): void;
          settleAsyncWork(): void;
          onReleased(cleanup: () => void): void;
          release(): void;
        } | null;
        start(
          streamId: string,
          params: ChatStartParams,
          owner: ChatGenerationOwner,
          options: {
            allowSubagents: boolean;
            usageSource: "chat";
            turnId: string;
            visualAudience?: "remote";
            botAudienceId?: string;
            excludeToolNames?: ReadonlySet<string>;
            questionPromptsUnavailable?: true;
            approvalsUnavailable?: true;
            leadChatTurn?: true;
            onTurnAccepted(): void;
          },
        ): Promise<boolean>;
      };
      streams: AidenRemoteStreamService;
      models: Pick<AidenRemoteModelService, "resolve">;
      bots: Pick<BotStore, "get">;
      botMutations: Pick<BotMutationGate, "run">;
      /**
       * Phase 2 supplies the main-owned versioned notice and Full/Custom
       * policy authority. Until then, omission deliberately denies every
       * retained Bot-chat read and write even when device grants are present.
       */
      retainedBotChatAuthorizer?: AidenRemoteRetainedBotChatAuthorizer;
      /**
       * True while this host serves Bots' durable sessions. Their workspace
       * chat rows are then kept only for history, and a turn sent to one is
       * refused: it would run outside the Bot's one conversation, where the
       * host's app and phones never show it.
       */
      durableBotSessions?: () => boolean;
      botTurnAuthorityPreflight?: AidenRemoteBotTurnAuthorityPreflight;
      /**
       * The Bot capability audience a paired device's Bot-chat turn is
       * admitted under, for the turn preflight and the generation run. The
       * host's `retainedBotChatAuthorizer` applies the same mapping to writes.
       * Omitted, each device is its own audience (the desktop). `aiden serve`
       * maps every device to its owner audience, whose access notice is
       * acknowledged on the host: paired devices have no route to acknowledge it.
       */
      botAudience?: (deviceId: string) => string;
      /**
       * Whether the person paused this Bot (plan §7). A paused Bot's chat
       * refuses turns; a throw (an unreadable pause record) refuses too.
       */
      botPaused?: (botId: string) => Promise<boolean>;
      /**
       * The refusal text when this chat (or its Bot) is over its spending
       * limit. Nothing runs, so the same key runs once more is allowed.
       */
      spendingRefusal?: (chat: Pick<Chat, "id" | "botId">) => Promise<string | undefined>;
      attachments?: AidenRemoteAttachmentStore;
      /**
       * Contract revision 53: makes (or, for the same chat, finds again) the
       * managed worktree a phone's first message asked for, from the chat's
       * workspace. Absent: `chat:new-worktree` is neither offered nor served.
       * Errors it throws as `AidenRemoteServiceError` reach the phone as they
       * are, so they must never carry a path.
       */
      newWorktrees?: {
        create(
          deviceId: string,
          sourceWorkspaceId: string,
          text: string,
          chatId: string,
          options?: AidenRemoteNewWorktreeOptions,
        ): Promise<{ workspaceId: string; branch: string }>;
        /** The branch of the worktree New worktree made for this chat, when the chat is in it. */
        worktreeBranch(
          chatId: string,
          workspaceId: string,
          key?: string,
        ): Promise<string | undefined>;
        /**
         * Removes a worktree `create` just made when the chat could not move
         * into it, so a failed request leaves nothing behind. A retry makes
         * it again. Refuses (and the worktree stays) when it holds work.
         */
        discard?(workspaceId: string): Promise<void>;
      };
      idempotency?: AidenIdempotencyLedger;
      persistIdempotency?: (snapshot: AidenIdempotencySnapshot) => Promise<void>;
      /**
       * Device-declared `questions:respond` grant lookup. When absent (or the
       * device did not negotiate the capability) the ask_user_question tool is
       * excluded from that device's turns so a prompt can never be stranded.
       */
      deviceSupportsQuestionPrompts?: (deviceId: string) => Promise<boolean>;
      /**
       * Whether the device is an outside MCP app (type "agent"). Its turns are
       * never offered `child_chats`: a chat it started can't start chats past
       * the app's own limits (Phase 5 review).
       */
      deviceIsOutsideApp?: (deviceId: string) => Promise<boolean>;
      /**
       * The Bot whose own conversation `chatId` is, or undefined for any other
       * chat. A chat started under a Bot conversation's `chat:` audience
       * records that Bot as what started it (docs/plans/bots-start-chats-plan.md).
       */
      botOfChat?: (chatId: string) => Promise<string | undefined>;
      /**
       * Why a workspace's turns are refused when its folder (or its managed
       * worktree's checkout) was moved or deleted, so a paired device hears
       * why before its message is stored. Undefined, or absent: not refused.
       */
      workspaceFolderRefusal?: (
        workspaceId: string,
      ) => Promise<WorkspaceFolderRemoteRefusal | undefined>;
      /**
       * Revision 64: whether a device negotiated `chat:continue-in-new-chat`.
       * Only such a device hears `details` on a missing-folder refusal (older
       * phones refuse unknown detail keys) and may send a `continueIn` fork.
       * Omission fails closed.
       */
      deviceSupportsContinueInNewChat?: (deviceId: string) => Promise<boolean>;
      /**
       * Revision 70: whether a device negotiated `chat:agent-slider`. Such a
       * device's turn level is fitted to the model instead of refused, and a
       * turn that asks with `saveSelection` (and names its model) has the
       * level saved as the chat's own, in the same write as its message. A
       * host wires this only when its chat store saves `thinkingLevel` on
       * append and it keeps an Agent Slider; absent, the capability is
       * neither offered nor served.
       */
      deviceSupportsAgentSlider?: (deviceId: string) => Promise<boolean>;
      /**
       * Revision 70: whether the host has a readable Agent Slider right now.
       * A selection is saved only while it does; absent reads as no.
       */
      hostHasAgentSlider?: () => Promise<boolean>;
      /**
       * No workspace chats keep a hidden folder each: `target` gives the
       * workspace a new chat that asked for `noWorkspace` goes to, and
       * `release` lets go of a hidden folder a moved chat left empty. Absent:
       * workspaces are used as requested.
       */
      noWorkspace?: {
        target(workspaceId: string): Promise<string | WorkspaceChatAssignment>;
        release(workspaceId: string): Promise<void>;
      };
      /** For usage data: a real workspace record, not a hidden folder or a default. */
      isFolderWorkspace?: (workspaceId: string) => Promise<boolean>;
      /** For usage data: this device is another paired Mac or Linux host, not a phone. */
      deviceIsPeer?: (deviceId: string) => Promise<boolean>;
      /**
       * For usage data: false for a device whose chats and turns send no
       * analytics (an outside MCP app). Absent or true: they are reported.
       */
      deviceReportsAnalytics?: (deviceId: string) => Promise<boolean>;
      /** The Mac's Settings → Appearance inline visuals choice for remote turns. */
      inlineVisuals?: () => Promise<InlineVisualsMode | undefined>;
      /**
       * Revision 35 (`chat-visual-viewer-v1`): builds the document a phone
       * opens for one visual. Absent on hosts without the viewer bundle.
       */
      visualViewer?: {
        htmlFor(chatId: string, mediaId: string): Promise<string | undefined>;
        render(source: VisualViewerSource, appearance: VisualViewerAppearance): Promise<string>;
      };
      /**
       * Revision 46: reads a browser recording the agent saved, by its id. Absent
       * on hosts without the in-app browser (the CLI).
       */
      browserRecordings?: {
        read(recordingId: string): Promise<{ mimeType: string; data: Buffer } | undefined>;
        /**
         * Whether a run of this chat that is still going has shown the
         * recording: its reply is saved only when the whole turn ends.
         */
        namedByLiveRun?(chatId: string, recordingId: string): boolean;
      };
      /**
       * Device-declared `skills:invoke` grant lookup. A turn carrying `skill`
       * is rejected with `capability_denied` unless the device negotiated the
       * grant; omission of this option fails closed the same way.
       */
      deviceSupportsSkillInvocation?: (deviceId: string) => Promise<boolean>;
      /** Workspace-scoped invocable catalog; identical to the desktop slash source. */
      skillCatalog?: (workspaceId: string) => Promise<readonly SkillCatalogEntry[]>;
      /**
       * Bot-narrowed invocable catalog. The Bot's Full/Custom authority is
       * admitted fresh so Custom skill removals never surface in the palette.
       */
      botSkillCatalog?: (
        deviceId: string,
        botId: string,
        chatId: string,
        workspaceId: string,
      ) => Promise<readonly SkillCatalogEntry[]>;
      /** Fresh lease redemption for a turn's `skill` field. */
      resolveSkillInvocation?: (
        workspaceId: string,
        invocationId: string,
      ) => Promise<RegisteredSkill>;
      notifyChanged?: (chatId?: string) => void;
      isTitlePending?: (chatId: string) => boolean;
      activeChatIds?: () => readonly string[];
      /** Preferred over `activeChatIds`: also carries approval/input attention. */
      activitySnapshot?: () => ChatActivitySnapshot;
      /** Enables `unread` summaries and `POST /chats/{chatId}/read`. */
      readMarkers?: AidenRemoteChatReadMarkers;
      /** Enables `POST /chats/{chatId}/triage` (`chat-triage-v1`) and the summaries' triage fields. */
      triage?: AidenRemoteChatTriage;
      /**
       * Revision 52: a chat's live-run times, epoch milliseconds, for the
       * summaries' `attentionSince` and `runStartedAt`. Undefined without a live run.
       */
      runTimes?: (chatId: string) => AidenRemoteChatRunTimes | undefined;
      /** Enables `POST /chats/{chatId}/fork` (`chat-fork-v1`). */
      forks?: {
        service: Pick<ChatForkService, "fork" | "supportsSummaries"> &
          Partial<Pick<ChatForkService, "supportsContinue">>;
        /** Hold the destination workspace still while the fork is created. */
        admitWorkspace(workspaceId: string): ChatForkWorkspaceAdmission;
        /** Enables the `fork-summary` routes (`chat-fork-summary-v1`). */
        summaries?: {
          retry(chatId: string): Promise<Chat>;
          skip(chatId: string): Promise<Chat>;
          cancel(chatId: string): boolean;
        };
      };
      /**
       * Revision 41 (`chat-context-pressure-v1`): the host's own next-request
       * context projection for a chat (the one its composer meter reads),
       * priced against `selection` when given. Null when it cannot project.
       */
      contextPressure?: (
        chatId: string,
        selection?: { providerId: string; modelId: string },
      ) => Promise<object | null>;
      now?: () => number;
      summaryCursorSecret?: Buffer;
    },
  ) {
    this.idempotency = options.idempotency ?? new AidenIdempotencyLedger();
    this.attachments = options.attachments ?? new AidenRemoteAttachmentStore();
    this.summaryCursorSecret = options.summaryCursorSecret
      ? Buffer.from(options.summaryCursorSecret)
      : randomBytes(32);
    if (this.summaryCursorSecret.length < 32) {
      throw new Error("The chat summary cursor secret must contain at least 32 bytes.");
    }
    this.options.chatStore.onChatRemoved?.((chatId) => {
      this.deleteChatCacheEntry(chatId);
      this.summaryEntries.delete(chatId);
    });
  }

  private deleteChatCacheEntry(chatId: string): void {
    const existing = this.chatCache.get(chatId);
    if (!existing) return;
    this.chatCache.delete(chatId);
    this.chatCacheBytes = Math.max(0, this.chatCacheBytes - existing.estimatedBytes);
  }

  private touchChatCacheEntry(chatId: string, entry: CachedChatProjection): void {
    this.chatCache.delete(chatId);
    this.chatCache.set(chatId, entry);
  }

  private summaryNow(): number {
    return this.options.now?.() ?? Date.now();
  }

  private pruneSummarySnapshots(now = this.summaryNow()): void {
    for (const [id, snapshot] of this.summarySnapshots) {
      if (snapshot.expiresAt <= now) this.summarySnapshots.delete(id);
    }
    while (this.summarySnapshots.size > MAX_SUMMARY_SNAPSHOTS) {
      const oldest = this.summarySnapshots.keys().next().value as string | undefined;
      if (!oldest) break;
      this.summarySnapshots.delete(oldest);
    }
  }

  private encodeSummaryCursor(snapshot: AidenRemoteChatSummarySnapshot, offset: number): string {
    const payload: AidenRemoteChatSummaryCursor = {
      v: 1,
      snapshotId: snapshot.id,
      offset,
      expiresAt: snapshot.expiresAt,
    };
    const encoded = Buffer.from(JSON.stringify(payload), "utf8").toString("base64url");
    const signature = createHmac("sha256", this.summaryCursorSecret)
      .update(encoded)
      .digest("base64url");
    return `cur_${encoded}.${signature}`;
  }

  private decodeSummaryCursor(value: string): {
    snapshot: AidenRemoteChatSummarySnapshot;
    offset: number;
  } {
    if (value.length > AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid.",
        400,
      );
    }
    const match = SUMMARY_CURSOR.exec(value);
    if (!match) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid.",
        400,
      );
    }
    const expected = createHmac("sha256", this.summaryCursorSecret).update(match[1]!).digest();
    const supplied = Buffer.from(match[2]!, "base64url");
    if (
      supplied.length !== expected.length ||
      supplied.toString("base64url") !== match[2] ||
      !timingSafeEqual(supplied, expected)
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid.",
        400,
      );
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(Buffer.from(match[1]!, "base64url").toString("utf8")) as unknown;
    } catch {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid.",
        400,
      );
    }
    if (
      !parsed ||
      typeof parsed !== "object" ||
      Array.isArray(parsed) ||
      Object.keys(parsed).sort().join(",") !== "expiresAt,offset,snapshotId,v"
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid.",
        400,
      );
    }
    const cursor = parsed as Partial<AidenRemoteChatSummaryCursor>;
    const now = this.summaryNow();
    this.pruneSummarySnapshots(now);
    if (
      cursor.v !== 1 ||
      typeof cursor.snapshotId !== "string" ||
      !/^[A-Za-z0-9_-]{24}$/u.test(cursor.snapshotId) ||
      !Number.isSafeInteger(cursor.offset) ||
      (cursor.offset ?? 0) < 1 ||
      !Number.isSafeInteger(cursor.expiresAt) ||
      (cursor.expiresAt ?? 0) <= now
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid or expired.",
        400,
      );
    }
    const snapshot = this.summarySnapshots.get(cursor.snapshotId);
    if (
      !snapshot ||
      snapshot.expiresAt !== cursor.expiresAt ||
      cursor.offset! > snapshot.summaries.length
    ) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The chat summary cursor is invalid or expired.",
        400,
      );
    }
    return { snapshot, offset: cursor.offset! };
  }

  private resolveSafeSummaryEntry(meta: Readonly<ChatMeta>): CachedSummaryEntry | null {
    const existing = this.summaryEntries.get(meta.id);
    if (existing !== undefined && metaMatchesCachedSummary(meta, existing)) {
      return existing;
    }
    const row = safeSummaryMetadata(meta);
    if (row === null) return null;
    // Build a new entry instead of mutating `existing.row` in place so any
    // overlapping `freezeSummaryPage()` pass retains its own immutable metadata
    // row and sort order.
    const created: CachedSummaryEntry = {
      row,
      rawWorkspaceId: meta.workspaceId,
      rawTitle: meta.title,
      rawCreatedAt: meta.createdAt,
      rawUpdatedAt: meta.updatedAt,
      rawSummaryRevision: meta.summaryRevision,
      rawLastAssistantAt: meta.lastAssistantAt,
      rawLastAssistantSequence: meta.lastAssistantSequence,
      rawLastAssistantMessageId: meta.lastAssistantMessageId,
      rawLastAssistantFailed: meta.lastAssistantFailed,
      hasForkedFrom: meta.forkedFrom !== undefined,
      projectedRow: undefined,
      projection: existing?.projection,
      active: false,
      rowState: "idle",
      unread: false,
      titlePending: false,
      attentionSince: undefined,
      runStartedAt: undefined,
      triageRevision: undefined,
      pinnedAt: undefined,
      doneAt: undefined,
      snoozedUntil: undefined,
      snoozedActive: false,
      lastSeenGeneration: 0,
    };
    this.summaryEntries.set(meta.id, created);
    return created;
  }

  private resolveSafeSummaryEntries(metadata: readonly Readonly<ChatMeta>[]): {
    entries: CachedSummaryEntry[];
    resolveGeneration: number;
  } {
    const resolveGeneration = ++this.summaryResolveGeneration;
    const entries: CachedSummaryEntry[] = [];
    for (let index = 0; index < metadata.length; index += 1) {
      const entry = this.resolveSafeSummaryEntry(metadata[index]!);
      if (entry !== null) entries.push(entry);
    }
    entries.sort((left, right) => compareSafeSummaryRows(left.row, right.row));
    return { entries, resolveGeneration };
  }

  private async freezeSummaryPage(
    entries: readonly CachedSummaryEntry[],
    resolveGeneration: number,
  ): Promise<AidenRemoteChatSummaryProjection[]> {
    const activity = this.options.activitySnapshot?.();
    const activeChatIds = new Set(activity?.activeChatIds ?? this.options.activeChatIds?.() ?? []);
    const approvalChatIds = new Set(activity?.approvalChatIds ?? []);
    const inputChatIds = new Set(activity?.inputChatIds ?? []);
    const hasAnyActivity =
      activeChatIds.size > 0 || approvalChatIds.size > 0 || inputChatIds.size > 0;
    // A marker or triage read failure leaves those fields out rather than failing the list.
    const [markers, triage] = await Promise.all([
      this.options.readMarkers?.snapshot().catch(() => null),
      this.options.triage?.snapshot().catch(() => null),
    ]);
    const now = this.summaryNow();
    const generation = ++this.summaryPassGeneration;
    const isTitlePendingFn = this.options.isTitlePending;
    const runTimesFn = this.options.runTimes;
    const triageChats = triage?.chats;
    let seenUnique = 0;
    const rows = new Array<AidenRemoteChatSummaryProjection>(entries.length);

    for (let index = 0; index < entries.length; index += 1) {
      const entry = entries[index]!;
      const row = entry.row;
      const id = row.id;
      if (entry.lastSeenGeneration !== generation) {
        entry.lastSeenGeneration = generation;
        seenUnique += 1;
      }

      const active = hasAnyActivity && activeChatIds.has(id);
      const needsApproval = hasAnyActivity && approvalChatIds.has(id);
      const needsInput = hasAnyActivity && inputChatIds.has(id);
      const rowState: ChatRowState =
        active || needsApproval || needsInput
          ? chatRowState({ active, needsApproval, needsInput })
          : "idle";
      const unread = isChatUnread(row.lastAssistantAt, markers, id, row.lastAssistantSequence);
      const titlePending = isTitlePendingFn ? isTitlePendingFn(id) === true : false;
      const run = active && runTimesFn ? runTimesFn(id) : undefined;
      const attentionSince = run?.attentionSince;
      const runStartedAt = run?.runStartedAt;
      const rawTriage = triageChats?.[id];
      const triageUsable =
        rawTriage && Number.isSafeInteger(rawTriage.revision) && rawTriage.revision > 0
          ? rawTriage
          : undefined;
      const triageRevision = triageUsable?.revision;
      const pinnedAt = triageUsable?.pinnedAt;
      const doneAt = triageUsable?.doneAt;
      const snoozedUntil = triageUsable?.snoozedUntil;
      const snoozedActive = isValidIsoTime(snoozedUntil) && snoozedUntil > now;

      if (
        entry.projection !== undefined &&
        entry.projectedRow === row &&
        entry.active === active &&
        entry.rowState === rowState &&
        entry.unread === unread &&
        entry.titlePending === titlePending &&
        entry.attentionSince === attentionSince &&
        entry.runStartedAt === runStartedAt &&
        entry.triageRevision === triageRevision &&
        entry.pinnedAt === pinnedAt &&
        entry.doneAt === doneAt &&
        entry.snoozedUntil === snoozedUntil &&
        entry.snoozedActive === snoozedActive
      ) {
        rows[index] = entry.projection;
        continue;
      }

      const {
        updatedAtMs,
        lastAssistantAt,
        lastAssistantSequence: _lastAssistantSequence,
        lastAssistantFailed,
        ...summary
      } = row;
      const next: AidenRemoteChatSummaryProjection = {
        ...summary,
        ...(lastAssistantFailed === true ? { lastRunFailed: true as const } : {}),
        titlePending,
        activity: active ? "active" : "idle",
        rowState,
        unread,
        ...inboxSignalFields(lastAssistantAt, run, triageUsable, {
          rowState,
          unread,
          failed: lastAssistantFailed === true,
          updatedAt: summary.updatedAt,
          updatedAtMs,
          now,
        }),
      };
      const previous = entry.projection;
      const resolved = previous && summaryProjectionsEqual(previous, next) ? previous : next;
      entry.projectedRow = row;
      entry.projection = resolved;
      entry.active = active;
      entry.rowState = rowState;
      entry.unread = unread;
      entry.titlePending = titlePending;
      entry.attentionSince = attentionSince;
      entry.runStartedAt = runStartedAt;
      entry.triageRevision = triageRevision;
      entry.pinnedAt = pinnedAt;
      entry.doneAt = doneAt;
      entry.snoozedUntil = snoozedUntil;
      entry.snoozedActive = snoozedActive;
      rows[index] = resolved;
    }

    if (
      this.summaryResolveGeneration === resolveGeneration &&
      this.summaryEntries.size > seenUnique
    ) {
      for (const [id, entry] of this.summaryEntries) {
        if (entry.lastSeenGeneration !== generation) {
          this.summaryEntries.delete(id);
        }
      }
    }
    return rows;
  }

  /**
   * Whether this host lists and runs chat skills (`chat-skills-v1`,
   * `skills:invoke`): it needs the catalog, the invocation resolver and the
   * device grant lookup. `aiden serve` has no skill registry and wires none.
   */
  get supportsSkills(): boolean {
    return (
      this.options.skillCatalog !== undefined &&
      this.options.resolveSkillInvocation !== undefined &&
      this.options.deviceSupportsSkillInvocation !== undefined
    );
  }

  /** Whether this host can record read markers for `POST /chats/{chatId}/read`. */
  get supportsReadMarkers(): boolean {
    return this.options.readMarkers !== undefined;
  }

  /**
   * Record that the paired device displayed a chat through a message. Stale
   * or unknown message ids are a harmless no-op because markers only move
   * forward and can never cover output the device did not receive.
   */
  async markRead(chatId: string, input: unknown): Promise<void> {
    safeId(chatId, "chat");
    const { throughMessageId } = parseMarkRead(input);
    const readMarkers = this.options.readMarkers;
    if (!readMarkers) {
      throw new AidenRemoteServiceError(
        "not_found",
        "Chat read state is not available on this computer.",
        404,
      );
    }
    await readMarkers.markRead(chatId, throughMessageId);
  }

  /** Whether this host keeps Inbox triage (`chat-triage-v1`). */
  get supportsTriage(): boolean {
    return this.options.triage !== undefined;
  }

  /**
   * Pin, mark done or snooze a chat for every surface paired to this host.
   * Replays of the same Idempotency-Key answer with the first result, and an
   * `ifRevision` that no longer matches is a `revision_conflict` carrying the
   * chat's current triage revision.
   */
  async setTriage(
    deviceId: string,
    chatId: string,
    key: string,
    input: unknown,
  ): Promise<AidenRemoteChatTriageProjection> {
    const triage = this.options.triage;
    if (!triage)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    const resourceId = safeId(chatId, "chat");
    const parsed = parseAidenRemoteChatTriage(input);
    const classification = await this.classify(chatId);
    if (classification.botId) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    return this.executeIdempotent(
      { deviceId, route: "POST /chats/{id}/triage", resourceId, key },
      parsed,
      async () => {
        const result = await triage.set(
          chatId,
          parsed.patch,
          parsed.ifRevision === undefined ? {} : { ifRevision: parsed.ifRevision },
        );
        if (result.ok) return projectAidenRemoteChatTriage(chatId, result.entry);
        if (result.code === "revision_conflict") {
          throw new AidenRemoteServiceError(
            "revision_conflict",
            "The chat changed since this was read.",
            409,
            false,
            { currentRevision: String(result.entry?.revision ?? 0) },
          );
        }
        throw new AidenRemoteServiceError(
          "invalid_request",
          "The chat triage request is invalid.",
          400,
        );
      },
    );
  }

  /**
   * True when this device already made this create or turn request under
   * `key`, so repeating it replays the recorded answer and starts nothing new.
   */
  hasRecordedRequest(
    deviceId: string,
    target: { kind: "create" } | { kind: "turn"; chatId: string },
    key: string,
  ): boolean {
    return this.idempotency.holds(
      target.kind === "create"
        ? { deviceId, route: "POST /chats", resourceId: "chat-registry", key }
        : {
            deviceId,
            route: "POST /chats/{id}/turns",
            resourceId: safeId(target.chatId, "chat"),
            key,
          },
    );
  }

  private async executeIdempotent<T>(
    scope: { deviceId: string; route: string; resourceId: string; key: string },
    input: unknown,
    action: () => Promise<T>,
  ): Promise<T> {
    if (!IDEMPOTENCY_KEY.test(scope.key)) {
      throw new AidenRemoteServiceError("invalid_request", "Idempotency-Key is invalid.", 400);
    }
    return executeAidenDurableOperation(
      {
        ledger: this.idempotency,
        persist: this.options.persistIdempotency,
        notPreparedMessage: "Aiden could not prepare this chat request.",
        outcomeUnrecordedMessage:
          "The chat request may have completed, but its outcome could not be recorded.",
      },
      scope,
      input,
      action,
    );
  }

  private async chat(chatId: string): Promise<Chat> {
    const result = await this.options.application.get(safeId(chatId, "chat"));
    if (!result.chat || result.chat.id !== chatId) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    if (result.reconciliation) {
      throw new AidenRemoteServiceError(
        "operation_in_progress",
        "This chat is still reconciling.",
        409,
        true,
      );
    }
    if (result.imageArtifactRecoveryUnavailable) {
      throw new AidenRemoteServiceError(
        "operation_in_progress",
        "This chat is waiting for image-artifact storage repair on your computer.",
        409,
        true,
      );
    }
    if (result.imageArtifactRecoveryPending) {
      throw new AidenRemoteServiceError(
        "operation_in_progress",
        "This chat is still recovering an interrupted image response.",
        409,
        true,
      );
    }
    return result.chat;
  }

  private cachedProjection(chat: Chat): CachedChatProjection {
    const cacheKey = chatCacheKey(chat);
    const existing = this.chatCache.get(chat.id);
    if (existing && existing.cacheKey === cacheKey) {
      this.touchChatCacheEntry(chat.id, existing);
      return existing;
    }
    let pairs: ProjectedVisibleMessagePair[];
    let revision: string;
    let panelsHash: string;
    try {
      const visible = visibleChatMessages(chat);
      pairs = visible.map((message) => projectVisibleMessagePair(chat, message));
      revision = buildChatRevisionFromItems(
        chat,
        pairs.map((pair) => pair.revisionItem),
      );
      panelsHash = chatPanelsHash(chat);
    } catch (error) {
      if (error instanceof AidenRemoteServiceError) throw error;
      throw new AidenRemoteServiceError(
        "internal_error",
        "Aiden could not safely project this chat.",
        500,
      );
    }
    const projectedMessages = pairs.map((pair) => pair.projected);
    const visibleIndexById = new Map<string, number>();
    for (let index = 0; index < projectedMessages.length; index += 1) {
      visibleIndexById.set(projectedMessages[index]!.id, index);
    }
    const estimatedBytes = estimateCachedChatProjectionBytes(
      cacheKey,
      revision,
      panelsHash,
      projectedMessages,
      visibleIndexById,
    );
    const entry: CachedChatProjection = {
      cacheKey,
      revision,
      panelsHash,
      projectedMessages,
      visibleIndexById,
      estimatedBytes,
    };
    this.deleteChatCacheEntry(chat.id);
    this.chatCache.set(chat.id, entry);
    this.chatCacheBytes += estimatedBytes;
    // Always keep at least the single most-recent/active chat cached even if
    // its projection exceeds the 32 MiB multi-chat budget, while evicting all
    // older entries until back under budget (or only this entry remains).
    while (
      this.chatCache.size > MAX_CACHED_CHAT_PROJECTIONS ||
      (this.chatCache.size > 1 && this.chatCacheBytes > MAX_CACHED_CHAT_PROJECTION_BYTES)
    ) {
      const oldestKey = this.chatCache.keys().next().value as string | undefined;
      if (oldestKey === undefined || oldestKey === chat.id) break;
      this.deleteChatCacheEntry(oldestKey);
    }
    return entry;
  }

  /**
   * Reuse a matching cached projection's revision; on a miss compute the
   * revision directly without populating the projection cache for a write
   * whose own invalidation is about to discard it.
   */
  private currentRevision(chat: Chat): string {
    const cacheKey = chatCacheKey(chat);
    const existing = this.chatCache.get(chat.id);
    if (existing && existing.cacheKey === cacheKey) {
      this.touchChatCacheEntry(chat.id, existing);
      return existing.revision;
    }
    try {
      return chatRevision(chat);
    } catch (error) {
      if (error instanceof AidenRemoteServiceError) throw error;
      throw new AidenRemoteServiceError(
        "internal_error",
        "Aiden could not safely project this chat.",
        500,
      );
    }
  }

  private requireChatRevision(expected: string, chat: Chat): void {
    assertChatRevision(expected, chat, (target) => this.currentRevision(target));
  }

  private project(chat: Chat): AidenRemoteChatProjection {
    const cached = this.cachedProjection(chat);
    return projectAidenRemoteChat(chat, {
      titlePending: this.options.isTitlePending?.(chat.id) === true,
      precomputedRevision: cached.revision,
      precomputedProjectedMessages: cached.projectedMessages,
    });
  }

  async list(workspaceId?: string): Promise<{ chats: AidenRemoteChatProjection[] }> {
    if (workspaceId) safeId(workspaceId, "workspace");
    const metadata = await this.options.application.listRegular(workspaceId);
    const chats = await mapWithConcurrency(metadata, LEGACY_LIST_CHAT_CONCURRENCY, (entry) =>
      this.chat(entry.id),
    );
    return { chats: chats.map((chat) => this.project(chat)) };
  }

  private requireSummaryMetadata() {
    const listSummaryMetadata = this.options.application.listSummaryMetadata;
    if (!listSummaryMetadata) {
      throw new AidenRemoteServiceError(
        "internal_error",
        "The transcript-free chat summary index is unavailable.",
        500,
      );
    }
    return listSummaryMetadata;
  }

  async listSummaries(
    limit = AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT,
    cursor?: string,
  ): Promise<AidenRemoteChatSummaryPage> {
    const listSummaryMetadata = this.requireSummaryMetadata();
    if (!Number.isInteger(limit) || limit < 1 || limit > AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        `The chat summary limit must be between 1 and ${AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT}.`,
        400,
      );
    }

    let snapshot: AidenRemoteChatSummarySnapshot;
    let offset = 0;
    if (cursor !== undefined) {
      ({ snapshot, offset } = this.decodeSummaryCursor(cursor));
    } else {
      const { entries, resolveGeneration } = this.resolveSafeSummaryEntries(
        await listSummaryMetadata(),
      );
      const summaries = await this.freezeSummaryPage(entries, resolveGeneration);
      const now = this.summaryNow();
      snapshot = {
        id: randomBytes(18).toString("base64url"),
        expiresAt: now + SUMMARY_CURSOR_TTL_MS,
        summaries,
        pages: new Map(),
      };
      this.pruneSummarySnapshots(now);
    }

    const pageKey = `${offset}:${limit}`;
    let cached = snapshot.pages.get(pageKey);
    if (!cached) {
      if (cursor === undefined) {
        const nextOffset = Math.min(snapshot.summaries.length, offset + limit);
        cached = {
          summaries: snapshot.summaries.slice(offset, nextOffset),
          ...(nextOffset < snapshot.summaries.length ? { nextOffset } : {}),
        };
      } else {
        const currentIds = new Set<string>();
        for (const meta of await listSummaryMetadata()) {
          if (isSafeSummaryMetadata(meta)) currentIds.add(meta.id);
        }
        const summaries: AidenRemoteChatSummaryProjection[] = [];
        let nextOffset = offset;
        while (nextOffset < snapshot.summaries.length && summaries.length < limit) {
          const summary = snapshot.summaries[nextOffset++]!;
          if (currentIds.has(summary.id)) summaries.push(summary);
        }
        let hasMore = false;
        for (let index = nextOffset; index < snapshot.summaries.length; index += 1) {
          if (currentIds.has(snapshot.summaries[index]!.id)) {
            hasMore = true;
            break;
          }
        }
        cached = { summaries, ...(hasMore ? { nextOffset } : {}) };
      }
      snapshot.pages.set(pageKey, cached);
    }
    const hasMore = cached.nextOffset !== undefined;
    if (cursor !== undefined || hasMore) {
      this.summarySnapshots.set(snapshot.id, snapshot);
      this.pruneSummarySnapshots();
    }
    const result: AidenRemoteChatSummaryPage = {
      summaries: cached.summaries,
      ...(cached.nextOffset !== undefined
        ? { nextCursor: this.encodeSummaryCursor(snapshot, cached.nextOffset) }
        : {}),
    };
    try {
      parseAidenRemoteChatSummaryPage(result);
    } catch {
      throw new AidenRemoteServiceError(
        "internal_error",
        "Aiden could not safely project the chat summary page.",
        500,
      );
    }
    return result;
  }

  /**
   * Every non-Bot summary plus the ids of Bot-owned chats, for the host feed.
   * Transcript-free: one read of the summary index, never a chat body.
   */
  async hostFeedChats(): Promise<{
    summaries: AidenRemoteChatSummaryProjection[];
    botChatIds: Set<string>;
  }> {
    const listSummaryMetadata = this.requireSummaryMetadata();
    const metadata = await listSummaryMetadata();
    const resolveGeneration = ++this.summaryResolveGeneration;
    const entries: CachedSummaryEntry[] = [];
    const botChatIds = new Set<string>();
    for (let index = 0; index < metadata.length; index += 1) {
      const meta = metadata[index]!;
      if (meta.owner !== undefined) continue;
      if (meta.botId !== undefined) {
        if (SAFE_ID.test(meta.id)) botChatIds.add(meta.id);
        continue;
      }
      const entry = this.resolveSafeSummaryEntry(meta);
      if (entry !== null) entries.push(entry);
    }
    entries.sort((left, right) => compareSafeSummaryRows(left.row, right.row));
    return {
      summaries: await this.freezeSummaryPage(entries, resolveGeneration),
      botChatIds,
    };
  }

  /**
   * Single-chat equivalent of `hostFeedChats()` for push isolation and title
   * lookup: returns `{ id, title }` iff this chat would appear in the non-Bot
   * host feed (ordinary regular chat with a safe id, workspace, and timestamps;
   * never a Bot, assistant, feature-owned, or ephemeral chat), or `null`.
   * Transcript-free and O(1) when the application provides `getSummaryMetadata`.
   */
  async hostFeedChat(chatId: string): Promise<{ id: string; title: string } | null> {
    if (!SAFE_ID.test(chatId)) return null;
    const meta = this.options.application.getSummaryMetadata
      ? await this.options.application.getSummaryMetadata(chatId)
      : ((await this.requireSummaryMetadata()()).find((entry) => entry.id === chatId) ?? null);
    if (!meta) return null;
    const row = safeSummaryMetadata(meta);
    if (!row) return null;
    return { id: row.id, title: row.title };
  }

  /**
   * True when `listSummaries` would show this chat: an ordinary chat with a
   * safe id, workspace and timestamps. Never a Bot, assistant or
   * feature-owned chat. Transcript-free: one read of the metadata index.
   */
  async isListedChat(chatId: string): Promise<boolean> {
    const id = safeId(chatId, "chat");
    const metadata = (await this.options.application.list()).find((entry) => entry.id === id);
    return metadata !== undefined && isSafeSummaryMetadata(metadata);
  }

  /**
   * Resolve only immutable chat classification from the main-owned metadata
   * index. Authorization callers use this before any payload read that could
   * wait on renderer ownership or expose reconciliation state.
   */
  async classify(chatId: string): Promise<AidenRemoteChatClassification> {
    const id = safeId(chatId, "chat");
    const metadata = (await this.options.application.list()).find((entry) => entry.id === id);
    if (!metadata) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    const surface = chatSurface(metadata);
    // Allow-list: a surface this route does not know is refused by default.
    if (surface !== "regular" && surface !== "bot" && surface !== "assistant") {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    if (!metadata.botId) return {};
    const bot = await this.options.bots.get(metadata.botId);
    if (!bot || bot.id !== metadata.botId) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    return {
      botId: metadata.botId,
    };
  }

  /** The Bot capability audience a device's Bot-chat turns are admitted under. */
  private botAudienceFor(deviceId: string): string {
    return this.options.botAudience?.(deviceId) ?? deviceId;
  }

  /**
   * Consult the main-owned Bot policy authority without exposing policy
   * details to the transport. Missing, throwing, or non-true authority is a
   * denial; ordinary chats never call this seam.
   */
  async authorizeRetainedBotChat(
    request: AidenRemoteRetainedBotChatAuthorizationRequest,
  ): Promise<boolean> {
    const authorizer = this.options.retainedBotChatAuthorizer;
    if (!authorizer) return false;
    try {
      return (await authorizer({ ...request })) === true;
    } catch {
      return false;
    }
  }

  /**
   * Serialize a Bot-chat mutation with Bot lifecycle changes, then re-resolve
   * both chat ownership and archive state inside that shared gate. The initial
   * classification is supplied by the router only after capability and policy
   * preflight; policy is then checked again immediately before the effect.
   */
  async runMutation<T>(
    deviceId: string,
    chatId: string,
    expected: AidenRemoteChatClassification,
    action: () => Promise<T>,
  ): Promise<T> {
    const run = async () => {
      const current = await this.classify(chatId);
      if (current.botId !== expected.botId) {
        throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
      }
      if (
        current.botId &&
        !(await this.authorizeRetainedBotChat({
          deviceId,
          chatId,
          botId: current.botId,
          access: "write",
        }))
      ) {
        throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
      }
      return action();
    };
    return expected.botId ? this.options.botMutations.run(expected.botId, run) : run();
  }

  async get(chatId: string): Promise<AidenRemoteChatProjection> {
    return this.project(await this.chat(chatId));
  }

  async getConditional(
    chatId: string,
    options: { ifNoneMatch?: string | string[]; appControls: boolean; appProposals?: boolean },
  ): Promise<AidenRemoteConditionalRead<AidenRemoteChatProjection>> {
    const chat = await this.chat(chatId);
    const titlePending = this.options.isTitlePending?.(chat.id) === true;
    const cached = this.cachedProjection(chat);
    const etag = chatReadEtag(chat, cached.revision, {
      titlePending,
      appControls: options.appControls,
      appProposals: options.appProposals,
      precomputedPanelsHash: cached.panelsHash,
    });
    if (ifNoneMatchSatisfied(options.ifNoneMatch, etag)) {
      return { etag, notModified: true };
    }
    return {
      etag,
      notModified: false,
      value: projectAidenRemoteChat(chat, {
        titlePending,
        precomputedRevision: cached.revision,
        precomputedProjectedMessages: cached.projectedMessages,
      }),
    };
  }

  async messagesWindow(
    chatId: string,
    input: { before?: string; limit: number },
  ): Promise<AidenRemoteChatMessagesWindow> {
    const chat = await this.chat(chatId);
    const cached = this.cachedProjection(chat);
    const end = this.resolveCachedWindowEnd(cached, input.before);
    return projectAidenRemoteChatMessagesWindow(chat, input, {
      titlePending: this.options.isTitlePending?.(chat.id) === true,
      precomputedRevision: cached.revision,
      precomputedProjectedMessages: cached.projectedMessages,
      precomputedCursor: { visible: [], end },
    });
  }

  private resolveCachedWindowEnd(cached: CachedChatProjection, before: string | undefined): number {
    if (before === undefined) return cached.projectedMessages.length;
    const end = cached.visibleIndexById.get(before);
    if (end === undefined) {
      throw new AidenRemoteServiceError(
        "revision_conflict",
        "That message is no longer in this chat. Reload the newest window.",
        409,
      );
    }
    return end;
  }

  async messagesWindowConditional(
    chatId: string,
    input: { before?: string; limit: number },
    options: { ifNoneMatch?: string | string[]; appControls: boolean; appProposals?: boolean },
  ): Promise<AidenRemoteConditionalRead<AidenRemoteChatMessagesWindow>> {
    const chat = await this.chat(chatId);
    const cached = this.cachedProjection(chat);
    const end = this.resolveCachedWindowEnd(cached, input.before);
    const titlePending = this.options.isTitlePending?.(chat.id) === true;
    const etag = chatReadEtag(chat, cached.revision, {
      titlePending,
      before: input.before,
      limit: input.limit,
      appControls: options.appControls,
      appProposals: options.appProposals,
      precomputedPanelsHash: cached.panelsHash,
    });
    if (ifNoneMatchSatisfied(options.ifNoneMatch, etag)) {
      return { etag, notModified: true };
    }
    return {
      etag,
      notModified: false,
      value: projectAidenRemoteChatMessagesWindow(chat, input, {
        titlePending,
        precomputedRevision: cached.revision,
        precomputedProjectedMessages: cached.projectedMessages,
        precomputedCursor: { visible: [], end },
      }),
    };
  }

  async uploadAttachment(
    deviceId: string,
    chatId: string,
    input: unknown,
  ): Promise<AidenRemoteAttachmentProjection> {
    const id = safeId(chatId, "chat");
    const lease = this.attachments.beginUpload(deviceId, id);
    try {
      await this.chat(id);
      lease.assertCurrent();
      return this.attachments.upload(deviceId, id, input);
    } finally {
      lease.release();
    }
  }

  async removeAttachment(deviceId: string, chatId: string, attachmentId: string): Promise<void> {
    await this.chat(chatId);
    this.attachments.remove(deviceId, safeId(chatId, "chat"), attachmentId);
  }

  async attachmentContent(
    chatId: string,
    attachmentId: string,
  ): Promise<AidenRemoteAttachmentContent> {
    safeId(chatId, "chat");
    if (!/^[A-Za-z0-9._:-]{1,256}$/u.test(attachmentId)) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The attachment identifier is invalid.",
        400,
      );
    }
    const authoritative = await this.chat(chatId);
    const matches = authoritative.messages.flatMap((message) =>
      message.role === "user" || message.role === "assistant"
        ? (safeStoredAttachments(message.attachments) ?? []).filter(
            (attachment) => projectedAttachmentId(attachment.id) === attachmentId,
          )
        : [],
    );
    if (matches.length !== 1) {
      throw new AidenRemoteServiceError("not_found", "This attachment is unavailable.", 404);
    }
    const attachment = matches[0]!;
    if (attachment.kind === "image") {
      if (attachment.mimeType !== "image/png" && attachment.mimeType !== "image/jpeg") {
        throw new AidenRemoteServiceError("not_found", "This image is unavailable.", 404);
      }
      const bytes = await this.imageBytes(attachment);
      if (
        !bytes ||
        bytes.length === 0 ||
        bytes.length > MAX_IMAGE_BYTES ||
        bytes.length !== attachment.size ||
        !imageBytesMatchMime(bytes, attachment.mimeType) ||
        !remoteImageHasCompleteTrailer(bytes, attachment.mimeType)
      ) {
        throw new AidenRemoteServiceError("not_found", "This image is unavailable.", 404);
      }
      return {
        bytes,
        mimeType: attachment.mimeType,
        ...(attachment.sha256 ? { sha256: attachment.sha256 } : {}),
      };
    }
    throw new AidenRemoteServiceError("not_found", "This image is unavailable.", 404);
  }

  /** An image's bytes: inline in an older chat, otherwise from its own file. */
  /** The attachments with each stored image's bytes read back from its file, for staging a new upload. */
  private async withImageBytes(attachments: readonly Attachment[]): Promise<Attachment[]> {
    return Promise.all(
      attachments.map(async (attachment) => {
        if (attachment.kind !== "image" || attachment.data !== undefined) return attachment;
        const bytes = await this.imageBytes(attachment);
        return bytes ? { ...attachment, data: bytes.toString("base64") } : attachment;
      }),
    );
  }

  private async imageBytes(attachment: Attachment): Promise<Buffer | undefined> {
    if (typeof attachment.data === "string") return Buffer.from(attachment.data, "base64");
    if (!attachment.sha256 || !this.options.chatStore.readImage) return undefined;
    const bytes = await this.options.chatStore
      .readImage(attachment.sha256, attachment.size)
      .catch(() => undefined);
    return bytes ? Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength) : undefined;
  }

  revokeDevice(deviceId: string): void {
    this.attachments.revokeDevice(deviceId);
  }

  /**
   * Runs one phone create or move at a time while No workspace folders are in play, so two
   * requests aimed at the same empty hidden folder cannot both see it free and share it.
   */
  private assigningNoWorkspace<T>(assign: () => Promise<T>): Promise<T> {
    if (!this.options.noWorkspace) return assign();
    const run = this.noWorkspaceAssignments.then(assign, assign);
    this.noWorkspaceAssignments = run.catch(() => undefined);
    return run;
  }

  private noWorkspaceAssignments: Promise<unknown> = Promise.resolve();

  async create(deviceId: string, key: string, input: unknown): Promise<AidenRemoteChatProjection> {
    const parsed = parseCreate(input);
    try {
      return await this.executeIdempotent(
        { deviceId, route: "POST /chats", resourceId: "chat-registry", key },
        parsed,
        async () => {
          const owner = ephemeralOwner(deviceId, key);
          const selection =
            parsed.providerId || parsed.model
              ? await this.options.models.resolve(parsed.providerId, parsed.model)
              : undefined;
          const created = await this.assigningNoWorkspace(async () => {
            // Only a phone that knows the Chats group (revision 51) asks for a folder of its own;
            // an older phone keeps the workspace it named, as it always has.
            const target = parsed.noWorkspace
              ? await this.options.noWorkspace?.target(parsed.workspaceId)
              : undefined;
            const assignment = typeof target === "object" ? target : undefined;
            const workspaceId =
              assignment?.workspaceId ?? (typeof target === "string" ? target : parsed.workspaceId);
            let uncertain = false;
            try {
              const reportAnalytics =
                !isChatAudience(deviceId) &&
                (await this.options.deviceReportsAnalytics?.(deviceId)) !== false;
              // A chat a lead chat (or a Bot's conversation) starts records its lead, once, at creation.
              const lead = chatAudienceLead(deviceId);
              const leadBot = lead ? await this.options.botOfChat?.(lead) : undefined;
              const startedBy: ChatStartedByV1 | undefined = !lead
                ? undefined
                : leadBot
                  ? { version: 1, kind: "bot", botId: leadBot, chatId: lead, at: Date.now() }
                  : { version: 1, kind: "chat", chatId: lead, at: Date.now() };
              return await this.options.application.create(
                {
                  workspaceId,
                  ...(selection
                    ? { providerId: selection.providerId, model: selection.modelId }
                    : {}),
                },
                owner,
                ...(reportAnalytics && !startedBy
                  ? []
                  : ([
                      {
                        ...(reportAnalytics ? {} : { reportAnalytics: false }),
                        ...(startedBy ? { startedBy } : {}),
                      },
                    ] as const)),
              );
            } catch (error) {
              uncertain = isChatCreateReconciliationRequiredError(error);
              if (!uncertain && workspaceId !== parsed.workspaceId) {
                await this.options.noWorkspace?.release(workspaceId).catch(() => undefined);
              }
              throw error;
            } finally {
              if (!uncertain) assignment?.release();
            }
          });
          if (!created)
            throw new AidenRemoteServiceError(
              "internal_error",
              "Aiden could not create the chat.",
              500,
            );
          this.options.notifyChanged?.(created.id);
          return projectAidenRemoteChat(created);
        },
      );
    } catch (error) {
      return this.mapOperationError(error);
    }
  }

  async rename(
    chatId: string,
    revision: string,
    input: unknown,
  ): Promise<AidenRemoteChatProjection> {
    const title = parseTitle(input);
    const id = safeId(chatId, "chat");
    const updated = await this.options.application.rename(id, title, {
      assertCurrent: (chat) => this.requireChatRevision(revision, chat),
    });
    this.deleteChatCacheEntry(id);
    this.options.notifyChanged?.(chatId);
    return projectAidenRemoteChat(updated);
  }

  async move(
    deviceId: string,
    chatId: string,
    revision: string,
    key: string,
    input: unknown,
  ): Promise<AidenRemoteChatProjection> {
    const classification = await this.classify(chatId);
    if (classification.botId) {
      // Bot chats are permanently bound to their hidden managed home. The
      // ordinary workspace move route must never be able to rebind them.
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    const parsed = parseMove(input);
    try {
      return await this.executeIdempotent(
        { deviceId, route: "POST /chats/{id}/move", resourceId: safeId(chatId, "chat"), key },
        { revision, ...parsed },
        async () => {
          // The release runs inside the same turn, so no other assignment can claim the folder
          // between the emptiness check and its removal.
          const moved = await this.assigningNoWorkspace(async () => {
            const previous = (await this.options.application.list()).find(
              (entry) => entry.id === chatId,
            );
            const workspaceId = parsed.workspaceId;
            const moved = await this.options.application.moveEmptyToWorkspace(chatId, workspaceId, {
              assertCurrent: (chat) => this.requireChatRevision(revision, chat),
            });
            const left = previous ? persistedChatWorkspaceId(previous.workspaceId) : undefined;
            // Best effort: the move is already saved, so a failed release must not turn it into an
            // error (startup clears hidden folders left without a chat).
            if (left && left !== workspaceId)
              await this.options.noWorkspace?.release(left).catch(() => undefined);
            return moved;
          });
          this.deleteChatCacheEntry(chatId);
          this.options.notifyChanged?.(chatId);
          return projectAidenRemoteChat(moved!);
        },
      );
    } catch (error) {
      return this.mapOperationError(error);
    }
  }

  /** Whether this host makes worktrees for phones' first messages (`chat:new-worktree`). */
  get supportsNewWorktrees(): boolean {
    return this.options.newWorktrees !== undefined;
  }

  /**
   * Contract revision 53: put an empty chat in a new managed worktree made
   * from its workspace, named from the message about to be sent, so that
   * message runs there. The worktree is keyed by the chat, so a retry never
   * makes a second one. An empty chat that is already in the worktree made
   * for it (an earlier attempt finished after the phone stopped waiting)
   * answers with that worktree, whatever revision or key the retry carries. A chat that
   * already has messages stays where it is.
   */
  async moveToNewWorktree(
    deviceId: string,
    chatId: string,
    revision: string,
    key: string,
    input: unknown,
    /** Set only in-process, for a chat a lead chat started (Phase 5, D5); never from a phone. */
    worktree: AidenRemoteNewWorktreeOptions = {},
  ): Promise<{ chat: AidenRemoteChatProjection; branch: string }> {
    const newWorktrees = this.options.newWorktrees;
    if (!newWorktrees)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    const classification = await this.classify(chatId);
    if (classification.botId) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    let parsed: AidenRemoteChatNewWorktreeRequest;
    try {
      parsed = parseAidenRemoteChatNewWorktreeRequest(input);
    } catch {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The new worktree request is invalid.",
        400,
      );
    }
    const notEmpty = () =>
      new AidenRemoteServiceError(
        "operation_stale",
        "This chat already has messages, so it stays in its workspace.",
        409,
      );
    try {
      return await this.executeIdempotent(
        { deviceId, route: "POST /chats/{id}/worktree", resourceId: safeId(chatId, "chat"), key },
        // The revision stays out of the digest: a phone that kept its key after
        // a lost answer retries with the chat's newer revision, and must get
        // the worktree rather than a refusal. The action checks the revision.
        { text: parsed.text },
        async () => {
          const chat = await this.chat(chatId);
          if (chat.messages.length === 0 && chat.workspaceId) {
            const branch = await newWorktrees.worktreeBranch(
              chatId,
              chat.workspaceId,
              worktree.key,
            );
            if (branch) return { chat: projectAidenRemoteChat(chat), branch };
          }
          // Messages first: appending one changes the revision, and a chat that
          // has them must answer operation_stale, not a revision conflict.
          if (chat.messages.length > 0) throw notEmpty();
          this.requireChatRevision(revision, chat);
          if (!chat.workspaceId) {
            throw new AidenRemoteServiceError(
              "workspace_unavailable",
              "This chat has no workspace to make a worktree from.",
              409,
            );
          }
          const sourceWorkspaceId = chat.workspaceId;
          let created: { workspaceId: string; branch: string };
          try {
            created = await newWorktrees.create(
              deviceId,
              sourceWorkspaceId,
              parsed.text,
              chatId,
              worktree,
            );
          } catch (error) {
            if (error instanceof AidenRemoteServiceError) throw error;
            throw new AidenRemoteServiceError(
              "git_capability_denied",
              "Aiden couldn't make the worktree on your computer. Try again, or send without New worktree.",
              409,
            );
          }
          let moved: Chat;
          try {
            moved = (await this.options.application.moveEmptyToWorkspace(
              chatId,
              created.workspaceId,
              {
                assertCurrent: (current) => {
                  if (current.messages.length > 0) throw notEmpty();
                  // Moved elsewhere while the worktree was being made: that choice stands.
                  this.requireChatRevision(revision, current);
                },
              },
            )) as Chat;
          } catch (error) {
            const current = await this.chat(chatId).catch(() => undefined);
            // The chat stayed out of the worktree made for it: take it away again.
            if (current?.workspaceId !== created.workspaceId) {
              await newWorktrees.discard?.(created.workspaceId).catch(() => undefined);
            }
            if (error instanceof AidenRemoteServiceError) throw error;
            if (current && current.messages.length > 0) throw notEmpty();
            throw new AidenRemoteServiceError(
              "operation_in_progress",
              "The chat is busy. Try again in a moment.",
              409,
              true,
            );
          }
          this.deleteChatCacheEntry(chatId);
          this.options.notifyChanged?.(chatId);
          return { chat: projectAidenRemoteChat(moved), branch: created.branch };
        },
      );
    } catch (error) {
      return this.mapOperationError(error);
    }
  }

  /** Whether this host serves visuals to the phone viewer (`chat-visual-viewer-v1`). */
  get supportsVisualViewer(): boolean {
    return this.options.visualViewer !== undefined;
  }

  /**
   * The phone viewer document for one visual a message projects. Only visuals
   * the chat projection lists can be opened, with the same images the desktop
   * draws them with; anything else is `not_found`.
   */
  async visualDocument(
    chatId: string,
    visualId: string,
    appearance: VisualViewerAppearance,
  ): Promise<string> {
    const viewer = this.options.visualViewer;
    if (!viewer)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    if (!VISUAL_ID.test(visualId)) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The visual identifier is invalid.",
        400,
      );
    }
    const chat = await this.chat(chatId);
    const unavailable = () =>
      new AidenRemoteServiceError("not_found", "This visual is unavailable.", 404);
    for (const message of chat.messages) {
      if (!messageMayHoldVisual(message, visualId)) continue;
      const storedTimeline = projectMessageTimeline(message);
      const projected = projectMessageVisuals(
        message,
        projectMessageAttachments(message, storedTimeline),
        storedTimeline,
      ).find((visual) => visual.id === visualId);
      if (!projected) continue;
      let source: VisualViewerSource;
      if (projected.kind === "html") {
        const html = await viewer.htmlFor(chat.id, visualId);
        if (!html) throw unavailable();
        source = {
          kind: "html",
          title: projected.title,
          html,
          ...(projected.layout ? { layout: projected.layout } : {}),
        };
      } else {
        const visual = parseChatUiVisuals(message.uiVisuals)?.find(
          (candidate) => candidate.id === visualId,
        );
        if (!visual) throw unavailable();
        const attachments = (
          await Promise.all(
            // Stored images carry no bytes in the chat; read them back first so
            // the same eligibility rules as the desktop apply.
            visualSnapshotImages(
              visual,
              await this.withImageBytes(safeStoredAttachments(message.attachments) ?? []),
            ).map(async (attachment) =>
              attachment.data
                ? [{ id: attachment.id, mimeType: attachment.mimeType, data: attachment.data }]
                : [],
            ),
          )
        ).flat();
        source = {
          kind: "ui",
          title: projected.title,
          visual,
          attachments,
          ...(projected.layout ? { layout: projected.layout } : {}),
        };
      }
      try {
        return await viewer.render(source, appearance);
      } catch (error) {
        if (error instanceof AidenRemoteServiceError) throw error;
        throw unavailable();
      }
    }
    throw unavailable();
  }

  /** Whether this host serves the agent's browser recordings (revision 46). */
  get supportsBrowserRecordings(): boolean {
    return this.options.browserRecordings !== undefined;
  }

  /**
   * The video a completed `browser_recording_stop` step in this chat saved.
   * Only a recording one of the chat's own timelines names can be read, saved
   * or still running, so a device that may read one chat can't read another
   * chat's recordings.
   */
  async browserRecording(
    chatId: string,
    recordingId: string,
  ): Promise<{ bytes: Buffer; mimeType: string }> {
    const recordings = this.options.browserRecordings;
    if (!recordings)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    if (!isBrowserRecordingId(recordingId)) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The recording identifier is invalid.",
        400,
      );
    }
    const chat = await this.chat(chatId);
    const unavailable = () =>
      new AidenRemoteServiceError(
        "not_found",
        "This recording is no longer on your computer.",
        404,
      );
    const named = chat.messages.some((message) =>
      parseGenerationTimeline(message.timeline, message.content.length)?.steps.some(
        (step) => isToolStep(step) && step.recording?.id === recordingId,
      ),
    );
    if (!named && recordings.namedByLiveRun?.(chatId, recordingId) !== true) throw unavailable();
    const stored = await recordings.read(recordingId).catch(() => undefined);
    if (!stored) throw unavailable();
    return { bytes: stored.data, mimeType: stored.mimeType };
  }

  /** Whether this host projects context pressure (`chat-context-pressure-v1`). */
  get supportsContextPressure(): boolean {
    return this.options.contextPressure !== undefined;
  }

  /**
   * The next-request context pressure the host's own composer meter shows,
   * reduced to the wire allowlist. `selection` prices a model the device has
   * picked but not yet sent with; it must be one the host has configured.
   * Bot chats are not projected (`not_found`), like forks.
   */
  async contextPressure(
    chatId: string,
    selection?: { providerId: string; modelId: string },
  ): Promise<AidenRemoteChatContextPressure> {
    const project = this.options.contextPressure;
    if (!project)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    const authoritative = await this.chat(chatId);
    if (authoritative.botId) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    let priced: { providerId: string; modelId: string } | undefined;
    if (selection) {
      let resolved: { providerId: string; modelId: string };
      try {
        resolved = await this.options.models.resolve(selection.providerId, selection.modelId, {
          allowExistingPinnedGemini:
            authoritative.providerId === "google" &&
            selection.providerId === authoritative.providerId &&
            selection.modelId === authoritative.model,
        });
      } catch (error) {
        if (error instanceof AidenRemoteServiceError && error.code === "invalid_request") {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "That provider and model are not available on this computer.",
            400,
          );
        }
        throw error;
      }
      priced = { providerId: resolved.providerId, modelId: resolved.modelId };
    }
    const pressure = await project(chatId, priced);
    let projected: AidenRemoteContextPressure | null = null;
    if (pressure !== null) {
      try {
        projected = projectAidenRemoteContextPressure(pressure);
      } catch {
        // The desktop meter drops a projection it cannot read; so does the wire.
        projected = null;
      }
    }
    return parseAidenRemoteChatContextPressure({ chatId, pressure: projected });
  }

  /** Whether this host can fork chats (`chat-fork-v1`). */
  get supportsForks(): boolean {
    return this.options.forks !== undefined;
  }

  /** Whether this host can continue a chat whose folder is gone in a new chat (revision 64). */
  get supportsContinueInNewChat(): boolean {
    return this.options.forks?.service.supportsContinue === true;
  }

  /** Whether a turn can save its selection as the chat's own (revision 70, `chat:agent-slider`). */
  get supportsAgentSlider(): boolean {
    return this.options.deviceSupportsAgentSlider !== undefined;
  }

  /** Whether this host can fork with a summary (`chat-fork-summary-v1`). */
  get supportsForkSummaries(): boolean {
    return (
      this.options.forks?.service.supportsSummaries === true &&
      this.options.forks.summaries !== undefined
    );
  }

  /**
   * Fork a regular chat at one message. `after` keeps the chosen settled
   * reply; `before` keeps everything before the chosen prompt and returns
   * that prompt as `prefill` so the device can edit and resend it. With
   * `continueIn` (revision 64) the whole conversation, through its newest
   * reply, goes to a new chat in another workspace because this chat's folder
   * is gone; the original stays as it is.
   */
  async fork(
    deviceId: string,
    chatId: string,
    revision: string,
    key: string,
    input: unknown,
  ): Promise<AidenRemoteChatForkResult> {
    const forks = this.options.forks;
    if (!forks)
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    const classification = await this.classify(chatId);
    if (classification.botId) {
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    const parsed = parseFork(input);
    if (parsed.summary && !this.supportsForkSummaries) {
      throw new AidenRemoteServiceError(
        "not_found",
        "Fork with summary is not available on this computer.",
        404,
      );
    }
    if (parsed.continueIn) {
      if (!this.supportsContinueInNewChat) {
        throw new AidenRemoteServiceError(
          "not_found",
          "Continuing in a new chat is unavailable on this host.",
          404,
        );
      }
      if ((await this.options.deviceSupportsContinueInNewChat?.(deviceId)) !== true) {
        throw new AidenRemoteServiceError(
          "capability_denied",
          "This device does not have access to that Aiden capability.",
          403,
        );
      }
    }
    try {
      return await this.executeIdempotent(
        { deviceId, route: "POST /chats/{id}/fork", resourceId: safeId(chatId, "chat"), key },
        { revision, ...parsed },
        async () => {
          let cut: ChatMessage | undefined;
          // A fork before a prompt hands that prompt back to edit and resend.
          const prefillSource = () =>
            !parsed.continueIn && parsed.position === "before" && cut?.role === "user"
              ? {
                  text: boundedUnicodeScalarPrefix(cut.content, 200_000),
                  stored: safeStoredAttachments(cut.attachments) ?? [],
                }
              : undefined;
          let forked: Chat;
          try {
            forked = await forks.service.fork(
              parsed.continueIn
                ? { chatId, continueIn: parsed.continueIn }
                : {
                    chatId,
                    forkAt: { messageId: parsed.messageId, position: parsed.position },
                    ...(parsed.summary ? { summary: parsed.summary } : {}),
                  },
              {
                admitWorkspace: (workspaceId) => forks.admitWorkspace(workspaceId),
                assertSource: (source) => {
                  this.requireChatRevision(revision, source);
                  if (!parsed.continueIn)
                    cut = source.messages.find((message) => message.id === parsed.messageId);
                },
                // A response that cannot be sent or replayed must not leave a new chat behind.
                assertInstallable: (chat) => {
                  const prefill = prefillSource();
                  this.forkResult(
                    chat,
                    prefill && {
                      text: prefill.text,
                      attachments: prefill.stored
                        .slice(0, MAX_AIDEN_REMOTE_ATTACHMENTS_PER_TURN)
                        .map(largestStagedAttachment),
                    },
                  );
                },
              },
            );
          } catch (error) {
            if (isChatForkError(error)) throw forkRemoteError(error);
            if (isChatCreateReconciliationRequiredError(error)) {
              throw new AidenOperationUnknownOutcomeError();
            }
            throw error;
          }
          this.options.notifyChanged?.(forked.id);
          const prefill = prefillSource();
          const staged =
            prefill && prefill.stored.length > 0
              ? this.attachments.stage(
                  deviceId,
                  forked.id,
                  await this.withImageBytes(prefill.stored),
                ).staged
              : [];
          return this.forkResult(forked, prefill && { text: prefill.text, attachments: staged });
        },
      );
    } catch (error) {
      return this.mapOperationError(error);
    }
  }

  /** The fork response, refused when it is too large to send or to replay. */
  private forkResult(
    chat: Chat,
    prefill: { text: string; attachments: AidenRemoteAttachmentProjection[] } | undefined,
  ): AidenRemoteChatForkResult {
    const result: AidenRemoteChatForkResult = {
      chat: this.project(chat),
      ...(prefill
        ? {
            prefill: {
              text: prefill.text,
              ...(prefill.attachments.length > 0 ? { attachments: prefill.attachments } : {}),
            },
          }
        : {}),
    };
    const tooLarge = () =>
      new AidenRemoteServiceError(
        "payload_too_large",
        "This chat is too large to fork from a paired device. Fork it on your computer.",
        413,
      );
    if (Buffer.byteLength(JSON.stringify(result), "utf8") > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES) {
      throw tooLarge();
    }
    try {
      assertDurableOperationResult(result);
    } catch (error) {
      if (error instanceof AidenOperationContractError) throw tooLarge();
      throw error;
    }
    return result;
  }

  /** Try a failed fork summary again with the same focus. */
  async retryForkSummary(chatId: string): Promise<AidenRemoteChatProjection> {
    const summaries = await this.forkSummaries(chatId);
    return this.project(await this.settleForkSummary(chatId, () => summaries.retry(chatId)));
  }

  /** Continue without the summary: the fork becomes a plain fork. */
  async skipForkSummary(chatId: string): Promise<AidenRemoteChatProjection> {
    const summaries = await this.forkSummaries(chatId);
    return this.project(await this.settleForkSummary(chatId, () => summaries.skip(chatId)));
  }

  /** Stop a running summary; it becomes failed. False when none was running. */
  async cancelForkSummary(chatId: string): Promise<{ cancelled: boolean }> {
    const summaries = await this.forkSummaries(chatId);
    return { cancelled: summaries.cancel(chatId) };
  }

  private async forkSummaries(chatId: string) {
    const summaries = this.options.forks?.summaries;
    if (!summaries || !this.supportsForkSummaries) {
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    }
    const chat = await this.chat(chatId);
    if (chat.botId || !chat.forkedFrom?.summary) {
      throw new AidenRemoteServiceError("not_found", "This chat has no fork summary.", 404);
    }
    return summaries;
  }

  private async settleForkSummary(chatId: string, action: () => Promise<Chat>): Promise<Chat> {
    let chat: Chat;
    try {
      chat = await action();
    } catch (error) {
      // The summary moved on (finished, retried or cancelled elsewhere).
      if (error instanceof ForkSummaryStateError) {
        throw new AidenRemoteServiceError("revision_conflict", error.message, 409);
      }
      throw error;
    }
    this.deleteChatCacheEntry(chatId);
    this.options.notifyChanged?.(chatId);
    return chat;
  }

  async remove(chatId: string, revision: string): Promise<void> {
    const classification = await this.classify(chatId);
    if (classification.botId) {
      // A Bot owns one persistent conversation. It can be retained by
      // archiving the Bot, but the generic chat endpoint must never delete it.
      throw new AidenRemoteServiceError("not_found", "This Aiden chat no longer exists.", 404);
    }
    const id = safeId(chatId, "chat");
    await this.options.application.remove(id, {
      assertCurrent: (chat) => this.requireChatRevision(revision, chat),
    });
    this.deleteChatCacheEntry(id);
    this.options.notifyChanged?.(chatId);
  }

  /**
   * Bounded invocable-skill catalog for one chat. Regular chats see the same
   * workspace projection the desktop slash palette consumes; Bot chats see
   * only the skills their Full/Custom authority currently allows. Chats
   * without a real workspace have no invocable skills and return empty.
   */
  async chatSkillCatalog(
    deviceId: string,
    chatId: string,
    acceptsBuiltin = false,
  ): Promise<{ skills: SkillCatalogEntry[] }> {
    if (!this.options.skillCatalog) {
      throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
    }
    const authoritative = await this.chat(chatId);
    const workspaceId = persistedChatWorkspaceId(authoritative.workspaceId);
    if (workspaceId === ASSISTANT_WORKSPACE_ID) {
      return { skills: [] };
    }
    let skills: readonly SkillCatalogEntry[];
    try {
      skills = authoritative.botId
        ? await (this.options.botSkillCatalog?.(
            deviceId,
            authoritative.botId,
            authoritative.id,
            workspaceId,
          ) ?? [])
        : await this.options.skillCatalog(workspaceId);
    } catch (error) {
      throw skillInvocationRemoteError(error);
    }
    // The registry projection is already renderer-safe; revalidating through
    // the remote parser pins the exact wire contract at the boundary.
    return parseAidenRemoteSkillCatalog({
      skills: acceptsBuiltin ? skills : skills.filter((skill) => skill.source !== "builtin"),
    });
  }

  async startTurn(
    deviceId: string,
    chatId: string,
    key: string,
    input: unknown,
  ): Promise<{
    turnId: string;
    streamId: string;
    status: "accepted";
    message: AidenRemoteMessageProjection;
  }> {
    const parsed = parseTurn(input);
    if (this.options.durableBotSessions?.() && (await this.chat(chatId)).botId) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        AIDEN_REMOTE_LEGACY_BOT_TURN_MESSAGE,
        400,
      );
    }
    if (parsed.skill && (await this.options.deviceSupportsSkillInvocation?.(deviceId)) !== true) {
      throw new AidenRemoteServiceError(
        "capability_denied",
        "This device does not have access to that Aiden capability.",
        403,
      );
    }
    try {
      return await this.executeIdempotent(
        { deviceId, route: "POST /chats/{id}/turns", resourceId: safeId(chatId, "chat"), key },
        parsed,
        async () => {
          const authoritative = await this.chat(chatId);
          await this.refuseIfBotPaused(authoritative);
          await this.refuseIfOverSpendingLimit(authoritative);
          const requestedProviderId = parsed.providerId ?? authoritative.providerId;
          const requestedModelId = parsed.modelId ?? authoritative.model;
          const preservesPinnedGemini =
            authoritative.providerId === "google" &&
            requestedProviderId === authoritative.providerId &&
            requestedModelId === authoritative.model;
          const selection = await this.options.models.resolve(
            requestedProviderId,
            requestedModelId,
            { allowExistingPinnedGemini: preservesPinnedGemini },
          );
          if (
            authoritative.botId &&
            (!authoritative.providerId ||
              !authoritative.model ||
              selection.providerId !== authoritative.providerId ||
              selection.modelId !== authoritative.model)
          ) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              "This Bot uses its saved AI connection and model. Reload it before sending.",
              400,
            );
          }
          let supportsCompanionImages = false;
          if (authoritative.botId) {
            const preflight = this.options.botTurnAuthorityPreflight;
            if (!preflight) {
              throw new Error("Bot turn authority is unavailable.");
            }
            const preflightResult = await preflight({
              audienceId: this.botAudienceFor(deviceId),
              botId: authoritative.botId,
              chatId: authoritative.id,
              providerId: selection.providerId,
              model: selection.modelId,
            });
            supportsCompanionImages = preflightResult?.supportsCompanionImages === true;
          }
          // Revision 70: a slider device echoes the chat's saved level, which
          // the desktop may have saved unfitted. It runs at the level the model
          // offers, as on the desktop; other devices keep the strict check.
          const holdsAgentSlider =
            (await this.options.deviceSupportsAgentSlider?.(deviceId)) === true;
          if (
            !holdsAgentSlider &&
            parsed.thinkingLevel &&
            selection.thinkingLevels.length > 0 &&
            !selection.thinkingLevels.includes(parsed.thinkingLevel)
          ) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              "That thinking level is unavailable.",
              400,
            );
          }
          const turnThinkingLevel =
            holdsAgentSlider && parsed.thinkingLevel
              ? fittedThinkingLevel(
                  selection.providerId,
                  selection.thinkingLevels.filter(isGenerationThinkingLevel),
                  parsed.thinkingLevel,
                )
              : parsed.thinkingLevel;
          if (
            this.attachments.requiresImageInput(deviceId, chatId, parsed.attachmentIds) &&
            !selection.supportsImages &&
            !supportsCompanionImages
          ) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              authoritative.botId
                ? "This Bot needs an image model before it can read photos. Open Edit Bot, choose Image Understanding, then try again."
                : "The selected model can’t read images. Choose an image-capable model, then try again.",
              400,
            );
          }
          // An unreadable setting falls back to the default rather than failing the turn.
          const inlineVisuals = await this.options.inlineVisuals?.().catch(() => undefined);
          const turnId = `turn_${randomUUID()}`;
          const streamId = `stream_${randomUUID()}`;
          const owner = this.options.streams.create(deviceId, streamId, chatId, turnId);
          const workspaceId = persistedChatWorkspaceId(authoritative.workspaceId);
          let accepted = false;
          const outsideApp =
            !isChatAudience(deviceId) &&
            (await this.options.deviceIsOutsideApp?.(deviceId)) === true;
          const surface = remoteGenerationSurface({
            chatId,
            turnId,
            streamId,
            ownerId: owner.owner.documentId,
            workspaceId,
            providerId: selection.providerId,
            model: selection.modelId,
            thinkingLevel: turnThinkingLevel,
            ...(authoritative.botId ? { botAudienceId: this.botAudienceFor(deviceId) } : {}),
            ...(inlineVisuals ? { inlineVisuals } : {}),
            // A lead chat's started chat asks on the desktop card, which always reads questions.
            ...(isChatAudience(deviceId) ||
            (await this.options.deviceSupportsQuestionPrompts?.(deviceId)) === true
              ? {}
              : { questionPromptsUnavailable: true }),
            ...(isChatAudience(deviceId) ? { leadChatTurn: true } : {}),
            ...(outsideApp
              ? { excludeToolNames: OUTSIDE_APP_EXCLUDED_TOOLS, approvalsUnavailable: true }
              : {}),
            onTurnAccepted: () => {
              accepted = true;
              this.options.streams.markRunning(deviceId, streamId);
            },
          });
          const turn = beginSurfaceGeneration(this.options.generation.beginChatTurn, surface);
          if (!turn) {
            owner.invalidate();
            this.options.streams.markStartError(
              deviceId,
              streamId,
              new Error("This chat already has a response in progress."),
            );
            throw new AidenRemoteServiceError(
              "turn_already_active",
              "This chat already has a response in progress.",
              409,
            );
          }
          const messageId = `message_${randomUUID()}`;
          let appended = false;
          let appendedChat: Chat | undefined;
          // Held, not spent, until the append runs: every refusal before it
          // (busy, workspace changing, skill unavailable) gives the uploads
          // back so the phone's resend under a fresh key can still use them.
          let taken: ReturnType<AidenRemoteAttachmentStore["reserve"]> | undefined;
          let appendAttempted = false;
          try {
            turn.onReleased(owner.owner.onInvalidated(turn.release));
            // Again now that this turn holds the chat. A pause recorded after
            // this check is enforced on the generation: it checks again once
            // registered, and the pause stops the chat's running work.
            await this.refuseIfBotPaused(authoritative);
            const folderRefusal =
              workspaceId && !authoritative.botId
                ? await this.options.workspaceFolderRefusal?.(workspaceId)
                : undefined;
            if (folderRefusal) {
              // Nothing ran, so the same send runs once the folder is back.
              // Older phones refuse unknown detail keys, so only a device that
              // negotiated Continue in a new chat hears why and whether it can.
              const details =
                (await this.options.deviceSupportsContinueInNewChat?.(deviceId)) === true
                  ? {
                      reason: folderRefusal.reason,
                      canContinueInNewChat:
                        this.supportsContinueInNewChat &&
                        continueInNewChatForkPoint(authoritative.messages) !== undefined,
                    }
                  : undefined;
              throw new AidenOperationNotExecutedError(
                new AidenRemoteServiceError(
                  "workspace_unavailable",
                  folderRefusal.message,
                  409,
                  false,
                  details,
                ),
              );
            }
            taken =
              parsed.attachmentIds === undefined
                ? undefined
                : this.attachments.reserve(deviceId, chatId, parsed.attachmentIds);
            const attachments = taken?.attachments;
            try {
              if (parsed.skill) turn.reserveSkillPreparation();
              turn.reserveAppendPayload(
                Buffer.byteLength(parsed.text, "utf8") +
                  attachmentRepresentationBytes(attachments) +
                  1_024,
              );
            } catch (error) {
              throw turnReservationRemoteError(error);
            }
            // The lease reserves, prepares, and hands the expanded prompt to
            // generation exactly like a desktop send; the stored message keeps
            // the user's own text plus safe skill provenance.
            let preparedSkill: PreparedSkillInvocation | undefined;
            let workspaceAdmission: { signal: AbortSignal; release: () => void } | undefined;
            if (parsed.skill) {
              const resolveFresh = this.options.resolveSkillInvocation;
              if (!resolveFresh) {
                throw new AidenRemoteServiceError(
                  "not_found",
                  "This endpoint is unavailable.",
                  404,
                );
              }
              let admission: { signal: AbortSignal; release: () => void };
              try {
                admission = workspaceMutationGate.admit(
                  requireSkillInvocationWorkspace(workspaceId),
                );
              } catch (error) {
                throw error instanceof SkillInvocationError
                  ? skillInvocationRemoteError(error)
                  : new AidenRemoteServiceError(
                      "rate_limited",
                      error instanceof Error
                        ? error.message
                        : "The workspace is changing. Try again in a moment.",
                      429,
                      true,
                    );
              }
              workspaceAdmission = admission;
              const abortTurn = () => turn.release();
              admission.signal.addEventListener("abort", abortTurn, {
                once: true,
              });
              turn.onReleased(() => {
                admission.signal.removeEventListener("abort", abortTurn);
                admission.release();
              });
              try {
                preparedSkill = await prepareSkillInvocationForAppend(
                  {
                    invocationId: parsed.skill.invocationId,
                    role: "user",
                    content: parsed.text,
                    attachments,
                    workspaceId: requireSkillInvocationWorkspace(workspaceId),
                    userMessageId: messageId,
                  },
                  resolveFresh,
                );
                turn.prepareSkillInvocation(preparedSkill);
              } catch (error) {
                throw skillInvocationRemoteError(error);
              }
            }
            // Revision 70: a phone with the Agent Slider keeps the chat on the
            // stop it chose, as the desktop composer does, only when the turn
            // asks to and names that stop's model, and the host keeps a slider.
            // The level that runs is saved in the message's own write, so a
            // refused send leaves none behind; a model without levels saves none.
            const savesSliderSelection =
              holdsAgentSlider &&
              parsed.saveSelection === true &&
              parsed.providerId !== undefined &&
              parsed.modelId !== undefined &&
              !authoritative.botId &&
              (await this.options.hostHasAgentSlider?.()) === true;
            appendAttempted = true;
            const chat = await appendChatMessageWithReconciliation({
              messageId,
              append: () =>
                this.options.chatStore.appendMessage(
                  chatId,
                  {
                    id: messageId,
                    role: "user",
                    content: parsed.text,
                    ...(attachments?.length ? { attachments } : {}),
                    ...(preparedSkill ? { skill: preparedSkill.provenance } : {}),
                    // The lead chat sent it: the desktop labels it "From “<lead>”".
                    ...(isChatAudience(deviceId) ? { fromLeadChat: true as const } : {}),
                  },
                  {
                    providerId: selection.providerId,
                    model: selection.modelId,
                    expectedWorkspaceId: workspaceId,
                    isCurrent: () => turn.isActive() && workspaceAdmission?.signal.aborted !== true,
                    ...(savesSliderSelection ? { thinkingLevel: turnThinkingLevel ?? null } : {}),
                  },
                ),
              recover: () => this.options.chatStore.get(chatId),
            });
            appended = true;
            appendedChat = chat;
            this.deleteChatCacheEntry(chatId);
            if (preparedSkill) reportSkillUsed(preparedSkill.provenance);
            // The person wrote in it, so a snoozed chat is back. Never blocks
            // or fails the send; Pin and Done are left alone.
            void this.options.triage?.wake?.(chatId).catch(() => undefined);
            taken?.commit();
            turn.settleAsyncWork();
            const started = await startSurfaceGeneration(
              this.options.generation.start,
              surface,
              owner.owner,
            );
            if (
              started &&
              !isChatAudience(deviceId) &&
              (await this.options.deviceReportsAnalytics?.(deviceId)) !== false
            ) {
              reportChatMessageSent({
                providerId: selection.providerId,
                model: selection.modelId,
                thinkingLevel: turnThinkingLevel,
                origin: authoritative.botId
                  ? "bot"
                  : async () =>
                      (await this.options.deviceIsPeer?.(deviceId)) === true ? "peer" : "phone",
                inWorkspace: async () =>
                  !authoritative.botId &&
                  (await this.options.isFolderWorkspace?.(workspaceId)) === true,
              });
            }
            if (!started && !accepted) {
              turn.release();
              this.options.streams.markStartError(
                deviceId,
                streamId,
                new Error("Generation stopped before it could begin."),
              );
            }
            this.options.notifyChanged?.(chatId);
            const message = chat.messages.find((candidate) => candidate.id === messageId)!;
            return {
              turnId,
              streamId,
              status: "accepted" as const,
              message: projectAidenRemoteChat({ ...chat, messages: [message] }).messages[0]!,
            };
          } catch (error) {
            // Once the append was attempted the message may hold them.
            if (appendAttempted) taken?.commit();
            else taken?.restore();
            turn.release();
            turn.settleAsyncWork();
            this.options.streams.markStartError(deviceId, streamId, error);
            if (isAppendReconciliationRequiredError(error)) {
              throw new AidenOperationUnknownOutcomeError();
            }
            if (appended && appendedChat) {
              this.deleteChatCacheEntry(chatId);
              this.options.notifyChanged?.(chatId);
              const message = appendedChat.messages.find(
                (candidate) => candidate.id === messageId,
              )!;
              return {
                turnId,
                streamId,
                status: "accepted" as const,
                message: projectAidenRemoteChat({ ...appendedChat, messages: [message] })
                  .messages[0]!,
              };
            }
            throw error;
          }
        },
      );
    } catch (error) {
      return this.mapOperationError(error);
    }
  }

  /** A Bot the person paused takes no turns; nothing ran, so the same key runs once it is resumed. */
  private async refuseIfBotPaused(chat: Chat): Promise<void> {
    if (!chat.botId || (await this.options.botPaused?.(chat.botId)) !== true) return;
    throw new AidenOperationNotExecutedError(
      new AidenRemoteServiceError(
        "operation_stale",
        "This Bot is paused. Resume it to continue.",
        409,
      ),
    );
  }

  /** A chat over its spending limit takes no turns until more is allowed; nothing ran. */
  private async refuseIfOverSpendingLimit(chat: Chat): Promise<void> {
    const refusal = await this.options.spendingRefusal?.(chat);
    if (!refusal) return;
    throw new AidenOperationNotExecutedError(
      new AidenRemoteServiceError("operation_stale", refusal, 409),
    );
  }

  private mapOperationError(error: unknown): never {
    if (error instanceof AidenRemoteServiceError) throw error;
    if (error instanceof AidenOperationContractError) {
      const status = error.code === "idempotency_capacity" ? 429 : 409;
      throw new AidenRemoteServiceError(
        error.code,
        "This chat request cannot be safely repeated.",
        status,
      );
    }
    throw error;
  }
}
