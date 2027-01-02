import {
  type AidenRemoteChatProjection,
  type AidenRemoteChatForkLineageProjection,
  type AidenRemoteChatForkSummaryProjection,
  type AidenRemoteChatForkResult,
  type AidenRemoteChatSummaryProjection,
  type AidenRemoteChatSummaryPage,
} from "../aiden-remote-chats.js";
import { isRecord } from "../../shared/guards.js";
import {
  MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
  MAX_FORK_SUMMARY_TEXT_CHARS,
} from "../../../renderer/shared/chat-copy-contract.js";
import { parseAppControlPanels } from "../../../renderer/shared/app-controls.js";
import {
  parseAppProposalRefs,
  REMOTE_APP_PROPOSAL_KINDS,
} from "../../../renderer/shared/app-proposals.js";
import { parseChatInputSource } from "../../../renderer/shared/chat-input-source.js";
import { parseGenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import { GENERATION_THINKING_LEVELS } from "../../../renderer/shared/generation-thinking.js";
import { CHAT_ROW_STATES } from "../../../renderer/shared/chat-row-state.js";
import { isInboxBucket } from "../../../renderer/shared/inbox-state.js";
import {
  boundedText,
  characterLength,
  enumMember,
  boundedIntegerValue,
  hasOwn,
  requiredBooleanValue,
  assertExactKeys,
  dateTimeValue,
  assertNoPrivateChildProjectionFields,
  compareStrictRfc3339,
  boundedBotId,
  boundedRevision,
  assertNoForbiddenWireKeys,
  assertNoPrivateSummaryProjectionFields,
  assertBoundedString,
  requiredString,
} from "./primitives.js";
import {
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  AIDEN_REMOTE_MAX_CHAT_MESSAGES,
  AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT,
  AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH,
  AIDEN_REMOTE_SKILL_INVOCATION_ID_MAX_LENGTH,
  AIDEN_REMOTE_SKILL_NAME_MAX_LENGTH,
  AIDEN_REMOTE_SKILL_DESCRIPTION_MAX_LENGTH,
  AIDEN_REMOTE_SKILL_SOURCES,
  AIDEN_REMOTE_SKILL_UNAVAILABLE_REASON_MAX_LENGTH,
  AIDEN_REMOTE_SKILL_MAX_ENTRIES,
  AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS,
  AIDEN_REMOTE_MAX_BACKGROUND_JOBS,
  AIDEN_REMOTE_MAX_BACKGROUND_JOB_LABEL,
  AIDEN_REMOTE_BACKGROUND_JOB_STATES,
  AIDEN_REMOTE_MAX_BACKGROUND_JOB_PORTS,
  AIDEN_REMOTE_BACKGROUND_JOB_END_REASONS,
  AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT,
} from "./revisions.js";
import {
  type AidenRemoteSkillCatalogEntry,
  type AidenRemoteSkillCatalog,
  type AidenRemoteContextPressure,
  type AidenRemoteChatContextPressure,
  type AidenRemoteBackgroundJobs,
  type AidenRemoteBackgroundJob,
  type AidenRemoteChatNewWorktreeRequest,
  type AidenRemoteChatNewWorktreeResponse,
} from "./types.js";

function parseChatHtmlArtifactsProjection(
  value: unknown,
  label: string,
): NonNullable<AidenRemoteChatProjection["messages"][number]["htmlArtifacts"]> {
  if (!Array.isArray(value) || value.length > 40) {
    throw new Error(`${label} htmlArtifacts must contain at most 40 items.`);
  }
  const ids = new Set<string>();
  return value.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`${label} html artifact ${index} must be an object.`);
    const id = boundedText(entry.id, `${label} html artifact ${index} id`, 256);
    if (!/^[A-Za-z0-9._:-]{1,256}$/u.test(id) || ids.has(id)) {
      throw new Error(`${label} html artifact ${index} id is invalid.`);
    }
    ids.add(id);
    const title = boundedText(entry.title, `${label} html artifact ${index} title`, 120);
    if (title.trim() !== title) {
      throw new Error(`${label} html artifact ${index} title is invalid.`);
    }
    return { id, title };
  });
}

const CHAT_VISUAL_KEYS = new Set([
  "id",
  "kind",
  "title",
  "toolCallId",
  "fallbackText",
  "snapshotAttachmentId",
  "layout",
]);

/**
 * Additive in contract revision 28. Lenient per entry, like every client:
 * one malformed visual is dropped rather than failing the whole chat.
 */
