import { isRecord } from "../../shared/guards.js";
import { assertHostComponentSchema } from "./ajv.js";
import {
  AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES,
  AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES,
  parseAidenRemoteBotUxEntry,
  parseAidenRemoteApprovalCard,
} from "../aiden-remote-bot-ux.js";
import { parseBotPeerId } from "../../../renderer/shared/bot-peers.js";
import { parseAskUserQuestions } from "../../../renderer/shared/ask-user-question.js";
import {
  withoutBotHandoffControls,
  BOT_HANDOFF_URL_MAX_CHARS,
  isBotHandoffOpenUrl,
  BOT_HANDOFF_ACTION_MAX_CHARS,
  BOT_HANDOFF_WHY_MAX_CHARS,
  BOT_HANDOFF_NOTE_MAX_CHARS,
} from "../../../renderer/shared/bot-handoffs.js";
import {
  botPendingAccessRequestOf,
  parseBotAccessChoice,
} from "../../../renderer/shared/bot-access-requests.js";
import { parseBotRoutineSchedule } from "../../../renderer/shared/bot-routine-schedule.js";
import {
  type AidenRemoteBotSessionStateView,
  type AidenRemoteBotSessionEntry,
  type AidenRemoteBotRoutineProposalRespondRequest,
  type AidenRemoteBotRoutineProposalRespondResult,
  type AidenRemoteBotRoutineSuggestionList,
  type AidenRemoteBotRoutineNotificationList,
  type AidenRemoteBotSessionActivity,
  type AidenRemoteBotQueuedMessage,
  type AidenRemoteBotSession,
  type AidenRemoteBotSessionEntriesPage,
  type AidenRemoteBotQueuedWithdrawReceipt,
  type AidenRemoteBotSessionEvent,
  type AidenRemoteBotMessageRequest,
  type AidenRemoteBotQuestion,
  type AidenRemoteBotApproval,
  type AidenRemoteBotQuestionAnswerRequest,
  type AidenRemoteBotQuestionAnswerReceipt,
  type AidenRemoteBotPlan,
  type AidenRemoteBotPlanRespondRequest,
  type AidenRemoteBotPlanRespondReceipt,
  type AidenRemoteBotAccessRequest,
  type AidenRemoteBotAccessAnswerRequest,
  type AidenRemoteBotAccessAnswerReceipt,
  type AidenRemoteBotHandoff,
  type AidenRemoteBotHandoffAnswerRequest,
  type AidenRemoteBotHandoffAnswerReceipt,
  type AidenRemoteBotHandoffOpenOnMacReceipt,
  type AidenRemoteBotMessageReceipt,
  type AidenRemoteBotRoutineSchedule,
  type AidenRemoteBotRoutine,
  type AidenRemoteBotRoutineList,
  type AidenRemoteBotRoutineCreateRequest,
  type AidenRemoteBotRoutineUpdateRequest,
} from "./types.js";
import {
  enumMember,
  requiredBooleanValue,
  hasOwn,
  assertExactKeys,
  boundedText,
  dateTimeValue,
  boundedPluginId,
  boundedBotId,
  boundedIntegerValue,
  planDisplayText,
  boundedRevision,
} from "./primitives.js";
import {
  AIDEN_REMOTE_BOT_SESSION_STATES,
  AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS,
  AIDEN_REMOTE_BOT_SUBMISSION_ID,
  AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
  AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS,
  AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES,
  AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES,
  AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS,
  AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES,
  AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX,
  AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS,
  AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS,
  AIDEN_REMOTE_BOT_ACTIVITY_PHASE,
  AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS,
  AIDEN_REMOTE_BOT_WHEN_BUSY_MODES,
  AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS,
  AIDEN_REMOTE_BOT_QUEUED_MAX,
  AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES,
  AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES,
  AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS,
  AIDEN_REMOTE_BOT_HANDOFF_KINDS,
  AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES,
  AIDEN_REMOTE_BOT_ROUTINE_RESULTS,
  AIDEN_REMOTE_BOT_ROUTINES_MAX,
} from "./revisions.js";
import { parseAidenRemoteBotIssueList, parseAidenRemoteBotSubmissionId } from "./bots.js";
import { parseAidenRemoteQuestionRespondRequest } from "./streams-runs.js";

// --- Contract revision 25 parsers -------------------------------------------

function parseBotSessionStateView(
  value: Record<string, unknown>,
  label: string,
): AidenRemoteBotSessionStateView {
  const state = enumMember(value.state, AIDEN_REMOTE_BOT_SESSION_STATES, `${label} state`);
  const interrupted = requiredBooleanValue(value.interrupted, `${label} interrupted`);
  if (interrupted !== (state === "interrupted")) {
    throw new Error(`${label} interrupted must agree with its state.`);
  }
  if (hasOwn(value, "blocked") && !interrupted) {
    throw new Error(`${label} blocked is only valid while interrupted.`);
  }
  return {
    state,
    interrupted,
    ...(hasOwn(value, "blocked")
      ? {
          blocked: enumMember(
            value.blocked,
            AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS,
            `${label} blocked`,
          ),
        }
      : {}),
  };
}

export function parseAidenRemoteBotSessionStateView(
  value: unknown,
): AidenRemoteBotSessionStateView {
  if (!isRecord(value)) throw new Error("Bot session state must be an object.");
  assertExactKeys(value, ["state", "interrupted", "blocked"], "Bot session state");
  return parseBotSessionStateView(value, "Bot session");
}

const BOT_SESSION_ENTRY_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

