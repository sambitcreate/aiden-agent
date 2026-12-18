import {
  parseSubagentRunUsageSummaryV2,
  isSubagentWatchdogStatus,
  MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  isSafeSubagentIdentifier,
  MAX_SUBAGENT_WORKFLOW_LANES,
  MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE,
  isSubagentWorkflowLaneStatus,
  MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  isSubagentWorkflowIsolation,
} from "../../../renderer/shared/subagent-runs.js";
import type {
  SubagentWorkflowLaneStatus,
  SubagentWorkflowIsolation,
  SubagentRunUsageSummaryV2,
  SubagentWatchdogStatus,
} from "../../../renderer/shared/subagent-runs.js";
import {
  isGenerationThinkingLevel,
  GENERATION_THINKING_LEVELS,
} from "../../../renderer/shared/generation-thinking.js";
import type { GenerationThinkingLevel } from "../../../renderer/shared/generation-thinking.js";
import type {
  AidenRemoteChatForkResult,
  AidenRemoteChatSummaryProjection,
  AidenRemoteChatSummaryPage,
} from "../aiden-remote-chats.js";
import { isRecord } from "../../shared/guards.js";
import { CHAT_ROW_STATES } from "../../../renderer/shared/chat-row-state.js";
import { sanitizeSubagentSnapshotText } from "../../../renderer/shared/subagent-safe-text.js";
import {
  AGENT_SLIDER_MIN_STOPS,
  AGENT_SLIDER_MAX_STOPS,
  agentSliderLabelProblem,
  AGENT_SLIDER_LABEL_MAX,
} from "../../../renderer/shared/agent-slider.js";
import { normalizeSubagentModelText } from "../subagents/model-text.js";
import { normalizePrivateWireKey } from "../../shared/private-wire-keys.js";
import {
  walkJsonEntries,
  isPrivateChildProjectionKey,
  assertExactKeys,
  hasOwn,
  boundedText,
  dateTimeValue,
  assertNoForbiddenWireKeys,
  compareStrictRfc3339,
  boundedRevision,
  enumMember,
  REMOTE_SAFE_ID,
  inboxPlacementFields,
  boundedIntegerValue,
  requiredInteger,
  optionalBoundedText,
  assertNoPrivateChildProjectionFields,
  assertBoundedString,
  AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  progressIdentifier,
  progressTimestamp,
  nonNegativeIntegerField,
  uniqueBoundedStrings,
  AIDEN_REMOTE_CONTEXT_PRESSURE_MAX_VALUE,
  AIDEN_REMOTE_CONTEXT_PRESSURE_FIELDS,
  AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_RUN_STATES,
} from "./core.js";
import type { AidenRemoteRunState } from "./core.js";
import {
  parseAidenRemoteChatProjection,
  parseChatMessageAttachments,
  parseChatForkLineageProjection,
  AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS,
  parseAidenRemoteChatAgentWorktree,
  requiredFixtureRecord,
} from "./workspaces.js";
import type { AidenRemoteChatAgentWorktree } from "./workspaces.js";
import { isPrivateBotWireKey } from "./bots.js";

/** Revision 50: the header that carries a raw picture upload's file name. */
export const AIDEN_REMOTE_ATTACHMENT_NAME_HEADER = "Aiden-Attachment-Name" as const;

/** Revision 50: the longest percent-encoded name the upload routes take. */
export const AIDEN_REMOTE_MAX_ENCODED_ATTACHMENT_NAME = 2_048 as const;

/** Revision 50: the picture types the upload routes take as raw bytes. */
export const AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES: ReadonlySet<string> = new Set([
  "image/png",
  "image/jpeg",
]);

/**
 * Revision 50: a file name as `Aiden-Attachment-Name` carries it, the UTF-8
 * bytes percent-encoded with only RFC 3986 unreserved characters left as they
 * are, so every client spells a name the same way.
 */