function parseChatVisualsProjection(
  value: unknown,
  label: string,
  attachments: readonly { id: string }[] | undefined,
): NonNullable<AidenRemoteChatProjection["messages"][number]["visuals"]> {
  if (!Array.isArray(value) || value.length > 40) {
    throw new Error(`${label} visuals must contain at most 40 items.`);
  }
  const attachmentIds = new Set((attachments ?? []).map((attachment) => attachment.id));
  const ids = new Set<string>();
  const visuals: NonNullable<AidenRemoteChatProjection["messages"][number]["visuals"]> = [];
  for (const entry of value) {
    if (!isRecord(entry) || Object.keys(entry).some((key) => !CHAT_VISUAL_KEYS.has(key))) continue;
    const { id, kind, title, toolCallId, fallbackText, snapshotAttachmentId, layout } = entry;
    if (typeof id !== "string" || !/^[A-Za-z0-9._:-]{1,256}$/u.test(id) || ids.has(id)) continue;
    if (kind !== "ui" && kind !== "html") continue;
    if (
      typeof title !== "string" ||
      !title ||
      title.trim() !== title ||
      characterLength(title) > 120
    )
      continue;
    if (
      toolCallId !== undefined &&
      (typeof toolCallId !== "string" || !/^call-[1-9]\d*$/u.test(toolCallId))
    )
      continue;
    if (
      fallbackText !== undefined &&
      (typeof fallbackText !== "string" || !fallbackText || characterLength(fallbackText) > 4_000)
    )
      continue;
    if (
      snapshotAttachmentId !== undefined &&
      (typeof snapshotAttachmentId !== "string" || !attachmentIds.has(snapshotAttachmentId))
    )
      continue;
    if (layout !== undefined && layout !== "wide") continue;
    ids.add(id);
    visuals.push({
      id,
      kind,
      title,
      ...(toolCallId !== undefined ? { toolCallId } : {}),
      ...(fallbackText !== undefined ? { fallbackText } : {}),
      ...(snapshotAttachmentId !== undefined ? { snapshotAttachmentId } : {}),
      ...(layout !== undefined ? { layout } : {}),
    });
  }
  return visuals;
}

function parseChatMessageAttachments(
  value: unknown,
  label: string,
): NonNullable<AidenRemoteChatProjection["messages"][number]["attachments"]> {
  if (!Array.isArray(value) || value.length > 20) {
    throw new Error(`${label} attachments must contain at most 20 items.`);
  }
  return value.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`${label} attachment ${index} must be an object.`);
    const id = boundedText(entry.id, `${label} attachment ${index} id`, 256);
    if (!/^[A-Za-z0-9._:-]{1,256}$/u.test(id)) {
      throw new Error(`${label} attachment ${index} id is invalid.`);
    }
    const name = boundedText(entry.name, `${label} attachment ${index} name`, 255);
    const hasUnsafeNameCharacter =
      /[/\\]/u.test(name) ||
      Array.from(name).some((character) => {
        const codePoint = character.codePointAt(0);
        return codePoint !== undefined && (codePoint <= 0x1f || codePoint === 0x7f);
      });
    if (hasUnsafeNameCharacter) {
      throw new Error(`${label} attachment ${index} name is unsafe.`);
    }
    return {
      id,
      name,
      mimeType: boundedText(entry.mimeType, `${label} attachment ${index} mimeType`, 120),
      kind: enumMember(entry.kind, ["image", "text"] as const, `${label} attachment ${index} kind`),
      size: boundedIntegerValue(
        entry.size,
        `${label} attachment ${index} size`,
        0,
        Number.MAX_SAFE_INTEGER,
      ),
    };
  });
}

function parseChatMessageOutcome(
  value: unknown,
  label: string,
): NonNullable<AidenRemoteChatProjection["messages"][number]["outcome"]> {
  if (!isRecord(value)) throw new Error(`${label} outcome must be an object.`);
  return {
    status: enumMember(value.status, ["failed", "cancelled"] as const, `${label} outcome status`),
    ...(hasOwn(value, "category")
      ? {
          category: enumMember(
            value.category,
            [
              "network",
              "timeout",
              "service_unavailable",
              "rate_limit",
              "authentication",
              "quota",
              "invalid_request",
              "context_window",
              "output_limit",
              "interrupted",
              "context_management",
              "unknown",
            ] as const,
            `${label} outcome category`,
          ),
        }
      : {}),
    ...(hasOwn(value, "attempts")
      ? {
          attempts: boundedIntegerValue(value.attempts, `${label} outcome attempts`, 0, 16),
        }
      : {}),
    ...(hasOwn(value, "retryExhausted")
      ? {
          retryExhausted: requiredBooleanValue(
            value.retryExhausted,
            `${label} outcome retryExhausted`,
          ),
        }
      : {}),
  };
}

export const REMOTE_SAFE_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