export function parseAidenRemoteBotSessionEntry(value: unknown): AidenRemoteBotSessionEntry {
  if (!isRecord(value)) throw new Error("Bot session entry must be an object.");
  if (
    (AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES as readonly unknown[]).includes(value.type) ||
    (AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES as readonly unknown[]).includes(value.type)
  ) {
    return parseAidenRemoteBotUxEntry(value);
  }
  const id = boundedText(value.id, "Bot session entry id", 128);
  if (!BOT_SESSION_ENTRY_ID.test(id)) throw new Error("Bot session entry id is invalid.");
  switch (value.type) {
    case "message": {
      assertExactKeys(
        value,
        ["type", "id", "role", "text", "createdAt", "label", "interrupted", "submissionId"],
        "Bot session message",
      );
      const role = enumMember(
        value.role,
        ["user", "assistant"] as const,
        "Bot session message role",
      );
      if (hasOwn(value, "interrupted") && (value.interrupted !== true || role !== "assistant")) {
        throw new Error("Only an assistant message can be marked interrupted.");
      }
      // A routine's input (it has a label) is never the person's message.
      if (hasOwn(value, "submissionId") && (role !== "user" || hasOwn(value, "label"))) {
        throw new Error("Only the person's message can carry a submissionId.");
      }
      const submissionId = hasOwn(value, "submissionId")
        ? boundedText(value.submissionId, "Bot session message submissionId", 64)
        : undefined;
      if (submissionId !== undefined && !AIDEN_REMOTE_BOT_SUBMISSION_ID.test(submissionId)) {
        throw new Error("Bot session message submissionId is invalid.");
      }
      return {
        type: "message",
        id,
        role,
        text: boundedText(
          value.text,
          "Bot session message text",
          AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
          true,
        ),
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot session message createdAt") }
          : {}),
        ...(hasOwn(value, "label")
          ? { label: boundedText(value.label, "Bot session message label", 120) }
          : {}),
        ...(hasOwn(value, "interrupted") ? { interrupted: true as const } : {}),
        ...(submissionId !== undefined ? { submissionId } : {}),
      };
    }
    case "connect_card":
      assertExactKeys(
        value,
        ["type", "id", "pluginId", "name", "iconId", "reason", "status"],
        "Bot connect card",
      );
      return {
        type: "connect_card",
        id,
        pluginId: boundedPluginId(value.pluginId, "Bot connect card pluginId"),
        name: boundedText(value.name, "Bot connect card name", 120),
        iconId: boundedPluginId(value.iconId, "Bot connect card iconId"),
        reason: boundedText(value.reason, "Bot connect card reason", 280),
        status: enumMember(
          value.status,
          ["pending", "connected", "dismissed"] as const,
          "Bot connect card status",
        ),
      };
    case "notice":
      assertExactKeys(value, ["type", "id", "notice"], "Bot session notice");
      return {
        type: "notice",
        id,
        notice: enumMember(value.notice, ["session_reset"] as const, "Bot session notice"),
      };
    case "failed_turn":
      assertExactKeys(value, ["type", "id", "createdAt", "retryText"], "Bot failed turn");
      return {
        type: "failed_turn",
        id,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot failed turn createdAt") }
          : {}),
        ...(hasOwn(value, "retryText")
          ? {
              retryText: boundedText(
                value.retryText,
                "Bot failed turn retryText",
                AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
              ),
            }
          : {}),
      };
    case "peer": {
      assertExactKeys(
        value,
        [
          "type",
          "id",
          "exchangeId",
          "direction",
          "peerBotId",
          "peerName",
          "messageKind",
          "createdAt",
          "final",
        ],
        "Bot peer entry",
      );
      const messageKind = enumMember(
        value.messageKind,
        ["request", "question", "status", "fyi", "result"] as const,
        "Peer message kind",
      );
      if (hasOwn(value, "final") && (value.final !== true || messageKind !== "result"))
        throw new Error("Only a final peer result may carry the final flag.");
      return {
        type: "peer",
        id,
        exchangeId: parseBotPeerId(value.exchangeId),
        direction: enumMember(value.direction, ["sent", "received"] as const, "Peer direction"),
        peerBotId: parseBotPeerId(value.peerBotId),
        peerName: boundedText(value.peerName, "Peer name", 160),
        messageKind,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Peer entry createdAt") }
          : {}),
        ...(value.final === true ? { final: true as const } : {}),
      };
    }
    case "memory_update":
      assertExactKeys(value, ["type", "id", "createdAt", "text"], "Bot memory update");
      return {
        type: "memory_update",
        id,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot memory update createdAt") }
          : {}),
        ...(hasOwn(value, "text")
          ? {
              text: boundedText(
                value.text,
                "Bot memory update text",
                AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS,
              ),
            }
          : {}),
      };
    case "routine_proposal": {
      assertExactKeys(
        value,
        ["type", "id", "proposalId", "name", "prompt", "label", "status", "routineId", "createdAt"],
        "Bot routine proposal",
      );
      const status = enumMember(
        value.status,
        AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES,
        "Bot routine proposal status",
      );
      if (hasOwn(value, "routineId") && status !== "accepted") {
        throw new Error("Only an accepted routine proposal names its routine.");
      }
      return {
        type: "routine_proposal",
        id,
        proposalId: parseAidenRemoteBotRoutineProposalId(value.proposalId),
        name: boundedText(value.name, "Bot routine proposal name", 120),
        prompt: boundedText(
          value.prompt,
          "Bot routine proposal prompt",
          AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
        ),
        label: boundedText(value.label, "Bot routine proposal label", 120),
        status,
        ...(hasOwn(value, "routineId")
          ? { routineId: boundedText(value.routineId, "Bot routine proposal routineId", 160) }
          : {}),
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot routine proposal createdAt") }
          : {}),
      };
    }
    case "shared_image": {
      assertExactKeys(value, ["type", "id", "name", "mimeType", "size"], "Bot shared image");
      const size = value.size;
      if (
        typeof size !== "number" ||
        !Number.isSafeInteger(size) ||
        size < 1 ||
        size > AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES
      ) {
        throw new Error("Bot shared image size is invalid.");
      }
      return {
        type: "shared_image",
        id,
        name: boundedText(
          value.name,
          "Bot shared image name",
          AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS,
        ),
        mimeType: enumMember(
          value.mimeType,
          AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES,
          "Bot shared image mimeType",
        ),
        size,
      };
    }
    default:
      throw new Error("Bot session entry type is invalid.");
  }
}

const BOT_ROUTINE_PROPOSAL_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u;

/** A proposal id: a lowercase UUID minted by the host. */
export function parseAidenRemoteBotRoutineProposalId(value: unknown): string {
  if (typeof value !== "string" || !BOT_ROUTINE_PROPOSAL_ID.test(value)) {
    throw new Error("Bot routine proposal id is invalid.");
  }
  return value;
}

export function parseAidenRemoteBotRoutineProposalRespondRequest(
  value: unknown,
): AidenRemoteBotRoutineProposalRespondRequest {
  if (!isRecord(value)) throw new Error("Bot routine proposal response must be an object.");
  assertExactKeys(value, ["decision"], "Bot routine proposal response");
  return {
    decision: enumMember(
      value.decision,
      ["accept", "dismiss"] as const,
      "Bot routine proposal decision",
    ),
  };
}