export function encodeAidenRemoteAttachmentName(name: string): string {
  return encodeURIComponent(name).replace(
    /[!'()*]/gu,
    (character) => `%${character.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

export const AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT = 100;

export const AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT = 200;

export const AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH = 512;

/** The longest `attentionSummary` a host feed `run.state` carries. */
export const AIDEN_REMOTE_ATTENTION_SUMMARY_MAX = 200;

export const AIDEN_REMOTE_AGENT_STEER_MAX_CHARS = 8_000 as const;

export const AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS = 8_000 as const;

export const AIDEN_REMOTE_AGENT_QUESTION_SUMMARY_MAX_CHARS = 500 as const;

export const AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS = 2 as const;

export const AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS = 5 as const;

export const AIDEN_REMOTE_AGENT_QUESTION_OPTION_MAX_CHARS = 120 as const;

export const AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_DEFAULT_LIMIT = 50;

export const AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT = 200;

/**
 * Public chat task-progress contract (version 1). This is a bounded,
 * renderer-safe projection of the Mac-owned durable todo view; it is never a
 * transcript, private journal, or child-history channel.
 */
export const AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION = 1 as const;

export const AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION = 1 as const;

export const AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH = 64;

export const AIDEN_REMOTE_CHAT_MAX_TASKS = 256;

export const AIDEN_REMOTE_CHAT_MAX_AGENTS = 64;

export const AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS = 512;

export const AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS = 512;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH = 8;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS = 120;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS = 240;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS = 160;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS = 240;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS = 5;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS = 240;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES = 12;

export const AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES = 3;

export const AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS = 16;

export const AIDEN_REMOTE_CHAT_TASK_STATUSES = [
  "pending",
  "in_progress",
  "completed",
  "deleted",
] as const;

export type AidenRemoteChatTaskStatus = (typeof AIDEN_REMOTE_CHAT_TASK_STATUSES)[number];

export const AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS = [
  "storage_not_enabled",
  "invalid_snapshot",
  "unsupported",
] as const;

export type AidenRemoteChatTaskUnavailableReason =
  (typeof AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS)[number];

export interface AidenRemoteChatTask {
  id: number;
  subject: string;
  status: AidenRemoteChatTaskStatus;
  activeForm?: string;
  blockedBy?: number[];
}

interface AidenRemoteChatTaskProgressBase {
  version: typeof AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION;
  chatId: string;
  /**
   * Opaque projection-authority epoch. It changes when the Mac rebuilds its
   * progress projection (for example after restart); clients reset revision
   * comparisons whenever it changes.
   */
  epoch: string;
  revision: number;
  updatedAt: string;
}

export type AidenRemoteChatTaskProgress = AidenRemoteChatTaskProgressBase &
  (
    | {
        availability: "ready";
        tasks: AidenRemoteChatTask[];
      }
    | {
        availability: "unavailable";
        unavailableReason: AidenRemoteChatTaskUnavailableReason;
        tasks: [];
      }
  );

export const AIDEN_REMOTE_CHAT_AGENT_STATES = [
  "queued",
  "starting",
  "running",
  "needs_attention",
  "completed",
  "failed",
  "timed_out",
  "interrupted",
  "stopped",
  "unknown",
] as const;

export type AidenRemoteChatAgentState = (typeof AIDEN_REMOTE_CHAT_AGENT_STATES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES = new Set<AidenRemoteChatAgentState>([
  "completed",
  "failed",
  "timed_out",
  "interrupted",
  "stopped",
  "unknown",
]);

export const AIDEN_REMOTE_CHAT_AGENT_ROLES = [
  "scout",
  "planner",
  "reviewer",
  "implementer",
] as const;

export type AidenRemoteChatAgentRole = (typeof AIDEN_REMOTE_CHAT_AGENT_ROLES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_MILESTONES = [
  "reading",
  "listing",
  "matching",
  "searching",
  "inspecting",
  "composing",
  "verifying",
  "workflow_started",
  "stage_completed",
  "lane_blocked",
  "stage_skipped",
  "stage_reused",
] as const;

export type AidenRemoteChatAgentMilestone = (typeof AIDEN_REMOTE_CHAT_AGENT_MILESTONES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES = [
  "pending",
  "pending_review",
  "accepted",
  "rejected",
] as const;

export type AidenRemoteChatAgentAcceptanceStatus =
  (typeof AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_NOTICES = [
  "task_truncated",
  "report_truncated",
  "display_filtered",
] as const;

export type AidenRemoteChatAgentNotice = (typeof AIDEN_REMOTE_CHAT_AGENT_NOTICES)[number];

export const AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS = [
  "unsupported",
  "invalid_snapshot",
] as const;

export type AidenRemoteChatAgentRosterUnavailableReason =
  (typeof AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS)[number];

export const AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS = ["foreground", "background"] as const;

export type AidenRemoteChatAgentExecution = (typeof AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS)[number];

export const AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS = [
  "need_decision",
  "interview_request",
] as const;

export type AidenRemoteChatAgentQuestionKind =
  (typeof AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS)[number];

/**
 * Contract revision 74 (`agents:questions-v1`): pending blocking question from
 * a delegated agent via `contact_supervisor`. `questionId` is a
 * projection-minted opaque public identifier; private escalation/run/workspace
 * identifiers never cross this boundary.
 */
export interface AidenRemoteChatAgentQuestion {
  questionId: string;
  kind: AidenRemoteChatAgentQuestionKind;
  summary: string;
  options?: string[];
  askedAt: string;
  expiresAt: string;
}

/**
 * One delegated-agent record in the public roster. `agentId` is a
 * projection-minted public identifier; private run/session/group/generation/
 * child/workspace identifiers never cross this boundary.
 */
/**
 * Contract revision 79 (`agents:workflows-v1`): closed display-only workflow lane
 * and stage progress summary. Raw stage handoffs, prompts, `outputSchema`, paths,
 * and `skipReason` free-text never enter this contract.
 */
export interface AidenRemoteChatAgentWorkflow {
  workflowId: string;
  workflowLabel?: string;
  laneId: string;
  laneLabel?: string;
  laneIndex: number;
  stageKey: string;
  stageIndex: number;
  stageCount: number;
  laneStatus: SubagentWorkflowLaneStatus;
  blockedByStageKey?: string;
  isolation?: SubagentWorkflowIsolation;
}

export interface AidenRemoteChatAgent {
  agentId: string;
  parentAgentId?: string;
  depth: number;
  revision: number;
  role: AidenRemoteChatAgentRole;
  label: string;
  taskPreview: string;
  state: AidenRemoteChatAgentState;
  activity?: string;
  startedAt: string;
  updatedAt: string;
  finishedAt?: string;
  modelId: string;
  turns: number;
  tools: number;
  tokens: number;
  milestones?: AidenRemoteChatAgentMilestone[];
  notices?: AidenRemoteChatAgentNotice[];
  error?: string;
  warnings?: string[];
  /** Contract revision 71, only for devices holding `agents:worktrees` with `agents:read`. */
  worktree?: AidenRemoteChatAgentWorktree;
  /** Contract revision 72, only for devices holding `agents:background-v1` with `agents:read`. */
  execution?: AidenRemoteChatAgentExecution;
  /** Contract revision 74, only for devices holding `agents:questions-v1` with `agents:read`. */
  pendingQuestion?: AidenRemoteChatAgentQuestion;
  /** Contract revision 75, only for devices holding `agents:acceptance-v1` with `agents:read`. */
  acceptanceStatus?: AidenRemoteChatAgentAcceptanceStatus;
  /** Contract revision 76, only for devices holding `agents:custom-v1` with `agents:read`. */
  agentName?: string;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  modelLabel?: string;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  effort?: GenerationThinkingLevel;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  usage?: SubagentRunUsageSummaryV2;
  /** Contract revision 78, only for devices holding `agents:watchdog-v1` with `agents:read`. */
  watchdogStatus?: SubagentWatchdogStatus;
  /** Contract revision 79, only for devices holding `agents:workflows-v1` with `agents:read`. */
  workflow?: AidenRemoteChatAgentWorkflow;
  /** Contract revision 80, only for devices holding `agents:workflow-resume-v1` with `agents:workflows-v1` and `agents:read`. */
  canResumeWorkflow?: boolean;
}

/**
 * One historical public turn that can be selected when reloading an agent
 * roster. It carries no transcript or private generation identity.
 */
export interface AidenRemoteChatPreviousTurn {
  turnId: string;
  startedAt: string;
}

interface AidenRemoteChatAgentRosterBase {
  version: typeof AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION;
  chatId: string;
  turnId?: string;
  previousTurns?: AidenRemoteChatPreviousTurn[];
  epoch: string;
  revision: number;
  updatedAt: string;
}

export type AidenRemoteChatAgentRoster = AidenRemoteChatAgentRosterBase &
  (
    | {
        availability: "ready";
        agents: AidenRemoteChatAgent[];
      }
    | {
        availability: "unavailable";
        unavailableReason: AidenRemoteChatAgentRosterUnavailableReason;
        agents: [];
      }
  );

const AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS = new Set([
  "messages",
  "attachments",
  "htmlartifacts",
  "outcome",
  "timeline",
  "reasoning",
  "botid",
  "providerid",
  "modelid",
  "preview",
]);

function assertNoPrivateSummaryProjectionFields(value: unknown, label: string): void {
  walkJsonEntries(value, (key, childPath) => {
    if (
      AIDEN_REMOTE_PRIVATE_CHAT_SUMMARY_KEYS.has(normalizePrivateWireKey(key)) ||
      isPrivateBotWireKey(key) ||
      isPrivateChildProjectionKey(key)
    ) {
      throw new Error(`${label} contains private field ${childPath.join(".")}.`);
    }
  });
}

export const AIDEN_REMOTE_SNAPSHOT_REASONS = ["gap", "reset"] as const;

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

function parseAidenRemoteChatTask(value: unknown, label: string): AidenRemoteChatTask {
  if (!isRecord(value)) throw new Error(`${label} task must be an object.`);
  assertExactKeys(value, ["id", "subject", "status", "activeForm", "blockedBy"], `${label} task`);
  const id = requiredInteger(value, "id");
  if (id < 1) throw new Error(`${label} task id must be a positive integer.`);
  const subject = boundedText(
    value.subject,
    `${label} task subject`,
    AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS,
  );
  const status = enumMember(value.status, AIDEN_REMOTE_CHAT_TASK_STATUSES, `${label} task status`);
  const activeForm = optionalBoundedText(
    value,
    "activeForm",
    `${label} task activeForm`,
    AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS,
  );
  let blockedBy: number[] | undefined;
  if (hasOwn(value, "blockedBy")) {
    const entries = value.blockedBy;
    if (
      !Array.isArray(entries) ||
      entries.length > AIDEN_REMOTE_CHAT_MAX_TASKS ||
      new Set(entries).size !== entries.length ||
      entries.some((entry) => !Number.isSafeInteger(entry) || (entry as number) < 1)
    ) {
      throw new Error(`${label} task blockedBy must be unique positive integers.`);
    }
    blockedBy = entries as number[];
  }
  return {
    id,
    subject,
    status,
    ...(activeForm === undefined ? {} : { activeForm }),
    ...(blockedBy === undefined ? {} : { blockedBy }),
  };
}

/**
 * Strict parser for the public chat task-progress projection. Unavailable
 * projections carry a closed reason and an empty task list; every field is
 * bounded and private child/transcript fields are rejected before decoding.
 */
export function parseAidenRemoteChatTaskProgress(
  value: unknown,
  label = "Chat task progress",
): AidenRemoteChatTaskProgress {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoPrivateChildProjectionFields(value, label);
  assertExactKeys(
    value,
    [
      "version",
      "chatId",
      "availability",
      "unavailableReason",
      "epoch",
      "revision",
      "updatedAt",
      "tasks",
    ],
    label,
  );
  if (value.version !== AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION) {
    throw new Error(`${label} has an unsupported version.`);
  }
  const chatId = assertBoundedString(value, "chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const availability = enumMember(
    value.availability,
    ["ready", "unavailable"] as const,
    `${label} availability`,
  );
  const epoch = progressIdentifier(
    value,
    "epoch",
    label,
    AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  );
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} revision must be a positive integer.`);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (!Array.isArray(value.tasks) || value.tasks.length > AIDEN_REMOTE_CHAT_MAX_TASKS) {
    throw new Error(`${label} tasks must be a bounded array.`);
  }
  const tasks = value.tasks.map((task) => parseAidenRemoteChatTask(task, label));
  const taskIds = new Set(tasks.map((task) => task.id));
  if (taskIds.size !== tasks.length) {
    throw new Error(`${label} task ids must be unique.`);
  }
  if (tasks.filter((task) => task.status === "in_progress").length > 1) {
    throw new Error(`${label} may contain at most one in_progress task.`);
  }
  for (const task of tasks) {
    for (const dependency of task.blockedBy ?? []) {
      if (dependency === task.id || !taskIds.has(dependency)) {
        throw new Error(`${label} task blockedBy must reference a distinct listed task.`);
      }
    }
  }
  const visiting = new Set<number>();
  const visited = new Set<number>();
  const dependenciesByTask = new Map(tasks.map((task) => [task.id, task.blockedBy ?? []] as const));
  const visit = (id: number): void => {
    if (visiting.has(id)) {
      throw new Error(`${label} task blockedBy relationships must be acyclic.`);
    }
    if (visited.has(id)) return;
    visiting.add(id);
    for (const dependency of dependenciesByTask.get(id) ?? []) visit(dependency);
    visiting.delete(id);
    visited.add(id);
  };
  for (const task of tasks) visit(task.id);
  const base = {
    version: AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION,
    chatId,
    epoch,
    revision,
    updatedAt,
  };
  if (availability === "ready") {
    if (hasOwn(value, "unavailableReason")) {
      throw new Error(`${label} unavailableReason is only valid when unavailable.`);
    }
    return { ...base, availability, tasks };
  }
  const unavailableReason = enumMember(
    value.unavailableReason,
    AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS,
    `${label} unavailableReason`,
  );
  if (tasks.length !== 0) {
    throw new Error(`${label} tasks must be empty when unavailable.`);
  }
  return { ...base, availability, unavailableReason, tasks: [] };
}

export function parseAidenRemoteChatAgentQuestion(
  value: unknown,
  label = "Agent pending question",
): AidenRemoteChatAgentQuestion {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    ["questionId", "kind", "summary", "options", "askedAt", "expiresAt"],
    label,
  );
  const questionId = progressIdentifier(value, "questionId", label);
  const kind = enumMember(value.kind, AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS, `${label} kind`);
  const summary = boundedText(
    value.summary,
    `${label} summary`,
    AIDEN_REMOTE_AGENT_QUESTION_SUMMARY_MAX_CHARS,
  );
  if (sanitizeSubagentSnapshotText(summary).trim().length === 0) {
    throw new Error(`${label} summary must contain visible text.`);
  }
  let options: string[] | undefined;
  if (hasOwn(value, "options")) {
    const rawOptions = value.options;
    if (
      !Array.isArray(rawOptions) ||
      rawOptions.length < AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS ||
      rawOptions.length > AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS
    ) {
      throw new Error(
        `${label} options must contain ${AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS}..${AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS} items.`,
      );
    }
    const seen = new Set<string>();
    options = rawOptions.map((entry, index) => {
      const text = boundedText(
        entry,
        `${label} options[${index}]`,
        AIDEN_REMOTE_AGENT_QUESTION_OPTION_MAX_CHARS,
      );
      if (sanitizeSubagentSnapshotText(text).trim().length === 0) {
        throw new Error(`${label} options[${index}] must contain visible text.`);
      }
      if (seen.has(text)) {
        throw new Error(`${label} options must be unique.`);
      }
      seen.add(text);
      return text;
    });
  }
  const askedAt = progressTimestamp(value, "askedAt", label);
  const expiresAt = progressTimestamp(value, "expiresAt", label);
  if (Date.parse(expiresAt) < Date.parse(askedAt)) {
    throw new Error(`${label} expiresAt must not precede askedAt.`);
  }
  return {
    questionId,
    kind,
    summary,
    ...(options ? { options } : {}),
    askedAt,
    expiresAt,
  };
}