function parseChatForkLineageProjection(
  value: unknown,
  label: string,
  allowSummary: boolean,
): AidenRemoteChatForkLineageProjection {
  if (!isRecord(value)) throw new Error(`${label} forkedFrom must be an object.`);
  assertExactKeys(
    value,
    allowSummary
      ? ["chatId", "messageId", "position", "at", "summary"]
      : ["chatId", "messageId", "position", "at"],
    `${label} forkedFrom`,
  );
  const chatId = boundedText(value.chatId, `${label} forkedFrom chatId`, 128);
  const messageId = boundedText(value.messageId, `${label} forkedFrom messageId`, 128);
  if (!REMOTE_SAFE_ID.test(chatId) || !REMOTE_SAFE_ID.test(messageId)) {
    throw new Error(`${label} forkedFrom identifiers are invalid.`);
  }
  const summary = hasOwn(value, "summary")
    ? parseChatForkSummaryProjection(value.summary, `${label} forkedFrom summary`)
    : undefined;
  return {
    chatId,
    messageId,
    position: enumMember(
      value.position,
      ["after", "before"] as const,
      `${label} forkedFrom position`,
    ),
    at: dateTimeValue(value.at, `${label} forkedFrom at`),
    ...(summary ? { summary } : {}),
  };
}

export function parseChatForkSummaryProjection(
  value: unknown,
  label: string,
): AidenRemoteChatForkSummaryProjection {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["state", "afterMessageId", "focus", "text", "error"], label);
  const afterMessageId = boundedText(value.afterMessageId, `${label} afterMessageId`, 160);
  if (!/^[A-Za-z0-9_-]+$/u.test(afterMessageId))
    throw new Error(`${label} afterMessageId is invalid.`);
  const state = enumMember(value.state, ["pending", "ready", "failed"] as const, `${label} state`);
  if (state === "ready" && !hasOwn(value, "text"))
    throw new Error(`${label} must carry text when ready.`);
  if (state !== "failed" && hasOwn(value, "error"))
    throw new Error(`${label} error belongs to a failed summary.`);
  return {
    state,
    afterMessageId,
    ...(hasOwn(value, "focus")
      ? { focus: boundedText(value.focus, `${label} focus`, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS) }
      : {}),
    ...(hasOwn(value, "text")
      ? { text: boundedText(value.text, `${label} text`, MAX_FORK_SUMMARY_TEXT_CHARS) }
      : {}),
    ...(hasOwn(value, "error")
      ? { error: boundedText(value.error, `${label} error`, MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS) }
      : {}),
  };
}

/** `POST /chats/{chatId}/fork` response (`chat-fork-v1`). */
export function parseAidenRemoteChatForkResult(
  value: unknown,
  label = "Chat fork response",
): AidenRemoteChatForkResult {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["chat", "prefill"], label);
  const chat = parseAidenRemoteChatProjection(value.chat, `${label} chat`);
  if (!chat.forkedFrom) throw new Error(`${label} chat must carry forkedFrom.`);
  if (!hasOwn(value, "prefill")) return { chat };
  if (chat.forkedFrom.position !== "before") {
    throw new Error(`${label} prefill belongs to a fork before a prompt.`);
  }
  const prefill = value.prefill;
  if (!isRecord(prefill)) throw new Error(`${label} prefill must be an object.`);
  assertExactKeys(prefill, ["text", "attachments"], `${label} prefill`);
  // A prefill is resent as one turn, which holds at most ten attachments.
  if (
    hasOwn(prefill, "attachments") &&
    (!Array.isArray(prefill.attachments) || prefill.attachments.length > 10)
  ) {
    throw new Error(`${label} prefill attachments must contain at most 10 items.`);
  }
  return {
    chat,
    prefill: {
      text: boundedText(prefill.text, `${label} prefill text`, 200_000, true),
      ...(hasOwn(prefill, "attachments")
        ? {
            attachments: parseChatMessageAttachments(prefill.attachments, `${label} prefill`).map(
              (attachment, index) => {
                const entry = (prefill.attachments as Record<string, unknown>[])[index]!;
                // A restaged attachment is sent back by ID with the fork's next turn.
                if (!/^att_[A-Za-z0-9_-]{43}$/u.test(attachment.id)) {
                  throw new Error(
                    `${label} prefill attachment ${index} id must be an uploaded attachment ID.`,
                  );
                }
                return {
                  ...attachment,
                  expiresAt: dateTimeValue(
                    entry.expiresAt,
                    `${label} prefill attachment ${index} expiresAt`,
                  ),
                };
              },
            ),
          }
        : {}),
    },
  };
}