export function parseAidenRemoteBotRoutineProposalRespondResult(
  value: unknown,
): AidenRemoteBotRoutineProposalRespondResult {
  if (!isRecord(value)) throw new Error("Bot routine proposal result must be an object.");
  assertExactKeys(value, ["status", "routineId"], "Bot routine proposal result");
  const status = enumMember(
    value.status,
    ["accepted", "dismissed"] as const,
    "Bot routine proposal result status",
  );
  if (hasOwn(value, "routineId") !== (status === "accepted")) {
    throw new Error("An accepted routine proposal, and only one, names its routine.");
  }
  return {
    status,
    ...(hasOwn(value, "routineId")
      ? { routineId: boundedText(value.routineId, "Bot routine proposal routineId", 160) }
      : {}),
  };
}

export function parseAidenRemoteBotRoutineSuggestionList(
  value: unknown,
): AidenRemoteBotRoutineSuggestionList {
  if (!isRecord(value)) throw new Error("Bot routine suggestions must be an object.");
  assertExactKeys(value, ["suggestions"], "Bot routine suggestions");
  if (!Array.isArray(value.suggestions) || value.suggestions.length > 8) {
    throw new Error("Bot routine suggestions must contain at most 8 items.");
  }
  return {
    suggestions: value.suggestions.map((suggestion) => {
      if (!isRecord(suggestion)) throw new Error("Bot routine suggestion must be an object.");
      assertExactKeys(
        suggestion,
        ["id", "name", "prompt", "schedule", "label"],
        "Bot routine suggestion",
      );
      return {
        id: enumMember(suggestion.id, ["daily-check-in"] as const, "Bot routine suggestion id"),
        name: boundedText(suggestion.name, "Bot routine suggestion name", 120),
        prompt: boundedText(suggestion.prompt, "Bot routine suggestion prompt", 32_000),
        schedule: parseAidenRemoteBotRoutineSchedule(suggestion.schedule),
        label: boundedText(suggestion.label, "Bot routine suggestion label", 120),
      };
    }),
  };
}

export function parseAidenRemoteBotRoutineNotificationList(
  value: unknown,
): AidenRemoteBotRoutineNotificationList {
  if (!isRecord(value)) throw new Error("Bot routine notifications must be an object.");
  assertExactKeys(value, ["notifications", "now"], "Bot routine notifications");
  if (
    !Array.isArray(value.notifications) ||
    value.notifications.length > AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX
  ) {
    throw new Error(
      `Bot routine notifications must contain at most ${AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX} items.`,
    );
  }
  const notifications = value.notifications.map((notification) => {
    if (!isRecord(notification)) throw new Error("Bot routine notification must be an object.");
    assertExactKeys(
      notification,
      [
        "id",
        "kind",
        "botId",
        "botName",
        "routineId",
        "routineName",
        "status",
        "finishedAt",
        "preview",
      ],
      "Bot routine notification",
    );
    const kind = hasOwn(notification, "kind")
      ? enumMember(
          notification.kind,
          AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS,
          "Bot notification kind",
        )
      : "routine";
    // A routine result says which routine ran and how it ended; an issue card
    // carries neither, and its `routineName` is the card's own title.
    if (kind === "issue" || kind === "peer" || kind === "message") {
      if (hasOwn(notification, "routineId") || hasOwn(notification, "status")) {
        throw new Error(
          "Bot issue, peer and message notifications must not carry routineId or status.",
        );
      }
    } else if (!hasOwn(notification, "routineId") || !hasOwn(notification, "status")) {
      throw new Error("Bot routine notification must carry routineId and status.");
    }
    return {
      id: boundedText(notification.id, "Bot routine notification id", 160),
      ...(hasOwn(notification, "kind") ? { kind } : {}),
      botId: boundedBotId(notification.botId, "Bot routine notification botId"),
      botName: boundedText(notification.botName, "Bot routine notification botName", 80),
      ...(hasOwn(notification, "routineId")
        ? {
            routineId: boundedText(
              notification.routineId,
              "Bot routine notification routineId",
              160,
            ),
          }
        : {}),
      routineName: boundedText(
        notification.routineName,
        "Bot routine notification routineName",
        120,
      ),
      ...(hasOwn(notification, "status")
        ? {
            status: enumMember(
              notification.status,
              ["succeeded", "failed"] as const,
              "Bot routine notification status",
            ),
          }
        : {}),
      finishedAt: dateTimeValue(notification.finishedAt, "Bot routine notification finishedAt"),
      preview: boundedText(
        notification.preview,
        "Bot routine notification preview",
        AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS,
      ),
    };
  });
  if (new Set(notifications.map((notification) => notification.id)).size !== notifications.length) {
    throw new Error("Bot routine notification ids must be unique.");
  }
  return { notifications, now: dateTimeValue(value.now, "Bot routine notifications now") };
}

function boundedEpoch(value: unknown, label: string): string {
  const epoch = boundedText(value, label, 64);
  if (!/^[A-Za-z0-9_-]+$/u.test(epoch)) throw new Error(`${label} is invalid.`);
  return epoch;
}

/** The §11 allow-list: phase, app and startedAt, and nothing from the step. */
export function parseAidenRemoteBotSessionActivity(value: unknown): AidenRemoteBotSessionActivity {
  if (!isRecord(value)) throw new Error("Bot session activity must be an object.");
  assertExactKeys(value, ["phase", "app", "startedAt"], "Bot session activity");
  const phase = boundedText(value.phase, "Bot session activity phase", 32);
  if (!AIDEN_REMOTE_BOT_ACTIVITY_PHASE.test(phase))
    throw new Error("Bot session activity phase is invalid.");
  return {
    phase,
    ...(hasOwn(value, "app")
      ? {
          app: boundedText(
            value.app,
            "Bot session activity app",
            AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS,
          ),
        }
      : {}),
    startedAt: boundedIntegerValue(
      value.startedAt,
      "Bot session activity startedAt",
      0,
      Number.MAX_SAFE_INTEGER,
    ),
  };
}

