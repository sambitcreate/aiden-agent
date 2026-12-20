import type {
  AidenRemoteChatProjection,
  AidenRemoteChatForkLineageProjection,
  AidenRemoteChatForkSummaryProjection,
} from "../aiden-remote-chats.js";
import { isRecord } from "../../shared/guards.js";
import {
  MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
  MAX_FORK_SUMMARY_TEXT_CHARS,
} from "../../../renderer/shared/chat-copy-contract.js";
import { parseAppControlPanels } from "../../../renderer/shared/app-controls.js";
import { parseAppProposalRefs } from "../../../renderer/shared/app-proposals.js";
import { parseChatInputSource } from "../../../renderer/shared/chat-input-source.js";
import { parseGenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import { GENERATION_THINKING_LEVELS } from "../../../renderer/shared/generation-thinking.js";
import { DEVICE_ID_PATTERN } from "../../../renderer/shared/devices.js";
import {
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  boundedText,
  AIDEN_REMOTE_BOT_ID,
  characterLength,
  enumMember,
  boundedIntegerValue,
  hasOwn,
  requiredBooleanValue,
  assertExactKeys,
  REMOTE_SAFE_ID,
  dateTimeValue,
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  assertNoPrivateChildProjectionFields,
  compareStrictRfc3339,
  boundedRevision,
  boundedOpaqueSelectionId,
  nonNegativeIntegerField,
  optionalBoundedText,
  AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS,
  requiredString,
  assertBoundedString,
} from "./core.js";

export const AIDEN_REMOTE_MAX_CHAT_MESSAGES = 10_000;

export type AidenRemoteMobileSimulatorCapability =
  (typeof AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS = 160;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS = 120;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES = 50;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS = 240;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS = 160;

export const AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS = [
  "active",
  "cleaned",
  "retained_dirty",
  "retained_commits",
  "discarded",
] as const;

export type AidenRemoteChatAgentWorktreeDisposition =
  (typeof AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS)[number];

/**
 * Contract revision 71 (`agents:worktrees`): sanitized, host-path-free summary
 * of a delegated agent's isolated Git worktree.
 */
export interface AidenRemoteChatAgentWorktree {
  branch: string;
  disposition: AidenRemoteChatAgentWorktreeDisposition;
  changedFileCount: number;
  aheadCommitCount: number;
  changedFiles: string[];
  truncated: boolean;
  statLine?: string;
}

/** One shared input vector: a viewer command, the last screen config, and the packet it sends. */
export interface AidenRemoteMobileSimulatorInputVector {
  command: Record<string, unknown>;
  screen?: { width: number; height: number; orientation: string };
  tag: number;
  payload: Record<string, unknown>;
}

export function boundedBotId(value: unknown, label: string): string {
  const id = boundedText(value, label, 160);
  if (!AIDEN_REMOTE_BOT_ID.test(id)) {
    throw new Error(`${label} must use the canonical Bot identifier grammar.`);
  }
  return id;
}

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

export function parseChatMessageAttachments(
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

export function parseChatForkLineageProjection(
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
        ? { appProposals: parseAppProposalRefs(entry.appProposals) }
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

export function parseRemoteNullableModelSelection(
  value: unknown,
): { providerId: string; modelId: string } | null {
  if (value === null) return null;
  if (!isRecord(value)) throw new Error("Bot companion vision model must be an object or null.");
  assertExactKeys(value, ["providerId", "modelId"], "Bot companion vision model");
  return {
    providerId: boundedOpaqueSelectionId(value.providerId, "Bot companion providerId"),
    modelId: boundedText(value.modelId, "Bot companion modelId", 512),
  };
}

function parseAidenRemoteChatAgentWorktreePath(value: unknown, label: string): string {
  const path = boundedText(
    value,
    `${label} changedFile`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS,
  );
  if (
    path.startsWith("/") ||
    path.startsWith("~") ||
    path.includes("\\") ||
    /^[A-Za-z]:/u.test(path) ||
    path.split("/").some((segment) => segment === "" || segment === "." || segment === "..")
  ) {
    throw new Error(`${label} changedFiles entries must be safe relative paths.`);
  }
  return path;
}

export function parseAidenRemoteChatAgentWorktree(
  value: unknown,
  label = "Chat agent worktree",
): AidenRemoteChatAgentWorktree {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    [
      "branch",
      "disposition",
      "changedFileCount",
      "aheadCommitCount",
      "changedFiles",
      "truncated",
      "statLine",
    ],
    label,
  );
  const branch = boundedText(
    value.branch,
    `${label} branch`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS,
  );
  if (
    branch.startsWith("-") ||
    branch.includes("..") ||
    branch.includes("@{") ||
    /\s/u.test(branch)
  ) {
    throw new Error(`${label} branch is invalid.`);
  }
  const disposition = enumMember(
    value.disposition,
    AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS,
    `${label} disposition`,
  );
  const changedFileCount = nonNegativeIntegerField(value, "changedFileCount", label);
  const aheadCommitCount = nonNegativeIntegerField(value, "aheadCommitCount", label);
  if (
    !Array.isArray(value.changedFiles) ||
    value.changedFiles.length > AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES
  ) {
    throw new Error(`${label} changedFiles must be a bounded array.`);
  }
  const changedFiles = value.changedFiles.map((entry) =>
    parseAidenRemoteChatAgentWorktreePath(entry, label),
  );
  if (new Set(changedFiles).size !== changedFiles.length) {
    throw new Error(`${label} changedFiles entries must be unique.`);
  }
  if (typeof value.truncated !== "boolean") {
    throw new Error(`${label} truncated must be a boolean.`);
  }
  const truncated = value.truncated;
  if (changedFiles.length > changedFileCount) {
    throw new Error(`${label} changedFiles must not exceed changedFileCount.`);
  }
  if (changedFileCount > changedFiles.length && !truncated) {
    throw new Error(`${label} truncated must be true when changedFileCount exceeds changedFiles.`);
  }
  const statLine = optionalBoundedText(
    value,
    "statLine",
    `${label} statLine`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS,
  );
  return {
    branch,
    disposition,
    changedFileCount,
    aheadCommitCount,
    changedFiles,
    truncated,
    ...(statLine === undefined ? {} : { statLine }),
  };
}

/**
 * A provider or model id `GET /chats/{chatId}/context` can name. Request URLs
 * carry no percent-encoding, so only characters a query takes literally are
 * allowed (and no `'`, which the WHATWG URL parser escapes in an https
 * query): ids such as `custom:local`, `org/model:free` and `model@2024` fit.
 */
export const AIDEN_REMOTE_CONTEXT_MODEL_ID = /^[A-Za-z0-9._~:@/!$()*,;-]{1,256}$/u;

export interface AidenRemoteAgentDiscardWorktreeRequest {
  confirmed: true;
}

export function parseAidenRemoteAgentDiscardWorktreeRequest(
  value: unknown,
  label = "Agent discard worktree request",
): AidenRemoteAgentDiscardWorktreeRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["confirmed"], label);
  if (value.confirmed !== true) {
    throw new Error(`${label} requires confirmed: true.`);
  }
  return { confirmed: true };
}

export interface AidenRemoteSpending {
  period: "chat" | "month";
  state: "under" | "nearing" | "reached";
  limitUsd: number;
  allowedUsd: number;
  spentUsd: number;
  allowMoreUsd: number;
  periodStart?: string;
  periodEnd?: string;
  revision: string;
}

export interface AidenRemoteSpendingStatus {
  /** Null: no limit applies. */
  spending: AidenRemoteSpending | null;
}

const AIDEN_REMOTE_SPENDING_PERIODS = ["chat", "month"] as const;

const AIDEN_REMOTE_SPENDING_STATES = ["under", "nearing", "reached"] as const;

function spendingAmount(record: Record<string, unknown>, key: string, positive: boolean): number {
  const value = record[key];
  if (
    typeof value !== "number" ||
    !Number.isFinite(value) ||
    value < 0 ||
    (positive && value === 0) ||
    value > 1e9
  ) {
    throw new Error(
      `Spending ${key} must be a ${positive ? "positive" : "non-negative"} dollar amount.`,
    );
  }
  return value;
}

/** Revision 47: `GET`/`POST …/spending` bodies. */
export function parseAidenRemoteSpendingStatus(value: unknown): AidenRemoteSpendingStatus {
  if (!isRecord(value)) throw new Error("Spending status must be an object.");
  assertExactKeys(value, ["spending"], "Spending status");
  if (value.spending === null) return { spending: null };
  if (!isRecord(value.spending)) throw new Error("Spending must be an object or null.");
  const spending = value.spending;
  assertExactKeys(
    spending,
    [
      "period",
      "state",
      "limitUsd",
      "allowedUsd",
      "spentUsd",
      "allowMoreUsd",
      "periodStart",
      "periodEnd",
      "revision",
    ],
    "Spending",
  );
  const period = enumMember(spending.period, AIDEN_REMOTE_SPENDING_PERIODS, "Spending period");
  const limitUsd = spendingAmount(spending, "limitUsd", true);
  const allowedUsd = spendingAmount(spending, "allowedUsd", true);
  if (allowedUsd < limitUsd) throw new Error("Spending allowedUsd cannot be below the limit.");
  const times: { periodStart?: string; periodEnd?: string } = {};
  for (const key of ["periodStart", "periodEnd"] as const) {
    if (spending[key] === undefined) continue;
    const text = requiredString(spending, key);
    if (!Number.isFinite(Date.parse(text))) throw new Error(`Spending ${key} must be a time.`);
    times[key] = text;
  }
  if ((period === "month") !== (times.periodStart !== undefined && times.periodEnd !== undefined)) {
    throw new Error("Only a month carries its start and end.");
  }
  const revision = requiredString(spending, "revision");
  if (characterLength(revision) > 128) throw new Error("Spending revision is too long.");
  return {
    spending: {
      period,
      state: enumMember(spending.state, AIDEN_REMOTE_SPENDING_STATES, "Spending state"),
      limitUsd,
      allowedUsd,
      spentUsd: spendingAmount(spending, "spentUsd", false),
      allowMoreUsd: spendingAmount(spending, "allowMoreUsd", true),
      ...times,
      revision,
    },
  };
}

/** Revision 49: one of a chat's background jobs as a phone sees it. */
export interface AidenRemoteBackgroundJob {
  /** `job_` and 8 hex digits. */
  id: string;
  /** The agent's short label, else the command. */
  label: string;
  state: "running" | "exited" | "failed" | "stopped";
  startedAt: string;
  endedAt?: string;
  /** How a job that ended by itself exited; absent when it is unknown. */
  exitCode?: number;
  /** Why a stopped job was stopped; `chat-settled` from revision 62. */
  endReason?:
    | "agent"
    | "person"
    | "output-limit"
    | "chat-deleted"
    | "access-changed"
    | "app-quit"
    | "chat-settled";
  /** A `run_command` call left it running; it has no exit code. */
  fromCommand?: true;
  /** TCP ports it listens on, on the Mac, while it runs. */
  ports: number[];
}

export interface AidenRemoteBackgroundJobs {
  /** Newest first: what runs, then what ended recently. */
  jobs: AidenRemoteBackgroundJob[];
}

export const AIDEN_REMOTE_BACKGROUND_JOB_STATES = [
  "running",
  "exited",
  "failed",
  "stopped",
] as const;

export const AIDEN_REMOTE_BACKGROUND_JOB_END_REASONS = [
  "agent",
  "person",
  "output-limit",
  "chat-deleted",
  "access-changed",
  "app-quit",
  "chat-settled",
] as const;

export const AIDEN_REMOTE_MAX_BACKGROUND_JOBS = 40;

export const AIDEN_REMOTE_MAX_BACKGROUND_JOB_LABEL = 200;

export const AIDEN_REMOTE_MAX_BACKGROUND_JOB_PORTS = 5;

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

/** Longest message text `POST /chats/{chatId}/worktree` takes; only its first words name the branch. */
export const AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT = 4_000;

/** Revision 53: the body of `POST /chats/{chatId}/worktree`. */
export interface AidenRemoteChatNewWorktreeRequest {
  /** The first message, about to be sent; the branch is named from it (`aiden/<words>`). */
  text: string;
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

/** Revision 53: the response of `POST /chats/{chatId}/worktree`. */
export interface AidenRemoteChatNewWorktreeResponse {
  /** The chat, now in the worktree's workspace and still without messages. */
  chat: AidenRemoteChatProjection;
  /** The worktree's branch, for example `aiden/fix-the-login-bug`. */
  branch: string;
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

export function requiredFixtureRecord(
  value: unknown,
  label: string,
  required: readonly string[],
  optional: readonly string[] = [],
): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} is invalid.`);
  assertExactKeys(value, [...required, ...optional], label);
  for (const key of required) {
    if (!(key in value)) throw new Error(`${label} is missing ${key}.`);
  }
  return value;
}

export const MOBILE_SIMULATOR_HUB_ROUTE_PREFIX = "/simulators/hub/vendor/serve-sim/helper/";

/**
 * Tags a phone may send through the input socket: touch, button, orientation,
 * hardware keyboard. The simulator relay enforces this on every phone frame.
 */
export const MOBILE_SIMULATOR_INPUT_TAGS: ReadonlySet<number> = new Set([0x03, 0x04, 0x07, 0x0d]);

export function parseMobileSimulatorListing(
  value: unknown,
  label: string,
): Record<string, unknown> {
  const listing = requiredFixtureRecord(
    value,
    label,
    ["sharing", "status", "devices"],
    ["detail", "chatDeviceIds", "toolVersions"],
  );
  if (typeof listing.sharing !== "boolean") throw new Error(`${label} sharing must be boolean.`);
  assertBoundedString(listing, "status", 32);
  if (listing.detail !== undefined) assertBoundedString(listing, "detail", 2_000);
  if (!Array.isArray(listing.devices)) throw new Error(`${label} devices must be an array.`);
  const ids = listing.devices.map((entry, index) => {
    const device = requiredFixtureRecord(entry, `${label} device ${index}`, [
      "id",
      "name",
      "platform",
      "version",
      "booted",
      "kind",
    ]);
    const id = requiredString(device, "id");
    if (!DEVICE_ID_PATTERN.test(id)) throw new Error(`${label} device ${index} id is invalid.`);
    assertBoundedString(device, "name", 256);
    if (device.platform !== "ios" && device.platform !== "android") {
      throw new Error(`${label} device ${index} platform must be ios or android.`);
    }
    assertBoundedString(device, "version", 64);
    assertBoundedString(device, "kind", 32);
    if (typeof device.booted !== "boolean")
      throw new Error(`${label} device ${index} booted must be boolean.`);
    return id;
  });
  if (!listing.sharing && ids.length > 0)
    throw new Error(`${label} lists no devices while sharing is off.`);
  if (listing.chatDeviceIds !== undefined) {
    if (
      !Array.isArray(listing.chatDeviceIds) ||
      listing.chatDeviceIds.some((id) => typeof id !== "string" || !ids.includes(id))
    ) {
      throw new Error(`${label} chatDeviceIds must name listed devices.`);
    }
  }
  if (listing.toolVersions !== undefined) {
    const versions = requiredFixtureRecord(listing.toolVersions, `${label} toolVersions`, [
      "hub",
      "agent",
    ]);
    assertBoundedString(versions, "hub", 64);
    assertBoundedString(versions, "agent", 64);
  }
  return listing;
}

/** Revision 71: the kinds of saved workspace artifact a phone can list. Clients tolerate new kinds. */
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS = ["page"] as const;

export type AidenRemoteWorkspaceArtifactKind =
  (typeof AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS)[number];

/** Revision 71: the most artifacts one list carries; a workspace holds far fewer. */
export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX = 100;

export const AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS = 120;

const AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID = /^[A-Za-z0-9_-]{1,64}$/u;

/** Revision 71: one saved page in a workspace. Never a path. */
export interface AidenRemoteWorkspaceArtifactSummary {
  id: string;
  title: string;
  kind: AidenRemoteWorkspaceArtifactKind;
  updatedAt: string;
}

/** Revision 71: `GET /workspaces/{id}/artifacts`, newest first. */
export interface AidenRemoteWorkspaceArtifactList {
  artifacts: AidenRemoteWorkspaceArtifactSummary[];
  /** Present when the workspace holds more than the list carries. */
  truncated?: true;
}

export function parseAidenRemoteWorkspaceArtifactList(
  value: unknown,
): AidenRemoteWorkspaceArtifactList {
  if (!isRecord(value)) throw new Error("Workspace artifact list must be an object.");
  assertExactKeys(value, ["artifacts", "truncated"], "Workspace artifact list");
  if (
    !Array.isArray(value.artifacts) ||
    value.artifacts.length > AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX
  ) {
    throw new Error(
      `Workspace artifact list holds at most ${AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX} artifacts.`,
    );
  }
  if (hasOwn(value, "truncated") && value.truncated !== true)
    throw new Error("Workspace artifact list truncated is sent only as true.");
  const seen = new Set<string>();
  const artifacts = value.artifacts.map((entry): AidenRemoteWorkspaceArtifactSummary => {
    if (!isRecord(entry)) throw new Error("Workspace artifact must be an object.");
    assertExactKeys(entry, ["id", "title", "kind", "updatedAt"], "Workspace artifact");
    const id = boundedText(entry.id, "Workspace artifact id", 64);
    if (!AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID.test(id))
      throw new Error("Workspace artifact id is invalid.");
    if (seen.has(id)) throw new Error("Workspace artifact list names an artifact twice.");
    seen.add(id);
    return {
      id,
      title: boundedText(
        entry.title,
        "Workspace artifact title",
        AIDEN_REMOTE_WORKSPACE_ARTIFACT_TITLE_MAX_CHARS,
      ),
      kind: enumMember(
        entry.kind,
        AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS,
        "Workspace artifact kind",
      ),
      updatedAt: dateTimeValue(entry.updatedAt, "Workspace artifact updatedAt"),
    };
  });
  return { artifacts, ...(value.truncated === true ? { truncated: true as const } : {}) };
}

export function isAidenRemoteWorkspaceArtifactId(value: unknown): value is string {
  return typeof value === "string" && AIDEN_REMOTE_WORKSPACE_ARTIFACT_ID.test(value);
}