function parseAidenRemoteChatAgent(value: unknown, label: string): AidenRemoteChatAgent {
  if (!isRecord(value)) throw new Error(`${label} agent must be an object.`);
  assertExactKeys(
    value,
    [
      "agentId",
      "parentAgentId",
      "depth",
      "revision",
      "role",
      "label",
      "taskPreview",
      "state",
      "activity",
      "startedAt",
      "updatedAt",
      "finishedAt",
      "modelId",
      "turns",
      "tools",
      "tokens",
      "milestones",
      "notices",
      "error",
      "warnings",
      "worktree",
      "execution",
      "pendingQuestion",
      "acceptanceStatus",
      "agentName",
      "modelLabel",
      "effort",
      "usage",
      "watchdogStatus",
      "workflow",
      "canResumeWorkflow",
    ],
    `${label} agent`,
  );
  const agentId = progressIdentifier(value, "agentId", label);
  const parentAgentId = hasOwn(value, "parentAgentId")
    ? progressIdentifier(value, "parentAgentId", label)
    : undefined;
  const depth = requiredInteger(value, "depth");
  if (depth < 1 || depth > AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH) {
    throw new Error(`${label} agent depth must be 1–${AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH}.`);
  }
  if (depth >= 2 !== (parentAgentId !== undefined)) {
    throw new Error(`${label} agent parentAgentId is required exactly when depth is at least 2.`);
  }
  if (parentAgentId !== undefined && parentAgentId === agentId) {
    throw new Error(`${label} agent must not be its own parent.`);
  }
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} agent revision must be a positive integer.`);
  const role = enumMember(value.role, AIDEN_REMOTE_CHAT_AGENT_ROLES, `${label} agent role`);
  const agentLabel = boundedText(
    value.label,
    `${label} agent label`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS,
  );
  const taskPreview = boundedText(
    value.taskPreview,
    `${label} agent taskPreview`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS,
  );
  const state = enumMember(value.state, AIDEN_REMOTE_CHAT_AGENT_STATES, `${label} agent state`);
  const activity = optionalBoundedText(
    value,
    "activity",
    `${label} agent activity`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS,
  );
  const startedAt = progressTimestamp(value, "startedAt", label);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, startedAt, `${label} startedAt`) < 0) {
    throw new Error(`${label} agent updatedAt must not precede startedAt.`);
  }
  let finishedAt: string | undefined;
  if (hasOwn(value, "finishedAt")) {
    finishedAt = progressTimestamp(value, "finishedAt", label);
    if (
      compareStrictRfc3339(finishedAt, `${label} finishedAt`, startedAt, `${label} startedAt`) < 0
    ) {
      throw new Error(`${label} agent finishedAt must not precede startedAt.`);
    }
  }
  const modelId = boundedText(
    value.modelId,
    `${label} agent modelId`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS,
  );
  const turns = nonNegativeIntegerField(value, "turns", `${label} agent`);
  const tools = nonNegativeIntegerField(value, "tools", `${label} agent`);
  const tokens = nonNegativeIntegerField(value, "tokens", `${label} agent`);
  const milestones = uniqueBoundedStrings(
    value,
    "milestones",
    AIDEN_REMOTE_CHAT_AGENT_MILESTONES,
    AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES,
    `${label} agent`,
  );
  const notices = uniqueBoundedStrings(
    value,
    "notices",
    AIDEN_REMOTE_CHAT_AGENT_NOTICES,
    AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES,
    `${label} agent`,
  );
  const error = optionalBoundedText(
    value,
    "error",
    `${label} agent error`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS,
  );
  let warnings: string[] | undefined;
  if (hasOwn(value, "warnings")) {
    const entries = value.warnings;
    if (!Array.isArray(entries) || entries.length > AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS) {
      throw new Error(`${label} agent warnings must be a bounded array.`);
    }
    warnings = entries.map((warning) =>
      boundedText(
        warning,
        `${label} agent warning`,
        AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS,
      ),
    );
  }
  const terminal = AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES.has(state);
  if (terminal !== (finishedAt !== undefined)) {
    throw new Error(`${label} agent finishedAt is required exactly for terminal states.`);
  }
  if (!terminal && (error !== undefined || (warnings !== undefined && warnings.length > 0))) {
    throw new Error(`${label} agent terminal fields are invalid on an active state.`);
  }
  if (!terminal && notices?.includes("report_truncated")) {
    throw new Error(`${label} agent report notices are terminal facts.`);
  }
  const worktree = hasOwn(value, "worktree")
    ? parseAidenRemoteChatAgentWorktree(value.worktree, `${label} agent worktree`)
    : undefined;
  const execution = hasOwn(value, "execution")
    ? enumMember(value.execution, AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS, `${label} agent execution`)
    : undefined;
  const pendingQuestion = hasOwn(value, "pendingQuestion")
    ? parseAidenRemoteChatAgentQuestion(value.pendingQuestion, `${label} agent pendingQuestion`)
    : undefined;
  if (terminal && pendingQuestion !== undefined) {
    throw new Error(`${label} agent pendingQuestion is invalid on a terminal state.`);
  }
  const acceptanceStatus = hasOwn(value, "acceptanceStatus")
    ? enumMember(
        value.acceptanceStatus,
        AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES,
        `${label} agent acceptanceStatus`,
      )
    : undefined;
  let agentName: string | undefined;
  if (hasOwn(value, "agentName")) {
    if (
      typeof value.agentName !== "string" ||
      !/^[a-z0-9][a-z0-9_-]{0,63}$/u.test(value.agentName)
    ) {
      throw new Error(`${label} agent agentName must be a safe slug (1-64 chars).`);
    }
    agentName = value.agentName;
  }
  let modelLabel: string | undefined;
  if (hasOwn(value, "modelLabel")) {
    if (
      typeof value.modelLabel !== "string" ||
      value.modelLabel.length === 0 ||
      value.modelLabel.length > 120 ||
      /[\r\n]/u.test(value.modelLabel) ||
      sanitizeSubagentSnapshotText(value.modelLabel) !== value.modelLabel
    ) {
      throw new Error(`${label} agent modelLabel must be a safe single-line string (1-120 chars).`);
    }
    modelLabel = value.modelLabel;
  }
  let effort: GenerationThinkingLevel | undefined;
  if (hasOwn(value, "effort")) {
    if (!isGenerationThinkingLevel(value.effort)) {
      throw new Error(`${label} agent effort must be a valid thinking level.`);
    }
    effort = value.effort;
  }
  let usage: SubagentRunUsageSummaryV2 | undefined;
  if (hasOwn(value, "usage")) {
    const parsedUsage = parseSubagentRunUsageSummaryV2(value.usage);
    if (!parsedUsage) {
      throw new Error(`${label} agent usage must be a valid numeric usage summary.`);
    }
    usage = parsedUsage;
  }
  let watchdogStatus: SubagentWatchdogStatus | undefined;
  if (hasOwn(value, "watchdogStatus")) {
    if (!isSubagentWatchdogStatus(value.watchdogStatus)) {
      throw new Error(`${label} agent watchdogStatus must be a valid watchdog status.`);
    }
    watchdogStatus = value.watchdogStatus;
  }
  let workflow: AidenRemoteChatAgentWorkflow | undefined;
  if (hasOwn(value, "workflow")) {
    workflow = parseAidenRemoteChatAgentWorkflow(value.workflow, `${label} agent workflow`);
  }
  let canResumeWorkflow: boolean | undefined;
  if (hasOwn(value, "canResumeWorkflow")) {
    if (typeof value.canResumeWorkflow !== "boolean") {
      throw new Error(`${label} agent canResumeWorkflow must be a boolean.`);
    }
    canResumeWorkflow = value.canResumeWorkflow;
  }
  return {
    agentId,
    ...(parentAgentId === undefined ? {} : { parentAgentId }),
    depth,
    revision,
    role,
    label: agentLabel,
    taskPreview,
    state,
    ...(activity === undefined ? {} : { activity }),
    startedAt,
    updatedAt,
    ...(finishedAt === undefined ? {} : { finishedAt }),
    modelId,
    turns,
    tools,
    tokens,
    ...(milestones === undefined ? {} : { milestones }),
    ...(notices === undefined ? {} : { notices }),
    ...(error === undefined ? {} : { error }),
    ...(warnings === undefined ? {} : { warnings }),
    ...(worktree === undefined ? {} : { worktree }),
    ...(execution === undefined ? {} : { execution }),
    ...(pendingQuestion === undefined ? {} : { pendingQuestion }),
    ...(acceptanceStatus === undefined ? {} : { acceptanceStatus }),
    ...(agentName === undefined ? {} : { agentName }),
    ...(modelLabel === undefined ? {} : { modelLabel }),
    ...(effort === undefined ? {} : { effort }),
    ...(usage === undefined ? {} : { usage }),
    ...(watchdogStatus === undefined ? {} : { watchdogStatus }),
    ...(workflow === undefined ? {} : { workflow }),
    ...(canResumeWorkflow === undefined ? {} : { canResumeWorkflow }),
  };
}

function parseAidenRemoteChatAgentWorkflow(
  value: unknown,
  label: string,
): AidenRemoteChatAgentWorkflow {
  if (!isRecord(value)) {
    throw new Error(`${label} must be an object.`);
  }
  assertExactKeys(
    value,
    [
      "workflowId",
      "workflowLabel",
      "laneId",
      "laneLabel",
      "laneIndex",
      "stageKey",
      "stageIndex",
      "stageCount",
      "laneStatus",
      "blockedByStageKey",
      "isolation",
    ],
    label,
  );
  const workflowId = boundedText(
    value.workflowId,
    `${label} workflowId`,
    MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  );
  if (!isSafeSubagentIdentifier(workflowId)) {
    throw new Error(`${label} workflowId must be a safe identifier.`);
  }
  const laneId = boundedText(value.laneId, `${label} laneId`, MAX_SUBAGENT_WORKFLOW_ID_CHARS);
  if (!isSafeSubagentIdentifier(laneId)) {
    throw new Error(`${label} laneId must be a safe identifier.`);
  }
  const stageKey = boundedText(value.stageKey, `${label} stageKey`, MAX_SUBAGENT_WORKFLOW_ID_CHARS);
  if (!isSafeSubagentIdentifier(stageKey)) {
    throw new Error(`${label} stageKey must be a safe identifier.`);
  }
  const laneIndex = nonNegativeIntegerField(value, "laneIndex", label);
  if (laneIndex >= MAX_SUBAGENT_WORKFLOW_LANES) {
    throw new Error(`${label} laneIndex out of range.`);
  }
  const stageCount = nonNegativeIntegerField(value, "stageCount", label);
  if (stageCount < 1 || stageCount > MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE) {
    throw new Error(`${label} stageCount out of range.`);
  }
  const stageIndex = nonNegativeIntegerField(value, "stageIndex", label);
  if (stageIndex >= stageCount) {
    throw new Error(`${label} stageIndex must be less than stageCount.`);
  }
  if (!isSubagentWorkflowLaneStatus(value.laneStatus)) {
    throw new Error(`${label} laneStatus must be a valid workflow lane status.`);
  }
  const workflowLabel = optionalBoundedText(
    value,
    "workflowLabel",
    `${label} workflowLabel`,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  );
  const laneLabel = optionalBoundedText(
    value,
    "laneLabel",
    `${label} laneLabel`,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  );
  const blockedByStageKey = optionalBoundedText(
    value,
    "blockedByStageKey",
    `${label} blockedByStageKey`,
    MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  );
  if (blockedByStageKey !== undefined && !isSafeSubagentIdentifier(blockedByStageKey)) {
    throw new Error(`${label} blockedByStageKey must be a safe identifier.`);
  }
  let isolation: SubagentWorkflowIsolation | undefined;
  if (hasOwn(value, "isolation")) {
    if (!isSubagentWorkflowIsolation(value.isolation)) {
      throw new Error(`${label} isolation must be "shared" or "lane-worktree".`);
    }
    isolation = value.isolation;
  }
  return {
    workflowId,
    ...(workflowLabel === undefined ? {} : { workflowLabel }),
    laneId,
    ...(laneLabel === undefined ? {} : { laneLabel }),
    laneIndex,
    stageKey,
    stageIndex,
    stageCount,
    laneStatus: value.laneStatus,
    ...(blockedByStageKey === undefined ? {} : { blockedByStageKey }),
    ...(isolation === undefined ? {} : { isolation }),
  };
}

function parseAidenRemoteChatPreviousTurns(
  value: Record<string, unknown>,
  label: string,
  currentTurnId: string | undefined,
): AidenRemoteChatPreviousTurn[] | undefined {
  if (!hasOwn(value, "previousTurns")) return undefined;
  if (
    !Array.isArray(value.previousTurns) ||
    value.previousTurns.length > AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS
  ) {
    throw new Error(
      `${label} previousTurns must be a bounded array of at most ${AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS} entries.`,
    );
  }
  const previousTurns = value.previousTurns.map((entry, index) => {
    const entryLabel = `${label} previousTurns[${index}]`;
    if (!isRecord(entry)) throw new Error(`${entryLabel} must be an object.`);
    assertExactKeys(entry, ["turnId", "startedAt"], entryLabel);
    return {
      turnId: progressIdentifier(entry, "turnId", entryLabel),
      startedAt: progressTimestamp(entry, "startedAt", entryLabel),
    };
  });
  if (new Set(previousTurns.map((turn) => turn.turnId)).size !== previousTurns.length) {
    throw new Error(`${label} previousTurns turnIds must be unique.`);
  }
  if (currentTurnId !== undefined && previousTurns.some((turn) => turn.turnId === currentTurnId)) {
    throw new Error(`${label} previousTurns must exclude the current turn.`);
  }
  for (let index = 1; index < previousTurns.length; index += 1) {
    const prior = previousTurns[index - 1]!;
    const current = previousTurns[index]!;
    if (
      compareStrictRfc3339(
        prior.startedAt,
        `${label} previousTurns[${index - 1}] startedAt`,
        current.startedAt,
        `${label} previousTurns[${index}] startedAt`,
      ) < 0
    ) {
      throw new Error(`${label} previousTurns must be ordered newest-first.`);
    }
  }
  return previousTurns;
}

/**
 * Strict parser for the public delegated-agent roster. The roster is a
 * bounded projection of renderer-safe child-run state; private run/session/
 * group/generation/child/workspace identifiers and content fields never
 * cross this boundary.
 */
export function parseAidenRemoteChatAgentRoster(
  value: unknown,
  label = "Chat agent roster",
): AidenRemoteChatAgentRoster {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoPrivateChildProjectionFields(value, label);
  assertExactKeys(
    value,
    [
      "version",
      "chatId",
      "turnId",
      "previousTurns",
      "availability",
      "unavailableReason",
      "epoch",
      "revision",
      "updatedAt",
      "agents",
    ],
    label,
  );
  if (value.version !== AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION) {
    throw new Error(`${label} has an unsupported version.`);
  }
  const chatId = assertBoundedString(value, "chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const availability = enumMember(
    value.availability,
    ["ready", "unavailable"] as const,
    `${label} availability`,
  );
  const turnId = hasOwn(value, "turnId") ? progressIdentifier(value, "turnId", label) : undefined;
  const previousTurns = parseAidenRemoteChatPreviousTurns(value, label, turnId);
  const epoch = progressIdentifier(
    value,
    "epoch",
    label,
    AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  );
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} revision must be a positive integer.`);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (!Array.isArray(value.agents) || value.agents.length > AIDEN_REMOTE_CHAT_MAX_AGENTS) {
    throw new Error(`${label} agents must be a bounded array.`);
  }
  const agents = value.agents.map((agent) => parseAidenRemoteChatAgent(agent, label));
  const agentIds = new Set(agents.map((agent) => agent.agentId));
  if (agentIds.size !== agents.length) {
    throw new Error(`${label} agent ids must be unique.`);
  }
  for (const agent of agents) {
    if (agent.parentAgentId !== undefined && !agentIds.has(agent.parentAgentId)) {
      throw new Error(`${label} agent parent must appear in the same roster.`);
    }
  }
  const base = {
    version: AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION,
    chatId,
    ...(turnId === undefined ? {} : { turnId }),
    ...(previousTurns === undefined ? {} : { previousTurns }),
    epoch,
    revision,
    updatedAt,
  };
  if (availability === "ready") {
    if (hasOwn(value, "unavailableReason")) {
      throw new Error(`${label} unavailableReason is only valid when unavailable.`);
    }
    if (agents.length > 0 && turnId === undefined) {
      throw new Error(`${label} turnId is required while agents are listed.`);
    }
    return { ...base, availability, agents };
  }
  const unavailableReason = enumMember(
    value.unavailableReason,
    AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS,
    `${label} unavailableReason`,
  );
  if (agents.length !== 0) {
    throw new Error(`${label} agents must be empty when unavailable.`);
  }
  return { ...base, availability, unavailableReason, agents: [] };
}