export function parseAidenRemoteBotQueuedMessage(value: unknown): AidenRemoteBotQueuedMessage {
  if (!isRecord(value)) throw new Error("Bot queued message must be an object.");
  assertExactKeys(value, ["submissionId", "mode", "text"], "Bot queued message");
  const submissionId = boundedText(value.submissionId, "Bot queued message submissionId", 64);
  if (!AIDEN_REMOTE_BOT_SUBMISSION_ID.test(submissionId))
    throw new Error("Bot queued message submissionId is invalid.");
  return {
    submissionId,
    mode: enumMember(value.mode, AIDEN_REMOTE_BOT_WHEN_BUSY_MODES, "Bot queued message mode"),
    text: boundedText(value.text, "Bot queued message text", AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS),
  };
}

export function parseAidenRemoteBotQueuedList(value: unknown): AidenRemoteBotQueuedMessage[] {
  if (!Array.isArray(value)) throw new Error("Bot queued messages must be an array.");
  if (value.length > AIDEN_REMOTE_BOT_QUEUED_MAX) {
    throw new Error(
      `Bot queued messages must contain at most ${AIDEN_REMOTE_BOT_QUEUED_MAX} items.`,
    );
  }
  const queued = value.map(parseAidenRemoteBotQueuedMessage);
  if (new Set(queued.map((message) => message.submissionId)).size !== queued.length) {
    throw new Error("Bot queued message ids must be unique.");
  }
  return queued;
}

export function parseAidenRemoteBotSession(value: unknown): AidenRemoteBotSession {
  if (!isRecord(value)) throw new Error("Bot session must be an object.");
  assertExactKeys(
    value,
    [
      "botId",
      "epoch",
      "seq",
      "state",
      "interrupted",
      "blocked",
      "partial",
      "entries",
      "hasOlder",
      "question",
      "approval",
      "activity",
      "queued",
      "handoff",
      "issues",
      "accessRequest",
      "plan",
    ],
    "Bot session",
  );
  if (!hasOwn(value, "question")) throw new Error("Bot session question is required.");
  if (!hasOwn(value, "approval")) throw new Error("Bot session approval is required.");
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
  ) {
    throw new Error(
      `Bot session entries must contain at most ${AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map(parseAidenRemoteBotSessionEntry);
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error("Bot session entry ids must be unique.");
  }
  return {
    botId: boundedBotId(value.botId, "Bot session botId"),
    epoch: boundedEpoch(value.epoch, "Bot session epoch"),
    seq: boundedIntegerValue(value.seq, "Bot session seq", 0, Number.MAX_SAFE_INTEGER),
    ...parseBotSessionStateView(value, "Bot session"),
    ...(hasOwn(value, "partial")
      ? {
          partial: boundedText(
            value.partial,
            "Bot session partial",
            AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
            true,
          ),
        }
      : {}),
    entries,
    hasOlder: requiredBooleanValue(value.hasOlder, "Bot session hasOlder"),
    question: value.question === null ? null : parseAidenRemoteBotQuestion(value.question),
    approval: value.approval === null ? null : parseAidenRemoteBotApproval(value.approval),
    ...(hasOwn(value, "activity")
      ? {
          activity:
            value.activity === null ? null : parseAidenRemoteBotSessionActivity(value.activity),
        }
      : {}),
    ...(hasOwn(value, "queued") ? { queued: parseAidenRemoteBotQueuedList(value.queued) } : {}),
    ...(hasOwn(value, "handoff")
      ? { handoff: value.handoff === null ? null : parseAidenRemoteBotHandoff(value.handoff) }
      : {}),
    ...(hasOwn(value, "issues") ? { issues: parseAidenRemoteBotIssueList(value.issues) } : {}),
    ...(hasOwn(value, "plan")
      ? { plan: value.plan === null ? null : parseAidenRemoteBotPlan(value.plan) }
      : {}),
    ...(hasOwn(value, "accessRequest")
      ? {
          accessRequest:
            value.accessRequest === null
              ? null
              : parseAidenRemoteBotAccessRequest(value.accessRequest),
        }
      : {}),
  };
}

export function parseAidenRemoteBotSessionEntriesPage(
  value: unknown,
): AidenRemoteBotSessionEntriesPage {
  if (!isRecord(value)) throw new Error("Bot session page must be an object.");
  assertExactKeys(value, ["botId", "epoch", "entries", "hasOlder"], "Bot session page");
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
  ) {
    throw new Error(
      `Bot session page entries must contain at most ${AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map(parseAidenRemoteBotSessionEntry);
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error("Bot session page entry ids must be unique.");
  }
  return {
    botId: boundedBotId(value.botId, "Bot session page botId"),
    epoch: boundedEpoch(value.epoch, "Bot session page epoch"),
    entries,
    hasOlder: requiredBooleanValue(value.hasOlder, "Bot session page hasOlder"),
  };
}

/** The `before` cursor of a session page: an entry id the device already holds. */
export function parseAidenRemoteBotSessionEntryId(value: unknown): string {
  const id = boundedText(value, "Bot session entry id", 128);
  if (!BOT_SESSION_ENTRY_ID.test(id)) throw new Error("Bot session entry id is invalid.");
  return id;
}

export function parseAidenRemoteBotQueuedWithdrawReceipt(
  value: unknown,
): AidenRemoteBotQueuedWithdrawReceipt {
  if (!isRecord(value)) throw new Error("Bot queued withdraw receipt must be an object.");
  assertExactKeys(value, ["submissionId", "outcome"], "Bot queued withdraw receipt");
  return {
    submissionId: parseAidenRemoteBotSubmissionId(value.submissionId),
    outcome: enumMember(
      value.outcome,
      AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES,
      "Bot queued withdraw outcome",
    ),
  };
}

export function parseAidenRemoteBotSessionEvent(value: unknown): AidenRemoteBotSessionEvent {
  if (!isRecord(value)) throw new Error("Bot session event must be an object.");
  assertExactKeys(
    value,
    ["protocolVersion", "botId", "epoch", "seq", "type", "payload"],
    "Bot session event",
  );
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Bot session event protocolVersion must be 1.");
  }
  const base = {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    botId: boundedBotId(value.botId, "Bot session event botId"),
    epoch: boundedEpoch(value.epoch, "Bot session event epoch"),
    seq: boundedIntegerValue(value.seq, "Bot session event seq", 0, Number.MAX_SAFE_INTEGER),
  };
  const payload = value.payload;
  if (!isRecord(payload)) throw new Error("Bot session event payload must be an object.");
  const type = enumMember(
    value.type,
    AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES,
    "Bot session event type",
  );
  switch (type) {
    case "snapshot": {
      assertExactKeys(payload, ["session"], "Bot session snapshot event");
      const session = parseAidenRemoteBotSession(payload.session);
      if (
        session.botId !== base.botId ||
        session.epoch !== base.epoch ||
        session.seq !== base.seq
      ) {
        throw new Error("Bot session snapshot event must match its session.");
      }
      return { ...base, type, payload: { session } };
    }
    case "partial":
      assertExactKeys(payload, ["text"], "Bot session partial event");
      return {
        ...base,
        type,
        payload: {
          text: boundedText(
            payload.text,
            "Bot session partial",
            AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
            true,
          ),
        },
      };
    case "entry":
      assertExactKeys(payload, ["entry"], "Bot session entry event");
      return { ...base, type, payload: { entry: parseAidenRemoteBotSessionEntry(payload.entry) } };
    case "state":
      return { ...base, type, payload: parseAidenRemoteBotSessionStateView(payload) };
    case "question":
      assertExactKeys(payload, ["question"], "Bot session question event");
      return {
        ...base,
        type,
        payload: {
          question:
            payload.question === null ? null : parseAidenRemoteBotQuestion(payload.question),
        },
      };
    case "approval":
      assertExactKeys(payload, ["approval"], "Bot session approval event");
      return {
        ...base,
        type,
        payload: {
          approval:
            payload.approval === null ? null : parseAidenRemoteBotApproval(payload.approval),
        },
      };
    case "activity":
      assertExactKeys(payload, ["activity"], "Bot session activity event");
      if (!hasOwn(payload, "activity"))
        throw new Error("Bot session activity event activity is required.");
      return {
        ...base,
        type,
        payload: {
          activity:
            payload.activity === null ? null : parseAidenRemoteBotSessionActivity(payload.activity),
        },
      };
    case "queued":
      assertExactKeys(payload, ["queued"], "Bot session queued event");
      return { ...base, type, payload: { queued: parseAidenRemoteBotQueuedList(payload.queued) } };
    case "plan":
      assertExactKeys(payload, ["plan"], "Bot plan event");
      if (!hasOwn(payload, "plan")) throw new Error("Bot plan event plan is required.");
      return {
        ...base,
        type: "plan",
        payload: { plan: payload.plan === null ? null : parseAidenRemoteBotPlan(payload.plan) },
      };
    case "access_request":
      assertExactKeys(payload, ["accessRequest"], "Bot access request event");
      if (!hasOwn(payload, "accessRequest"))
        throw new Error("Bot access request event accessRequest is required.");
      return {
        ...base,
        type: "access_request",
        payload: {
          accessRequest:
            payload.accessRequest === null
              ? null
              : parseAidenRemoteBotAccessRequest(payload.accessRequest),
        },
      };
    case "handoff":
      assertExactKeys(payload, ["handoff"], "Bot session handoff event");
      if (!hasOwn(payload, "handoff"))
        throw new Error("Bot session handoff event handoff is required.");
      return {
        ...base,
        type,
        payload: {
          handoff: payload.handoff === null ? null : parseAidenRemoteBotHandoff(payload.handoff),
        },
      };
    case "issues":
      assertExactKeys(payload, ["issues"], "Bot session issues event");
      return { ...base, type, payload: { issues: parseAidenRemoteBotIssueList(payload.issues) } };
    case "closed":
      assertExactKeys(payload, [], "Bot session closed event");
      return { ...base, type, payload: {} };
  }
}