export function parseAidenRemoteChatProjection(
  value: unknown,
  label = "Chat response",
): AidenRemoteChatProjection {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  let serialized: string | undefined;
  try {
    serialized = JSON.stringify(value);
  } catch {
    throw new Error(`${label} must be JSON serializable.`);
  }
  if (
    serialized === undefined ||
    Buffer.byteLength(serialized, "utf8") > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES
  ) {
    throw new Error(`${label} exceeds the 1 MiB JSON response ceiling.`);
  }
  assertNoPrivateChildProjectionFields(value, label);
  if (!Array.isArray(value.messages) || value.messages.length > AIDEN_REMOTE_MAX_CHAT_MESSAGES) {
    throw new Error(
      `${label} messages must contain at most ${AIDEN_REMOTE_MAX_CHAT_MESSAGES} items.`,
    );
  }
  const messages: AidenRemoteChatProjection["messages"] = value.messages.map((entry, index) => {
    if (!isRecord(entry)) throw new Error(`${label} message ${index} must be an object.`);
    const text = boundedText(entry.text, `${label} message ${index} text`, 200_000, true);
    if (hasOwn(entry, "reasoning") && (entry.role !== "assistant" || hasOwn(value, "botId"))) {
      throw new Error(`${label} message ${index} reasoning is regular-assistant-only.`);
    }
    const reasoning = hasOwn(entry, "reasoning")
      ? boundedText(entry.reasoning, `${label} message ${index} reasoning`, 100_000)
      : undefined;
    if (reasoning !== undefined && reasoning.length > 100_000) {
      throw new Error(`${label} message ${index} reasoning exceeds the UTF-16 limit.`);
    }
    const message: AidenRemoteChatProjection["messages"][number] = {
      id: boundedText(entry.id, `${label} message ${index} id`, 128),
      role: enumMember(
        entry.role,
        ["user", "assistant"] as const,
        `${label} message ${index} role`,
      ),
      text,
      ...(reasoning === undefined ? {} : { reasoning }),
      createdAt: dateTimeValue(entry.createdAt, `${label} message ${index} createdAt`),
      ...(hasOwn(entry, "attachments")
        ? {
            attachments: parseChatMessageAttachments(
              entry.attachments,
              `${label} message ${index}`,
            ),
          }
        : {}),
      ...(hasOwn(entry, "appPanels") ? { appPanels: parseAppControlPanels(entry.appPanels) } : {}),
      ...(hasOwn(entry, "appProposals")
        ? {
            appProposals: parseAppProposalRefs(entry.appProposals, {
              allowedKinds: REMOTE_APP_PROPOSAL_KINDS,
            }),
          }
        : {}),
      ...(hasOwn(entry, "htmlArtifacts")
        ? {
            htmlArtifacts: parseChatHtmlArtifactsProjection(
              entry.htmlArtifacts,
              `${label} message ${index}`,
            ),
          }
        : {}),
      ...(hasOwn(entry, "visuals")
        ? {
            visuals: parseChatVisualsProjection(
              entry.visuals,
              `${label} message ${index}`,
              Array.isArray(entry.attachments)
                ? (entry.attachments.filter(isRecord) as { id: string }[])
                : undefined,
            ),
          }
        : {}),
      ...(hasOwn(entry, "outcome")
        ? {
            outcome: parseChatMessageOutcome(entry.outcome, `${label} message ${index}`),
          }
        : {}),
      // Revision 60: display-only, user messages only; an unknown value is ignored.
      ...(entry.role === "user" && parseChatInputSource(entry.inputSource)
        ? { inputSource: "voice" as const }
        : {}),
    };
    if (hasOwn(entry, "timeline")) {
      // Generation timeline offsets are persisted as JavaScript UTF-16 code
      // units, while the public text ceiling remains Unicode-scalar based.
      const timeline = parseGenerationTimeline(
        entry.timeline,
        text.length,
        message.reasoning?.length,
      );
      if (!timeline) throw new Error(`${label} message ${index} timeline is invalid.`);
      message.timeline = timeline;
    }
    return message;
  });
  const createdAt = dateTimeValue(value.createdAt, `${label} createdAt`);
  const updatedAt = dateTimeValue(value.updatedAt, `${label} updatedAt`);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, createdAt, `${label} createdAt`) < 0) {
    throw new Error(`${label} updatedAt must not precede createdAt.`);
  }
  const hasProviderId = hasOwn(value, "providerId");
  const hasModelId = hasOwn(value, "modelId");
  if (hasProviderId !== hasModelId) {
    throw new Error(`${label} providerId and modelId must be supplied together.`);
  }
  // Revision 70: the chat's own level rides only with its model, and never on a Bot chat.
  const hasThinkingLevel = hasOwn(value, "thinkingLevel");
  if (hasThinkingLevel && (!hasModelId || hasOwn(value, "botId"))) {
    throw new Error(`${label} thinkingLevel needs a model and is regular-chat-only.`);
  }
  return {
    id: boundedText(value.id, `${label} id`, 128),
    workspaceId: boundedText(value.workspaceId, `${label} workspaceId`, 128),
    ...(hasOwn(value, "botId") ? { botId: boundedBotId(value.botId, `${label} botId`) } : {}),
    title: boundedText(value.title, `${label} title`, 1_024, true),
    messages,
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, `${label} revision`),
    ...(hasProviderId
      ? { providerId: boundedText(value.providerId, `${label} providerId`, 256) }
      : {}),
    ...(hasModelId ? { modelId: boundedText(value.modelId, `${label} modelId`, 512) } : {}),
    ...(hasThinkingLevel
      ? {
          thinkingLevel: enumMember(
            value.thinkingLevel,
            GENERATION_THINKING_LEVELS,
            `${label} thinkingLevel`,
          ),
        }
      : {}),
    ...(hasOwn(value, "titlePending")
      ? value.titlePending === true
        ? { titlePending: true as const }
        : (() => {
            throw new Error(`${label} titlePending may only be true.`);
          })()
      : {}),
    // Additive in contract revision 21.
    ...(hasOwn(value, "forkedFrom")
      ? { forkedFrom: parseChatForkLineageProjection(value.forkedFrom, label, true) }
      : {}),
  };
}