/** Every count and percentage is a non-negative finite number; `computedAt` is epoch milliseconds. */
export interface AidenRemoteContextPressure {
  contextTokens: number;
  contextWindow: number;
  inputBudgetTokens: number;
  reservedTokens: number;
  percentOfWindow: number;
  percentOfUsableInput: number;
  shouldCompact: boolean;
  messageTokens: number;
  staticTokens: number;
  source: "provider-anchored" | "estimated";
  computedAt: number;
}

/** `GET /chats/{chatId}/context`. `pressure` is null when the host cannot project the chat now. */
export interface AidenRemoteChatContextPressure {
  chatId: string;
  pressure: AidenRemoteContextPressure | null;
}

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

export type AidenRemoteAgentSliderAvailability =
  | "ready"
  | "unassigned"
  | "provider-missing"
  | "not-signed-in"
  | "model-missing"
  | "hidden"
  | "computer-only";

const AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES = [
  "ready",
  "unassigned",
  "provider-missing",
  "not-signed-in",
  "model-missing",
  "hidden",
  "computer-only",
] as const satisfies readonly AidenRemoteAgentSliderAvailability[];

const AIDEN_REMOTE_AGENT_SLIDER_STOP_ID = /^[A-Za-z0-9_-]{1,64}$/u;