const BOT_ATTACHMENT_ID = /^att_[A-Za-z0-9_-]{43}$/u;

export function parseAidenRemoteBotMessageRequest(
  value: unknown,
  options: { allowWhenBusy?: boolean; allowAttachments?: boolean } = {},
): AidenRemoteBotMessageRequest {
  if (!isRecord(value)) throw new Error("Bot message request must be an object.");
  assertExactKeys(
    value,
    [
      "text",
      ...(options.allowWhenBusy === true ? ["whenBusy"] : []),
      ...(options.allowAttachments === true ? ["attachmentIds"] : []),
    ],
    "Bot message request",
  );
  const attachmentIds = hasOwn(value, "attachmentIds")
    ? parseBotAttachmentIds(value.attachmentIds)
    : undefined;
  // With attachments the words are optional, as in a workspace chat.
  const text = boundedText(
    value.text,
    "Bot message text",
    AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS,
    attachmentIds !== undefined,
  );
  if (attachmentIds === undefined && text.trim().length === 0)
    throw new Error("Bot message text must not be blank.");
  return {
    text,
    ...(hasOwn(value, "whenBusy")
      ? {
          whenBusy: enumMember(
            value.whenBusy,
            AIDEN_REMOTE_BOT_WHEN_BUSY_MODES,
            "Bot message whenBusy",
          ),
        }
      : {}),
    ...(attachmentIds ? { attachmentIds } : {}),
  };
}

function parseBotAttachmentIds(value: unknown): string[] {
  if (
    !Array.isArray(value) ||
    value.length === 0 ||
    value.length > AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS
  ) {
    throw new Error(
      `Bot message attachmentIds must list 1–${AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS} references.`,
    );
  }
  const seen = new Set<string>();
  for (const id of value) {
    if (typeof id !== "string" || !BOT_ATTACHMENT_ID.test(id) || seen.has(id)) {
      throw new Error("Bot message attachmentIds are invalid.");
    }
    seen.add(id);
  }
  return [...seen];
}

const BOT_QUESTION_WAIT_ID = /^[A-Za-z0-9-]{1,64}$/u;

function parseBotQuestionWaitId(value: unknown, label: string): string {
  const waitId = boundedText(value, label, 64);
  if (!BOT_QUESTION_WAIT_ID.test(waitId)) throw new Error(`${label} is invalid.`);
  return waitId;
}

/** A Bot's waiting question. `null` in a session means nothing is waiting. */
export function parseAidenRemoteBotQuestion(value: unknown): AidenRemoteBotQuestion {
  if (!isRecord(value)) throw new Error("Bot question must be an object.");
  assertExactKeys(value, ["waitId", "toolCallId", "questions"], "Bot question");
  const questions = parseAskUserQuestions(value.questions);
  if (!questions) throw new Error("Bot question questions are invalid.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot question waitId"),
    toolCallId: boundedText(value.toolCallId, "Bot question toolCallId", 128),
    questions,
  };
}