export function parseAidenRemoteChatSummaryProjection(
  value: unknown,
  label = "Aiden Remote Chat summary",
): AidenRemoteChatSummaryProjection {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoForbiddenWireKeys(value, label);
  assertNoPrivateSummaryProjectionFields(value, label);
  const id = boundedText(value.id, `${label} id`, 128);
  const workspaceId = boundedText(value.workspaceId, `${label} workspaceId`, 128);
  if (!/^[A-Za-z0-9._:-]{1,128}$/u.test(id) || !/^[A-Za-z0-9._:-]{1,128}$/u.test(workspaceId)) {
    throw new Error(`${label} identifiers are invalid.`);
  }
  if (typeof value.titlePending !== "boolean") {
    throw new Error(`${label} titlePending must be a boolean.`);
  }
  const createdAt = dateTimeValue(value.createdAt, `${label} createdAt`);
  const updatedAt = dateTimeValue(value.updatedAt, `${label} updatedAt`);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, createdAt, `${label} createdAt`) < 0) {
    throw new Error(`${label} updatedAt must not precede createdAt.`);
  }
  const revision = boundedRevision(value.revision, `${label} revision`);
  if (!/^rev_[A-Za-z0-9_-]{43}$/u.test(revision)) {
    throw new Error(`${label} revision is invalid.`);
  }
  return {
    id,
    workspaceId,
    title: boundedText(value.title, `${label} title`, 1_024, true),
    titlePending: value.titlePending,
    createdAt,
    updatedAt,
    revision,
    activity: enumMember(value.activity, ["idle", "active"] as const, `${label} activity`),
    // Additive in contract revision 18; absent from older servers.
    ...(hasOwn(value, "rowState")
      ? {
          rowState: enumMember(value.rowState, CHAT_ROW_STATES, `${label} rowState`),
        }
      : {}),
    ...(hasOwn(value, "unread")
      ? typeof value.unread === "boolean"
        ? { unread: value.unread }
        : (() => {
            throw new Error(`${label} unread must be a boolean.`);
          })()
      : {}),
    // Additive in contract revision 36; present only when true.
    ...(hasOwn(value, "lastRunFailed")
      ? value.lastRunFailed === true
        ? { lastRunFailed: true as const }
        : (() => {
            throw new Error(`${label} lastRunFailed must be true when present.`);
          })()
      : {}),
    // Additive in contract revision 21; rows never carry the summary.
    ...(hasOwn(value, "forkedFrom")
      ? { forkedFrom: parseChatForkLineageProjection(value.forkedFrom, label, false) }
      : {}),
    ...(typeof value.lastAssistantMessageId === "string" &&
    REMOTE_SAFE_ID.test(value.lastAssistantMessageId)
      ? { lastAssistantMessageId: value.lastAssistantMessageId }
      : {}),
    ...parseInboxSignalFields(value, label),
  };
}

const INBOX_SIGNAL_TIME_FIELDS = [
  "attentionSince",
  "runStartedAt",
  "lastAssistantAt",
  "pinnedAt",
  "doneAt",
  "snoozedUntil",
] as const;