export interface AidenRemoteAgentSliderStop {
  id: string;
  label: string;
  providerId?: string;
  modelId?: string;
  providerLabel?: string;
  modelLabel?: string;
  thinkingLevel?: GenerationThinkingLevel;
  availability: AidenRemoteAgentSliderAvailability;
}

export interface AidenRemoteAgentSlider {
  stops: AidenRemoteAgentSliderStop[];
  homeStopId: string;
}

/**
 * Revision 70: the `agentSlider` of `GET /models`, as a host sends it. Strict:
 * 3 to 7 stops with unique ids, a home naming one of them, and provider and
 * model ids together and a level only on a `ready` stop. Labels name what a
 * stop is set to in words: never on an `unassigned` or `computer-only` stop,
 * no provider label when the provider is missing, and a model label only on
 * a ready, not-signed-in or hidden stop. Phones decode more tolerantly: an
 * unknown availability or level only makes that stop unavailable.
 */
export function parseAidenRemoteAgentSlider(
  value: unknown,
  label = "Agent Slider",
): AidenRemoteAgentSlider {
  const record = requiredFixtureRecord(value, label, ["stops", "homeStopId"]);
  if (
    !Array.isArray(record.stops) ||
    record.stops.length < AGENT_SLIDER_MIN_STOPS ||
    record.stops.length > AGENT_SLIDER_MAX_STOPS
  ) {
    throw new Error(
      `${label} must hold ${AGENT_SLIDER_MIN_STOPS} to ${AGENT_SLIDER_MAX_STOPS} stops.`,
    );
  }
  const ids = new Set<string>();
  const stops = record.stops.map((entry, index): AidenRemoteAgentSliderStop => {
    const stopLabel = `${label} stop ${index}`;
    const stop = requiredFixtureRecord(
      entry,
      stopLabel,
      ["id", "label", "availability"],
      ["providerId", "modelId", "providerLabel", "modelLabel", "thinkingLevel"],
    );
    if (
      typeof stop.id !== "string" ||
      !AIDEN_REMOTE_AGENT_SLIDER_STOP_ID.test(stop.id) ||
      ids.has(stop.id)
    ) {
      throw new Error(`${stopLabel} id is invalid or repeated.`);
    }
    ids.add(stop.id);
    if (
      typeof stop.label !== "string" ||
      stop.label.trim() !== stop.label ||
      agentSliderLabelProblem(stop.label)
    ) {
      throw new Error(
        `${stopLabel} label must be 1 to ${AGENT_SLIDER_LABEL_MAX} characters without controls.`,
      );
    }
    const hasProviderId = hasOwn(stop, "providerId");
    const hasModelId = hasOwn(stop, "modelId");
    if (hasProviderId !== hasModelId) {
      throw new Error(`${stopLabel} providerId and modelId must be supplied together.`);
    }
    const availability = enumMember(
      stop.availability,
      AIDEN_REMOTE_AGENT_SLIDER_AVAILABILITIES,
      `${stopLabel} availability`,
    );
    if (hasModelId !== (availability === "ready")) {
      throw new Error(`${stopLabel} names its provider and model exactly when it is ready.`);
    }
    if (hasOwn(stop, "thinkingLevel") && availability !== "ready") {
      throw new Error(`${stopLabel} thinkingLevel goes only with a ready stop.`);
    }
    const unnamed = availability === "unassigned" || availability === "computer-only";
    if (hasOwn(stop, "providerLabel") && (unnamed || availability === "provider-missing")) {
      throw new Error(`${stopLabel} providerLabel names only a configured provider.`);
    }
    if (
      hasOwn(stop, "modelLabel") &&
      !["ready", "not-signed-in", "hidden"].includes(availability)
    ) {
      throw new Error(`${stopLabel} modelLabel names only a ready, not-signed-in or hidden model.`);
    }
    return {
      id: stop.id,
      label: stop.label,
      ...(hasProviderId
        ? {
            providerId: boundedText(stop.providerId, `${stopLabel} providerId`, 256),
            modelId: boundedText(stop.modelId, `${stopLabel} modelId`, 512),
          }
        : {}),
      ...(hasOwn(stop, "providerLabel")
        ? { providerLabel: boundedText(stop.providerLabel, `${stopLabel} providerLabel`, 256) }
        : {}),
      ...(hasOwn(stop, "modelLabel")
        ? { modelLabel: boundedText(stop.modelLabel, `${stopLabel} modelLabel`, 256) }
        : {}),
      ...(hasOwn(stop, "thinkingLevel")
        ? {
            thinkingLevel: enumMember(
              stop.thinkingLevel,
              GENERATION_THINKING_LEVELS,
              `${stopLabel} thinkingLevel`,
            ),
          }
        : {}),
      availability,
    };
  });
  if (typeof record.homeStopId !== "string" || !ids.has(record.homeStopId)) {
    throw new Error(`${label} homeStopId must name one of its stops.`);
  }
  return { stops, homeStopId: record.homeStopId };
}