/** A tool approval a Bot is waiting on. `null` in a session means nothing is waiting. */
function parseBotApprovalCount(value: unknown): number {
  if (!Number.isInteger(value) || (value as number) < 3 || (value as number) > 20)
    throw new Error("Bot approval count must be an integer from 3 to 20.");
  return value as number;
}

export function parseAidenRemoteBotApproval(value: unknown): AidenRemoteBotApproval {
  if (!isRecord(value)) throw new Error("Bot approval must be an object.");
  assertExactKeys(
    value,
    ["waitId", "toolCallId", "toolName", "summary", "canAllow", "alwaysCount", "card"],
    "Bot approval",
  );
  if (hasOwn(value, "alwaysCount") && value.canAllow !== true)
    throw new Error("This Bot approval cannot offer Always.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot approval waitId"),
    toolCallId: boundedText(value.toolCallId, "Bot approval toolCallId", 128),
    toolName: boundedText(value.toolName, "Bot approval toolName", 120),
    summary: boundedText(value.summary, "Bot approval summary", 2_000),
    canAllow: requiredBooleanValue(value.canAllow, "Bot approval canAllow"),
    ...(hasOwn(value, "alwaysCount")
      ? { alwaysCount: parseBotApprovalCount(value.alwaysCount) }
      : {}),
    ...(hasOwn(value, "card") ? { card: parseAidenRemoteApprovalCard(value.card) } : {}),
  };
}

/** Structural only; answers are checked against the waiting question when it settles. */
export function parseAidenRemoteBotQuestionAnswerRequest(
  value: unknown,
): AidenRemoteBotQuestionAnswerRequest {
  return parseAidenRemoteQuestionRespondRequest(value);
}

export function parseAidenRemoteBotQuestionAnswerReceipt(
  value: unknown,
): AidenRemoteBotQuestionAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot question answer receipt must be an object.");
  assertExactKeys(value, ["waitId"], "Bot question answer receipt");
  return { waitId: parseBotQuestionWaitId(value.waitId, "Bot question answer receipt waitId") };
}

/** A wait id in a hand-off route or payload (the same grammar as a question's). */
export function parseAidenRemoteBotPlanId(value: unknown): string {
  const id = boundedText(value, "Bot plan id", 64);
  if (!/^[A-Za-z0-9-]{1,64}$/u.test(id)) throw new Error("Bot plan id is invalid.");
  return id;
}

export function parseAidenRemoteBotPlan(value: unknown): AidenRemoteBotPlan {
  if (!isRecord(value)) throw new Error("Bot plan must be an object.");
  assertExactKeys(
    value,
    ["planId", "status", "title", "why", "steps", "items", "expiresAt", "from"],
    "Bot plan",
  );
  const status = value.status;
  if (
    status !== "pending" &&
    status !== "active" &&
    status !== "finished" &&
    status !== "stopped" &&
    status !== "expired"
  )
    throw new Error("Bot plan status is invalid.");
  if (
    !Array.isArray(value.steps) ||
    value.steps.length < 1 ||
    value.steps.length > 10 ||
    !Array.isArray(value.items) ||
    value.items.length < 1 ||
    value.items.length > 8
  )
    throw new Error("Bot plan lists are invalid.");
  const steps = value.steps.map((step): AidenRemoteBotPlan["steps"][number] => {
    if (!isRecord(step)) throw new Error("Bot plan step is invalid.");
    assertExactKeys(step, ["text", "status"], "Bot plan step");
    if (step.status !== "pending" && step.status !== "done" && step.status !== "skipped")
      throw new Error("Bot plan step status is invalid.");
    return { text: planDisplayText(step.text, 200), status: step.status };
  });
  const items = value.items.map((item): AidenRemoteBotPlan["items"][number] => {
    if (!isRecord(item)) throw new Error("Bot plan item is invalid.");
    assertExactKeys(item, ["line", "details", "used", "max"], "Bot plan item");
    if (!Array.isArray(item.details) || item.details.length > 6)
      throw new Error("Bot plan details are invalid.");
    const counted = hasOwn(item, "used") || hasOwn(item, "max");
    if (
      counted &&
      (!Number.isInteger(item.used) ||
        !Number.isInteger(item.max) ||
        (item.used as number) < 0 ||
        (item.max as number) < 1 ||
        (item.max as number) > 25 ||
        (item.used as number) > (item.max as number))
    )
      throw new Error("Bot plan counts are invalid.");
    return {
      line: planDisplayText(item.line, 120),
      details: item.details.map((detail) => planDisplayText(detail, 160)),
      ...(counted ? { used: item.used as number, max: item.max as number } : {}),
    };
  });
  return {
    planId: parseAidenRemoteBotPlanId(value.planId),
    status,
    title: planDisplayText(value.title, 80),
    why: planDisplayText(value.why, 300),
    steps,
    items,
    ...(hasOwn(value, "expiresAt")
      ? { expiresAt: dateTimeValue(value.expiresAt, "Bot plan expiry") }
      : {}),
    ...(hasOwn(value, "from") ? { from: planDisplayText(value.from, 120) } : {}),
  };
}

export function parseAidenRemoteBotPlanRespondRequest(
  value: unknown,
): AidenRemoteBotPlanRespondRequest {
  const parsed = assertHostComponentSchema<AidenRemoteBotPlanRespondRequest>(
    "BotPlanRespondRequest",
    value,
    "Bot plan response",
  );
  return { decision: parsed.decision };
}

export function parseAidenRemoteBotPlanRespondReceipt(
  value: unknown,
): AidenRemoteBotPlanRespondReceipt {
  const parsed = assertHostComponentSchema<AidenRemoteBotPlanRespondReceipt>(
    "BotPlanRespondReceipt",
    value,
    "Bot plan receipt",
  );
  return { planId: parseAidenRemoteBotPlanId(parsed.planId), status: parsed.status };
}