/**
 * Contract revision 52 (`inbox-signals-v1`): each RFC 3339 time a summary
 * row carries for the Inbox, the triage revision those triage times belong
 * to, and the host's `inboxBucket` with its `inboxSortAt`. Every field is
 * additive; the triage times need the revision. The desktop places peer rows
 * itself, so a bucket it can't use (one it doesn't know, one without a sort
 * time, or a sort time without a bucket) is dropped with its pair instead of
 * failing the page.
 */
function parseInboxSignalFields(
  value: Record<string, unknown>,
  label: string,
): Partial<
  Pick<
    AidenRemoteChatSummaryProjection,
    (typeof INBOX_SIGNAL_TIME_FIELDS)[number] | "triageRevision" | "inboxBucket" | "inboxSortAt"
  >
> {
  const fields: Partial<Record<(typeof INBOX_SIGNAL_TIME_FIELDS)[number], string>> &
    Pick<AidenRemoteChatSummaryProjection, "triageRevision" | "inboxBucket" | "inboxSortAt"> = {};
  const placement = inboxPlacementFields(value, label);
  if (placement) {
    fields.inboxBucket = placement.inboxBucket;
    fields.inboxSortAt = placement.inboxSortAt;
  }
  for (const field of INBOX_SIGNAL_TIME_FIELDS) {
    if (hasOwn(value, field)) fields[field] = dateTimeValue(value[field], `${label} ${field}`);
  }
  if (hasOwn(value, "triageRevision")) {
    fields.triageRevision = boundedIntegerValue(
      value.triageRevision,
      `${label} triageRevision`,
      1,
      Number.MAX_SAFE_INTEGER,
    );
  } else if (
    fields.pinnedAt !== undefined ||
    fields.doneAt !== undefined ||
    fields.snoozedUntil !== undefined
  ) {
    throw new Error(`${label} triage times need a triageRevision.`);
  }
  return fields;
}

/** The host's bucket and sort time, or nothing when either is missing or unusable. */
function inboxPlacementFields(
  value: Record<string, unknown>,
  label: string,
): Required<Pick<AidenRemoteChatSummaryProjection, "inboxBucket" | "inboxSortAt">> | undefined {
  if (!isInboxBucket(value.inboxBucket) || !hasOwn(value, "inboxSortAt")) return undefined;
  try {
    return {
      inboxBucket: value.inboxBucket,
      inboxSortAt: dateTimeValue(value.inboxSortAt, `${label} inboxSortAt`),
    };
  } catch {
    return undefined;
  }
}

export function parseAidenRemoteChatSummaryPage(
  value: unknown,
  label = "Aiden Remote Chat summary page",
): AidenRemoteChatSummaryPage {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoForbiddenWireKeys(value, label);
  assertNoPrivateSummaryProjectionFields(value, label);
  if (
    !Array.isArray(value.summaries) ||
    value.summaries.length > AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT
  ) {
    throw new Error(`${label} summaries are invalid.`);
  }
  const summaries = value.summaries.map((entry, index) =>
    parseAidenRemoteChatSummaryProjection(entry, `${label} summary ${index}`),
  );
  const ids = new Set(summaries.map((summary) => summary.id));
  if (ids.size !== summaries.length) throw new Error(`${label} contains duplicate chat ids.`);
  const nextCursor = hasOwn(value, "nextCursor")
    ? boundedText(
        value.nextCursor,
        `${label} nextCursor`,
        AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH,
      )
    : undefined;
  if (
    nextCursor !== undefined &&
    !/^cur_[A-Za-z0-9_-]{1,384}\.[A-Za-z0-9_-]{43}$/u.test(nextCursor)
  ) {
    throw new Error(`${label} nextCursor is invalid.`);
  }
  return { summaries, ...(nextCursor ? { nextCursor } : {}) };
}

export function parseAidenRemoteSkillCatalogEntry(
  value: unknown,
  label = "Skill catalog entry",
): AidenRemoteSkillCatalogEntry {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    ["invocationId", "name", "description", "source", "available", "unavailableReason"],
    label,
  );
  const invocationId = assertBoundedString(
    value,
    "invocationId",
    AIDEN_REMOTE_SKILL_INVOCATION_ID_MAX_LENGTH,
  );
  const name = assertBoundedString(value, "name", AIDEN_REMOTE_SKILL_NAME_MAX_LENGTH);
  // A skill with no description frontmatter legitimately projects "".
  const description = assertBoundedString(
    value,
    "description",
    AIDEN_REMOTE_SKILL_DESCRIPTION_MAX_LENGTH,
    true,
  );
  const source = enumMember(value.source, AIDEN_REMOTE_SKILL_SOURCES, `${label} source`);
  if (typeof value.available !== "boolean") {
    throw new Error(`${label} available must be a boolean.`);
  }
  const unavailableReason = hasOwn(value, "unavailableReason")
    ? assertBoundedString(
        value,
        "unavailableReason",
        AIDEN_REMOTE_SKILL_UNAVAILABLE_REASON_MAX_LENGTH,
      )
    : undefined;
  if (value.available && unavailableReason !== undefined) {
    throw new Error(`${label} unavailableReason is only valid when unavailable.`);
  }
  if (!value.available && unavailableReason === undefined) {
    throw new Error(`${label} unavailableReason is required when unavailable.`);
  }
  return {
    invocationId,
    name,
    description,
    source,
    available: value.available,
    ...(unavailableReason !== undefined ? { unavailableReason } : {}),
  };
}