export interface AidenRemoteAgentSteerRequest {
  instruction: string;
}

export function parseAidenRemoteAgentSteerRequest(
  value: unknown,
  label = "Agent steer request",
): AidenRemoteAgentSteerRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["instruction"], label);
  const instruction = value.instruction;
  if (
    typeof instruction !== "string" ||
    instruction.length > AIDEN_REMOTE_AGENT_STEER_MAX_CHARS ||
    instruction.includes("\0")
  ) {
    throw new Error(
      `${label} instruction must be 1..${AIDEN_REMOTE_AGENT_STEER_MAX_CHARS} non-empty characters.`,
    );
  }
  const normalized = normalizeSubagentModelText(instruction);
  if (
    normalized.trim().length === 0 ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0 ||
    normalized.length > AIDEN_REMOTE_AGENT_STEER_MAX_CHARS
  ) {
    throw new Error(
      `${label} instruction must be 1..${AIDEN_REMOTE_AGENT_STEER_MAX_CHARS} non-empty characters.`,
    );
  }
  return { instruction: normalized };
}

export interface AidenRemoteAgentQuestionAnswerRequest {
  reply: string;
}

export function parseAidenRemoteAgentQuestionAnswerRequest(
  value: unknown,
  label = "Agent question answer request",
): AidenRemoteAgentQuestionAnswerRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["reply"], label);
  const reply = value.reply;
  if (
    typeof reply !== "string" ||
    reply.length > AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS ||
    reply.includes("\0")
  ) {
    throw new Error(
      `${label} reply must be 1..${AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters.`,
    );
  }
  const normalized = normalizeSubagentModelText(reply);
  if (
    normalized.trim().length === 0 ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0 ||
    normalized.length > AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS
  ) {
    throw new Error(
      `${label} reply must be 1..${AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters.`,
    );
  }
  return { reply: normalized };
}