export function parseAidenRemoteBotAccessRequest(value: unknown): AidenRemoteBotAccessRequest {
  if (!isRecord(value)) throw new Error("Bot access request must be an object.");
  assertExactKeys(
    value,
    ["waitId", "target", "label", "place", "why", "choices", "approvalCount"],
    "Bot access request",
  );
  if (hasOwn(value, "approvalCount")) {
    parseBotApprovalCount(value.approvalCount);
    if (
      value.target !== "folder" ||
      !Array.isArray(value.choices) ||
      !value.choices.includes("always")
    )
      throw new Error("This folder cannot offer an approval count.");
  }
  // The shared parser enforces target-specific fields and the exact offered choice order.
  for (const [key, max] of [
    ["label", 120],
    ["why", 400],
    ["place", 512],
  ] as const) {
    if (key === "place" && !hasOwn(value, key)) continue;
    const text = boundedText(value[key], `Bot access ${key}`, max);
    if (!text.trim() || withoutBotHandoffControls(text) !== text)
      throw new Error(`Bot access ${key} is invalid.`);
  }
  const card = botPendingAccessRequestOf({ ...value, botId: "remote", toolCallId: "remote" });
  if (
    !card ||
    (value.place !== undefined &&
      !(
        typeof value.place === "string" &&
        (value.place.startsWith("~/") || value.place.startsWith("/"))
      ))
  )
    throw new Error("Bot access request is invalid.");
  return {
    waitId: card.waitId,
    target: card.target,
    label: card.label,
    why: card.why,
    choices: [...card.choices],
    ...(card.place === undefined ? {} : { place: card.place }),
    ...(hasOwn(value, "approvalCount")
      ? { approvalCount: parseBotApprovalCount(value.approvalCount) }
      : {}),
  };
}

export function parseAidenRemoteBotAccessAnswerRequest(
  value: unknown,
): AidenRemoteBotAccessAnswerRequest {
  if (!isRecord(value)) throw new Error("Bot access answer must be an object.");
  assertExactKeys(value, ["choice"], "Bot access answer");
  const choice = parseBotAccessChoice(value.choice);
  if (!choice) throw new Error("Bot access choice is invalid.");
  return { choice };
}

export function parseAidenRemoteBotAccessAnswerReceipt(
  value: unknown,
): AidenRemoteBotAccessAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot access receipt must be an object.");
  assertExactKeys(value, ["answered", "savedForFuture"], "Bot access receipt");
  if (value.answered !== true) throw new Error("Bot access receipt must be answered.");
  if (hasOwn(value, "savedForFuture") && value.savedForFuture !== true)
    throw new Error("Bot access receipt savedForFuture must be true when present.");
  return { answered: true, ...(value.savedForFuture === true ? { savedForFuture: true } : {}) };
}

export function parseAidenRemoteBotHandoffWaitId(
  value: unknown,
  label = "Bot hand-off waitId",
): string {
  return parseBotQuestionWaitId(value, label);
}

/** Revision 37: the hand-off a Bot waits on. `null` in a session means nothing is waiting. */
export function parseAidenRemoteBotHandoff(value: unknown): AidenRemoteBotHandoff {
  if (!isRecord(value)) throw new Error("Bot hand-off must be an object.");
  assertExactKeys(
    value,
    ["waitId", "kind", "action", "why", "open", "takesNote", "onMac"],
    "Bot hand-off",
  );
  if (hasOwn(value, "takesNote") && value.takesNote !== false)
    throw new Error("Bot hand-off takesNote must be false when present.");
  if (hasOwn(value, "onMac") && value.onMac !== true)
    throw new Error("Bot hand-off onMac must be true when present.");
  if (hasOwn(value, "onMac") && (value.kind !== "action" || hasOwn(value, "open"))) {
    throw new Error("Bot hand-off onMac is only for an action card without open.");
  }
  let open: { url: string } | undefined;
  if (hasOwn(value, "open")) {
    if (!isRecord(value.open)) throw new Error("Bot hand-off open must be an object.");
    assertExactKeys(value.open, ["url"], "Bot hand-off open");
    const url = boundedText(value.open.url, "Bot hand-off open url", BOT_HANDOFF_URL_MAX_CHARS);
    if (!isBotHandoffOpenUrl(url)) throw new Error("Bot hand-off open url must be an https URL.");
    open = { url };
  }
  const action = boundedText(value.action, "Bot hand-off action", BOT_HANDOFF_ACTION_MAX_CHARS);
  if (action.trim().length === 0) throw new Error("Bot hand-off action must not be blank.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off waitId"),
    kind: enumMember(value.kind, AIDEN_REMOTE_BOT_HANDOFF_KINDS, "Bot hand-off kind"),
    action,
    ...(hasOwn(value, "why")
      ? { why: boundedText(value.why, "Bot hand-off why", BOT_HANDOFF_WHY_MAX_CHARS) }
      : {}),
    ...(open ? { open } : {}),
    ...(hasOwn(value, "takesNote") ? { takesNote: false as const } : {}),
    ...(hasOwn(value, "onMac") ? { onMac: true as const } : {}),
  };
}

/** `{ outcome, note? }` with known outcomes; a note is non-blank and at most 4,000 characters. */
export function parseAidenRemoteBotHandoffAnswerRequest(
  value: unknown,
): AidenRemoteBotHandoffAnswerRequest {
  if (!isRecord(value)) throw new Error("Bot hand-off answer must be an object.");
  assertExactKeys(value, ["outcome", "note"], "Bot hand-off answer");
  const outcome = enumMember(
    value.outcome,
    AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES,
    "Bot hand-off answer outcome",
  );
  if (!hasOwn(value, "note")) return { outcome };
  const note = boundedText(value.note, "Bot hand-off answer note", BOT_HANDOFF_NOTE_MAX_CHARS);
  if (note.trim().length === 0) throw new Error("Bot hand-off answer note must not be blank.");
  return { outcome, note };
}

export function parseAidenRemoteBotHandoffAnswerReceipt(
  value: unknown,
): AidenRemoteBotHandoffAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot hand-off answer receipt must be an object.");
  assertExactKeys(value, ["waitId"], "Bot hand-off answer receipt");
  return { waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off answer receipt waitId") };
}

export function parseAidenRemoteBotHandoffOpenOnMacReceipt(
  value: unknown,
): AidenRemoteBotHandoffOpenOnMacReceipt {
  if (!isRecord(value)) throw new Error("Bot hand-off open-on-Mac receipt must be an object.");
  assertExactKeys(value, ["waitId", "opened"], "Bot hand-off open-on-Mac receipt");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off open-on-Mac receipt waitId"),
    opened: requiredBooleanValue(value.opened, "Bot hand-off open-on-Mac receipt opened"),
  };
}