export function parseAidenRemoteSkillCatalog(
  value: unknown,
  label = "Skill catalog",
): AidenRemoteSkillCatalog {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["skills"], label);
  if (!Array.isArray(value.skills) || value.skills.length > AIDEN_REMOTE_SKILL_MAX_ENTRIES) {
    throw new Error(`${label} skills must be a bounded array.`);
  }
  const skills = value.skills.map((entry) => parseAidenRemoteSkillCatalogEntry(entry, label));
  const invocationIds = new Set(skills.map((entry) => entry.invocationId));
  if (invocationIds.size !== skills.length) {
    throw new Error(`${label} invocationIds must be unique.`);
  }
  return { skills };
}

/** The JSON safe-integer bound: an epoch-ms `computedAt` and every count fit, an overflowed figure does not. */
const AIDEN_REMOTE_CONTEXT_PRESSURE_MAX_VALUE = Number.MAX_SAFE_INTEGER;

function contextPressureNumber(value: unknown, label: string): number {
  if (
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    value < 0 ||
    value > AIDEN_REMOTE_CONTEXT_PRESSURE_MAX_VALUE
  ) {
    throw new Error(`${label} must be a bounded non-negative number.`);
  }
  return value;
}

export function parseAidenRemoteContextPressure(
  value: unknown,
  label = "Context pressure",
): AidenRemoteContextPressure {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS, label);
  if (typeof value.shouldCompact !== "boolean")
    throw new Error(`${label} shouldCompact must be a boolean.`);
  if (value.source !== "provider-anchored" && value.source !== "estimated") {
    throw new Error(`${label} source is not supported.`);
  }
  const contextWindow = contextPressureNumber(value.contextWindow, `${label} contextWindow`);
  if (contextWindow < 1) throw new Error(`${label} contextWindow must be positive.`);
  return {
    contextTokens: contextPressureNumber(value.contextTokens, `${label} contextTokens`),
    contextWindow,
    inputBudgetTokens: contextPressureNumber(value.inputBudgetTokens, `${label} inputBudgetTokens`),
    reservedTokens: contextPressureNumber(value.reservedTokens, `${label} reservedTokens`),
    percentOfWindow: contextPressureNumber(value.percentOfWindow, `${label} percentOfWindow`),
    percentOfUsableInput: contextPressureNumber(
      value.percentOfUsableInput,
      `${label} percentOfUsableInput`,
    ),
    shouldCompact: value.shouldCompact,
    messageTokens: contextPressureNumber(value.messageTokens, `${label} messageTokens`),
    staticTokens: contextPressureNumber(value.staticTokens, `${label} staticTokens`),
    source: value.source,
    computedAt: contextPressureNumber(value.computedAt, `${label} computedAt`),
  };
}

/**
 * Reduce the host's own projection to the wire allowlist. Anything else the
 * projection carries (`breakdown`, `promptCache`, anchor detail) is dropped,
 * and a projection the allowlist cannot describe is refused.
 */
export function projectAidenRemoteContextPressure(pressure: object): AidenRemoteContextPressure {
  const source = pressure as Readonly<Record<string, unknown>>;
  const picked: Record<string, unknown> = {};
  for (const field of AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS) picked[field] = source[field];
  return parseAidenRemoteContextPressure(picked);
}

export function parseAidenRemoteChatContextPressure(
  value: unknown,
  label = "Chat context pressure",
): AidenRemoteChatContextPressure {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["chatId", "pressure"], label);
  if (typeof value.chatId !== "string" || !/^[A-Za-z0-9._:-]{1,128}$/u.test(value.chatId)) {
    throw new Error(`${label} chatId must be a public identifier.`);
  }
  if (!hasOwn(value, "pressure")) throw new Error(`${label} must carry pressure.`);
  return {
    chatId: value.chatId,
    pressure:
      value.pressure === null
        ? null
        : parseAidenRemoteContextPressure(value.pressure, `${label} pressure`),
  };
}

const AIDEN_REMOTE_BACKGROUND_JOB_ID = /^job_[0-9a-f]{8}$/u;