export const AIDEN_REMOTE_MESSAGES_WINDOW_METADATA_KEYS = [
  "workspaceId",
  "botId",
  "title",
  "providerId",
  "modelId",
  "thinkingLevel",
  "createdAt",
  "updatedAt",
  "titlePending",
] as const;

/** Revision 73: `GET /chats/{chatId}/runs/current/prompt` response. */
export interface AidenRemoteCurrentRunPromptProjection {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  chatId: string;
  runId: string | null;
  state: AidenRemoteRunState | null;
  approvals: Record<string, unknown>[];
  questions: Record<string, unknown>[];
}

export function parseAidenRemoteCurrentRunPromptProjection(
  value: unknown,
): AidenRemoteCurrentRunPromptProjection {
  if (!isRecord(value)) throw new Error("Current run prompt snapshot must be an object.");
  assertExactKeys(
    value,
    ["protocolVersion", "chatId", "runId", "state", "approvals", "questions"],
    "Current run prompt snapshot",
  );
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Current run prompt snapshot protocolVersion is invalid.");
  }
  const chatId = boundedText(
    value.chatId,
    "Current run prompt chatId",
    AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  );
  const runId =
    value.runId === null
      ? null
      : boundedText(value.runId, "Current run prompt runId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const state =
    value.state === null
      ? null
      : enumMember(value.state, AIDEN_REMOTE_RUN_STATES, "Current run prompt state");
  if ((runId === null) !== (state === null)) {
    throw new Error("Current run prompt runId and state must both be null or both be present.");
  }
  if (!Array.isArray(value.approvals) || !value.approvals.every((item) => isRecord(item))) {
    throw new Error("Current run prompt approvals must be a list of objects.");
  }
  if (!Array.isArray(value.questions) || !value.questions.every((item) => isRecord(item))) {
    throw new Error("Current run prompt questions must be a list of objects.");
  }
  if (runId === null && (value.approvals.length > 0 || value.questions.length > 0)) {
    throw new Error("Current run prompt without an active run must carry no prompts.");
  }
  assertNoForbiddenWireKeys(value, "Current run prompt snapshot");
  return {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    chatId,
    runId,
    state,
    approvals: value.approvals as Record<string, unknown>[],
    questions: value.questions as Record<string, unknown>[],
  };
}