export function parseAidenRemoteBotMessageReceipt(value: unknown): AidenRemoteBotMessageReceipt {
  if (!isRecord(value)) throw new Error("Bot message receipt must be an object.");
  assertExactKeys(
    value,
    ["submissionId", "deduped", "state", "interrupted", "blocked"],
    "Bot message receipt",
  );
  return {
    submissionId: boundedText(value.submissionId, "Bot message submissionId", 64),
    deduped: requiredBooleanValue(value.deduped, "Bot message deduped"),
    ...parseBotSessionStateView(value, "Bot message receipt"),
  };
}

export function parseAidenRemoteEmptyRequest(value: unknown, label: string): Record<string, never> {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, [], label);
  return {};
}

export function parseAidenRemoteBotRoutineSchedule(value: unknown): AidenRemoteBotRoutineSchedule {
  return parseBotRoutineSchedule(value);
}

function routineTimezone(value: unknown, label: string): string {
  const zone = boundedText(value, label, 120);
  if (zone.trim() !== zone) throw new Error(`${label} is invalid.`);
  return zone;
}

export function parseAidenRemoteBotRoutine(value: unknown): AidenRemoteBotRoutine {
  if (!isRecord(value)) throw new Error("Bot routine must be an object.");
  assertExactKeys(
    value,
    [
      "id",
      "botId",
      "name",
      "message",
      "schedule",
      "timezone",
      "label",
      "enabled",
      "nextRunAt",
      "lastRunAt",
      "lastResult",
      "lastError",
      "updatedAt",
      "revision",
    ],
    "Bot routine",
  );
  if (!hasOwn(value, "schedule")) throw new Error("Bot routine schedule is required.");
  const id = boundedText(value.id, "Bot routine id", 160);
  if (!/^[A-Za-z0-9._:-]+$/u.test(id)) throw new Error("Bot routine id is invalid.");
  return {
    id,
    botId: boundedBotId(value.botId, "Bot routine botId"),
    name: boundedText(value.name, "Bot routine name", 120),
    message: boundedText(value.message, "Bot routine message", 32_768, true),
    schedule: value.schedule === null ? null : parseBotRoutineSchedule(value.schedule),
    timezone: routineTimezone(value.timezone, "Bot routine timezone"),
    label: boundedText(value.label, "Bot routine label", 200),
    enabled: requiredBooleanValue(value.enabled, "Bot routine enabled"),
    ...(hasOwn(value, "nextRunAt")
      ? { nextRunAt: dateTimeValue(value.nextRunAt, "Bot routine nextRunAt") }
      : {}),
    ...(hasOwn(value, "lastRunAt")
      ? { lastRunAt: dateTimeValue(value.lastRunAt, "Bot routine lastRunAt") }
      : {}),
    ...(hasOwn(value, "lastResult")
      ? {
          lastResult: enumMember(
            value.lastResult,
            AIDEN_REMOTE_BOT_ROUTINE_RESULTS,
            "Bot routine lastResult",
          ),
        }
      : {}),
    ...(hasOwn(value, "lastError")
      ? { lastError: boundedText(value.lastError, "Bot routine lastError", 500) }
      : {}),
    updatedAt: dateTimeValue(value.updatedAt, "Bot routine updatedAt"),
    revision: boundedRevision(value.revision, "Bot routine revision"),
  };
}

export function parseAidenRemoteBotRoutineList(value: unknown): AidenRemoteBotRoutineList {
  if (!isRecord(value)) throw new Error("Bot routine list must be an object.");
  assertExactKeys(value, ["routines"], "Bot routine list");
  if (!Array.isArray(value.routines) || value.routines.length > AIDEN_REMOTE_BOT_ROUTINES_MAX) {
    throw new Error(
      `Bot routine list must contain at most ${AIDEN_REMOTE_BOT_ROUTINES_MAX} routines.`,
    );
  }
  const routines = value.routines.map(parseAidenRemoteBotRoutine);
  if (new Set(routines.map((routine) => routine.id)).size !== routines.length) {
    throw new Error("Bot routine ids must be unique.");
  }
  return { routines };
}

export function parseAidenRemoteBotRoutineCreateRequest(
  value: unknown,
): AidenRemoteBotRoutineCreateRequest {
  if (!isRecord(value)) throw new Error("Bot routine create request must be an object.");
  assertExactKeys(value, ["name", "schedule", "message", "timezone"], "Bot routine create request");
  const message = boundedText(value.message, "Bot routine message", 32_768);
  const name = boundedText(value.name, "Bot routine name", 120);
  if (!name.trim() || !message.trim())
    throw new Error("Bot routine name and message must not be blank.");
  return {
    name,
    schedule: parseBotRoutineSchedule(value.schedule),
    message,
    ...(hasOwn(value, "timezone")
      ? { timezone: routineTimezone(value.timezone, "Bot routine timezone") }
      : {}),
  };
}

export function parseAidenRemoteBotRoutineUpdateRequest(
  value: unknown,
): AidenRemoteBotRoutineUpdateRequest {
  if (!isRecord(value)) throw new Error("Bot routine update request must be an object.");
  assertExactKeys(
    value,
    ["name", "schedule", "message", "timezone", "enabled"],
    "Bot routine update request",
  );
  if (Object.keys(value).length === 0)
    throw new Error("Bot routine update must change at least one field.");
  const name = hasOwn(value, "name") ? boundedText(value.name, "Bot routine name", 120) : undefined;
  const message = hasOwn(value, "message")
    ? boundedText(value.message, "Bot routine message", 32_768)
    : undefined;
  if ((name !== undefined && !name.trim()) || (message !== undefined && !message.trim())) {
    throw new Error("Bot routine name and message must not be blank.");
  }
  return {
    ...(name !== undefined ? { name } : {}),
    ...(hasOwn(value, "schedule") ? { schedule: parseBotRoutineSchedule(value.schedule) } : {}),
    ...(message !== undefined ? { message } : {}),
    ...(hasOwn(value, "timezone")
      ? { timezone: routineTimezone(value.timezone, "Bot routine timezone") }
      : {}),
    ...(hasOwn(value, "enabled")
      ? { enabled: requiredBooleanValue(value.enabled, "Bot routine enabled") }
      : {}),
  };
}