function backgroundJobTime(record: Record<string, unknown>, key: string): string {
  const text = requiredString(record, key);
  if (!Number.isFinite(Date.parse(text))) throw new Error(`Background job ${key} must be a time.`);
  return text;
}

/** Revision 49: `GET /chats/{chatId}/jobs` and the stop response. */
export function parseAidenRemoteBackgroundJobs(value: unknown): AidenRemoteBackgroundJobs {
  if (!isRecord(value)) throw new Error("Background jobs must be an object.");
  assertExactKeys(value, ["jobs"], "Background jobs");
  if (!Array.isArray(value.jobs) || value.jobs.length > AIDEN_REMOTE_MAX_BACKGROUND_JOBS) {
    throw new Error("Background jobs must be a short list.");
  }
  const ids = new Set<string>();
  const jobs = value.jobs.map((item): AidenRemoteBackgroundJob => {
    if (!isRecord(item)) throw new Error("A background job must be an object.");
    assertExactKeys(
      item,
      [
        "id",
        "label",
        "state",
        "startedAt",
        "endedAt",
        "exitCode",
        "endReason",
        "fromCommand",
        "ports",
      ],
      "Background job",
    );
    const id = requiredString(item, "id");
    if (!AIDEN_REMOTE_BACKGROUND_JOB_ID.test(id) || ids.has(id))
      throw new Error("A background job id is invalid or repeated.");
    ids.add(id);
    const label = requiredString(item, "label");
    if (characterLength(label) > AIDEN_REMOTE_MAX_BACKGROUND_JOB_LABEL)
      throw new Error("A background job label is too long.");
    const state = enumMember(
      item.state,
      AIDEN_REMOTE_BACKGROUND_JOB_STATES,
      "Background job state",
    );
    const running = state === "running";
    if (running !== (item.endedAt === undefined))
      throw new Error("Only an ended background job has endedAt.");
    if (
      item.exitCode !== undefined &&
      (state === "running" || state === "stopped" || !Number.isSafeInteger(item.exitCode))
    ) {
      throw new Error("Only a job that exited by itself carries its exit code.");
    }
    if ((item.endReason !== undefined) !== (state === "stopped"))
      throw new Error("Only a stopped background job has an end reason.");
    if (item.fromCommand !== undefined && item.fromCommand !== true)
      throw new Error("fromCommand is true when present.");
    if (item.fromCommand === true && state === "failed")
      throw new Error("A job a command left running has no exit code to fail on.");
    if (
      !Array.isArray(item.ports) ||
      item.ports.length > AIDEN_REMOTE_MAX_BACKGROUND_JOB_PORTS ||
      item.ports.some(
        (port) => !Number.isSafeInteger(port) || (port as number) < 1 || (port as number) > 65_535,
      ) ||
      (!running && item.ports.length > 0)
    ) {
      throw new Error("Background job ports must be a few TCP ports, only while it runs.");
    }
    return {
      id,
      label,
      state,
      startedAt: backgroundJobTime(item, "startedAt"),
      ...(item.endedAt !== undefined ? { endedAt: backgroundJobTime(item, "endedAt") } : {}),
      ...(item.exitCode !== undefined ? { exitCode: item.exitCode as number } : {}),
      ...(item.endReason !== undefined
        ? {
            endReason: enumMember(
              item.endReason,
              AIDEN_REMOTE_BACKGROUND_JOB_END_REASONS,
              "Background job end reason",
            ),
          }
        : {}),
      ...(item.fromCommand === true ? { fromCommand: true as const } : {}),
      ports: [...(item.ports as number[])],
    };
  });
  return { jobs };
}

export function parseAidenRemoteChatNewWorktreeRequest(
  value: unknown,
): AidenRemoteChatNewWorktreeRequest {
  if (!isRecord(value)) throw new Error("A new worktree request must be an object.");
  assertExactKeys(value, ["text"], "New worktree request");
  const text = requiredString(value, "text");
  if (!text.trim() || characterLength(text) > AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT) {
    throw new Error("A new worktree request needs the message text.");
  }
  return { text };
}

export function parseAidenRemoteChatNewWorktreeResponse(
  value: unknown,
): AidenRemoteChatNewWorktreeResponse {
  if (!isRecord(value)) throw new Error("A new worktree response must be an object.");
  assertExactKeys(value, ["chat", "branch"], "New worktree response");
  const chat = parseAidenRemoteChatProjection(value.chat, "New worktree chat");
  if (chat.messages.length > 0)
    throw new Error("A chat moved into a new worktree has no messages yet.");
  const branch = requiredString(value, "branch");
  if (characterLength(branch) > 200) throw new Error("A worktree branch name is too long.");
  return { chat, branch };
}
