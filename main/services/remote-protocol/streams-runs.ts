import { isRecord } from "../../shared/guards.js";
import {
  parseAskUserQuestions,
  ASK_USER_MAX_CUSTOM_ANSWER_LENGTH,
  ASK_USER_MAX_LABEL_LENGTH,
  ASK_USER_MAX_OPTIONS,
  ASK_USER_MAX_QUESTIONS,
} from "../../../renderer/shared/ask-user-question.js";
import { parseGenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import {
  type AidenRemoteStreamInputRequest,
  type AidenRemoteStreamInputResult,
  type AidenRemotePendingQuestion,
  type AidenRemoteQuestionAnswer,
  type AidenRemoteQuestionRespondRequest,
  type AidenRemoteQuestionRespondResponse,
  type AidenRemoteEventType,
  type AidenRemoteStreamEvent,
  type AidenRemoteInboxHintEvent,
  type AidenRemoteInboxHintDomain,
  type AidenRemoteCurrentRunPromptProjection,
} from "./types.js";
import {
  assertExactKeys,
  enumMember,
  boundedText,
  hasOwn,
  requiredString,
  parseStrictRfc3339,
  EVENT_PAYLOAD_KEYS,
  assertBoundedString,
  requiredInteger,
  assertNoForbiddenWireKeys,
  TERMINAL_EVENT_TYPES,
} from "./primitives.js";
import {
  AIDEN_REMOTE_RUN_INPUT_MODES,
  AIDEN_REMOTE_RUN_INPUT_MAX_TEXT,
  AIDEN_REMOTE_SNAPSHOT_REASONS,
  AIDEN_REMOTE_ERROR_CODES,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_EVENT_TYPES,
  AIDEN_REMOTE_INBOX_HINT_DOMAINS,
  AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  AIDEN_REMOTE_RUN_STATES,
} from "./revisions.js";
import {
  parseAidenRemoteChatTaskProgress,
  parseAidenRemoteChatAgentRoster,
} from "./chat-agents.js";

export function parseAidenRemoteStreamInputRequest(
  value: unknown,
): AidenRemoteStreamInputRequest {
  if (!isRecord(value)) {
    throw new Error("Stream input request must be an object.");
  }
  assertExactKeys(value, ["mode", "text"], "Stream input request");
  const mode = enumMember(
    value.mode,
    AIDEN_REMOTE_RUN_INPUT_MODES,
    "Stream input mode",
  );
  const text = boundedText(
    value.text,
    "Stream input text",
    AIDEN_REMOTE_RUN_INPUT_MAX_TEXT,
  );
  return { mode, text };
}

export function parseAidenRemoteStreamInputResult(
  value: unknown,
): AidenRemoteStreamInputResult {
  if (!isRecord(value)) {
    throw new Error("Stream input result must be an object.");
  }
  assertExactKeys(
    value,
    [
      "streamId",
      "chatId",
      "turnId",
      "mode",
      "status",
      "queue",
      "reason",
      "committed",
      "messageId",
    ],
    "Stream input result",
  );
  const streamId = boundedText(
    value.streamId,
    "Stream input result streamId",
    128,
  );
  const chatId = boundedText(value.chatId, "Stream input result chatId", 128);
  const turnId = boundedText(value.turnId, "Stream input result turnId", 128);
  const mode = enumMember(
    value.mode,
    AIDEN_REMOTE_RUN_INPUT_MODES,
    "Stream input result mode",
  );
  const status = enumMember(
    value.status,
    ["admitted", "rejected"] as const,
    "Stream input result status",
  );
  const queue = hasOwn(value, "queue")
    ? enumMember(
        value.queue,
        ["steer", "follow-up"] as const,
        "Stream input result queue",
      )
    : undefined;
  const reason = hasOwn(value, "reason")
    ? enumMember(
        value.reason,
        ["run_not_active", "cancelled", "capacity", "invalid"] as const,
        "Stream input result reason",
      )
    : undefined;
  if (typeof value.committed !== "boolean") {
    throw new Error("Stream input result committed must be boolean.");
  }
  const messageId = hasOwn(value, "messageId")
    ? boundedText(value.messageId, "Stream input result messageId", 128)
    : undefined;
  if (
    status === "admitted" &&
    (queue === undefined ||
      reason !== undefined ||
      value.committed !== true ||
      messageId === undefined)
  ) {
    throw new Error(
      "Admitted stream input results must carry queue, committed, and messageId.",
    );
  }
  if (status === "rejected" && (reason === undefined || queue !== undefined)) {
    throw new Error(
      "Rejected stream input results must carry reason and no queue.",
    );
  }
  if (value.committed === true && messageId === undefined) {
    throw new Error("Committed stream input results must carry messageId.");
  }
  return {
    streamId,
    chatId,
    turnId,
    mode,
    status,
    ...(queue === undefined ? {} : { queue }),
    ...(reason === undefined ? {} : { reason }),
    committed: value.committed,
    ...(messageId === undefined ? {} : { messageId }),
  };
}

export function parseAidenRemotePendingQuestion(
  value: unknown,
): AidenRemotePendingQuestion {
  if (!isRecord(value)) {
    throw new Error("Pending question must be an object.");
  }
  assertExactKeys(
    value,
    ["promptId", "streamId", "chatId", "toolCallId", "questions", "expiresAt"],
    "Pending question",
  );
  const promptId = boundedText(
    value.promptId,
    "Pending question promptId",
    128,
  );
  const streamId = boundedText(
    value.streamId,
    "Pending question streamId",
    128,
  );
  const chatId = boundedText(value.chatId, "Pending question chatId", 128);
  const toolCallId = boundedText(
    value.toolCallId,
    "Pending question toolCallId",
    128,
  );
  const questions = parseAskUserQuestions(value.questions);
  if (!questions) throw new Error("Pending question questions are invalid.");
  const expiresAt = requiredString(value, "expiresAt");
  parseStrictRfc3339(expiresAt, "Pending question expiry");
  return { promptId, streamId, chatId, toolCallId, questions, expiresAt };
}

function parseQuestionAnswer(value: unknown): AidenRemoteQuestionAnswer {
  if (!isRecord(value)) {
    throw new Error("Question answer must be an object.");
  }
  if (
    !Number.isSafeInteger(value.questionIndex) ||
    (value.questionIndex as number) < 0
  ) {
    throw new Error(
      "Question answer questionIndex must be a non-negative integer.",
    );
  }
  const questionIndex = value.questionIndex as number;
  if (value.kind === "option" || value.kind === "custom") {
    assertExactKeys(
      value,
      ["questionIndex", "kind", "answer"],
      "Question answer",
    );
    const answer = boundedText(
      value.answer,
      "Question answer text",
      value.kind === "custom"
        ? ASK_USER_MAX_CUSTOM_ANSWER_LENGTH
        : ASK_USER_MAX_LABEL_LENGTH,
    );
    return { questionIndex, kind: value.kind, answer };
  }
  if (value.kind === "multi") {
    assertExactKeys(
      value,
      ["questionIndex", "kind", "selected"],
      "Question answer",
    );
    if (
      !Array.isArray(value.selected) ||
      value.selected.length < 1 ||
      value.selected.length > ASK_USER_MAX_OPTIONS ||
      new Set(value.selected).size !== value.selected.length
    ) {
      throw new Error("Question answer selected must list unique options.");
    }
    const selected = value.selected.map((entry) =>
      boundedText(
        entry,
        "Question answer selected option",
        ASK_USER_MAX_LABEL_LENGTH,
      ),
    );
    return { questionIndex, kind: "multi", selected };
  }
  throw new Error("Question answer kind is invalid.");
}

/**
 * Validate the structural request shape only. Answer semantics (question index
 * range, option membership, multi-select rules) are validated against the
 * stored prompt before the questionnaire is settled.
 */
export function parseAidenRemoteQuestionRespondRequest(
  value: unknown,
): AidenRemoteQuestionRespondRequest {
  if (!isRecord(value)) {
    throw new Error("Question respond request must be an object.");
  }
  assertExactKeys(value, ["cancelled", "answers"], "Question respond request");
  if (typeof value.cancelled !== "boolean") {
    throw new Error("Question respond request cancelled must be boolean.");
  }
  if (
    !Array.isArray(value.answers) ||
    value.answers.length > ASK_USER_MAX_QUESTIONS
  ) {
    throw new Error("Question respond request answers are invalid.");
  }
  return {
    cancelled: value.cancelled,
    answers: value.answers.map(parseQuestionAnswer),
  };
}

export function parseAidenRemoteQuestionRespondResponse(
  value: unknown,
): AidenRemoteQuestionRespondResponse {
  if (!isRecord(value)) {
    throw new Error("Question respond response must be an object.");
  }
  assertExactKeys(
    value,
    ["promptId", "resolvedAt"],
    "Question respond response",
  );
  const promptId = boundedText(
    value.promptId,
    "Question respond promptId",
    128,
  );
  const resolvedAt = requiredString(value, "resolvedAt");
  parseStrictRfc3339(resolvedAt, "Question respond resolvedAt");
  return { promptId, resolvedAt };
}

function validateEventPayload(
  type: AidenRemoteEventType,
  payload: Record<string, unknown>,
  streamId: string,
): void {
  if (type === "task_update") {
    const progress = parseAidenRemoteChatTaskProgress(
      payload,
      "task_update payload",
    );
    if (progress.chatId !== streamId) {
      throw new Error(
        "task_update payload chatId must match the event streamId.",
      );
    }
    return;
  }
  if (type === "agents_update") {
    const roster = parseAidenRemoteChatAgentRoster(
      payload,
      "agents_update payload",
    );
    if (roster.chatId !== streamId) {
      throw new Error(
        "agents_update payload chatId must match the event streamId.",
      );
    }
    return;
  }
  const keys = EVENT_PAYLOAD_KEYS[type];
  const allowedKeys = type === "snapshot" ? [...keys, "reason"] : keys;
  assertExactKeys(payload, allowedKeys, `${type} payload`);
  for (const key of keys) {
    if (!(key in payload))
      throw new Error(`${type} payload is missing required field ${key}.`);
  }
  if (type === "app_controls_changed") {
    if (
      !Number.isSafeInteger(payload.revision) ||
      (payload.revision as number) < 0
    )
      throw new Error("Invalid app control revision.");
  } else if (type === "snapshot") {
    assertBoundedString(payload, "chatId", 128);
    assertBoundedString(payload, "turnId", 128);
    if (
      !Number.isSafeInteger(payload.nextSequence) ||
      (payload.nextSequence as number) < 1
    )
      throw new Error("snapshot nextSequence must be positive.");
    if (
      "reason" in payload &&
      (typeof payload.reason !== "string" ||
        !(AIDEN_REMOTE_SNAPSHOT_REASONS as readonly string[]).includes(
          payload.reason,
        ))
    ) {
      throw new Error("snapshot reason is invalid.");
    }
  } else if (type === "status") {
    const state = requiredString(payload, "state");
    if (
      !["queued", "running", "waiting_for_approval", "reconciling"].includes(
        state,
      )
    )
      throw new Error("status state is invalid.");
  } else if (type === "text_delta" || type === "reasoning_delta") {
    assertBoundedString(payload, "text", 200_000);
  } else if (type === "tool_started") {
    assertBoundedString(payload, "toolId", 128);
    assertBoundedString(payload, "name", 120);
  } else if (type === "tool_finished") {
    assertBoundedString(payload, "toolId", 128);
    if (
      !["succeeded", "failed", "cancelled"].includes(
        requiredString(payload, "status"),
      )
    )
      throw new Error("tool status is invalid.");
  } else if (type === "timeline") {
    if (!parseGenerationTimeline(payload.timeline)) {
      throw new Error(
        "timeline payload must contain a renderer-safe generation timeline.",
      );
    }
  } else if (type === "approval_required") {
    assertBoundedString(payload, "approvalId", 128);
    assertBoundedString(payload, "summary", 2_000);
    parseStrictRfc3339(requiredString(payload, "expiresAt"), "Approval expiry");
  } else if (type === "question_required") {
    assertBoundedString(payload, "promptId", 128);
    if (!parseAskUserQuestions(payload.questions)) {
      throw new Error(
        "question_required payload must contain valid questions.",
      );
    }
    parseStrictRfc3339(requiredString(payload, "expiresAt"), "Question expiry");
  } else if (type === "done") {
    assertBoundedString(payload, "messageId", 128);
  } else if (type === "error") {
    const code = assertBoundedString(payload, "code", 80);
    if (!(AIDEN_REMOTE_ERROR_CODES as readonly string[]).includes(code))
      throw new Error("stream error code is invalid.");
    assertBoundedString(payload, "message", 2_000);
  } else if (type === "cancelled") {
    if (!["device", "server"].includes(requiredString(payload, "source")))
      throw new Error("cancellation source is invalid.");
  }
}

export function parseAidenRemoteStreamEvent(
  value: unknown,
): AidenRemoteStreamEvent | null {
  if (!isRecord(value))
    throw new Error("Aiden Remote event must be an object.");
  if ("payload" in value && !isRecord(value.payload)) {
    throw new Error("Aiden Remote event payload must be an object.");
  }
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Aiden Remote event has an unsupported protocolVersion.");
  }
  const streamId = assertBoundedString(value, "streamId", 128);
  const sequence = requiredInteger(value, "sequence");
  if (sequence < 1)
    throw new Error("Aiden Remote event sequence must be positive.");
  const timestamp = requiredString(value, "timestamp");
  parseStrictRfc3339(timestamp, "Aiden Remote event timestamp");
  const type = assertBoundedString(value, "type", 80);
  if (typeof value.terminal !== "boolean")
    throw new Error("Aiden Remote event terminal must be boolean.");
  if (!isRecord(value.payload))
    throw new Error("Aiden Remote event payload must be an object.");
  if (Object.keys(value.payload).length > 32)
    throw new Error("Aiden Remote event payload has too many properties.");
  if (!(AIDEN_REMOTE_EVENT_TYPES as readonly string[]).includes(type)) {
    if (value.terminal)
      throw new Error(`Unknown terminal Aiden Remote event type ${type}.`);
    assertNoForbiddenWireKeys(value, "event");
    return null;
  }
  const knownType = type as AidenRemoteEventType;
  if (value.terminal !== TERMINAL_EVENT_TYPES.has(knownType)) {
    throw new Error(
      `Aiden Remote event ${type} has an invalid terminal classification.`,
    );
  }
  validateEventPayload(knownType, value.payload, streamId);
  assertNoForbiddenWireKeys(value, "event");
  return {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    streamId,
    sequence,
    timestamp,
    type: knownType,
    terminal: value.terminal,
    payload: value.payload,
  };
}

export function assertOrderedAidenRemoteEvents(
  events: readonly AidenRemoteStreamEvent[],
): void {
  const lastByStream = new Map<string, number>();
  const terminalStreams = new Set<string>();
  for (const event of events) {
    if (terminalStreams.has(event.streamId)) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} contains an event after terminal state.`,
      );
    }
    const previous = lastByStream.get(event.streamId) ?? 0;
    if (
      event.type === "snapshot" &&
      event.payload.nextSequence !== event.sequence + 1
    ) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} snapshot nextSequence must equal sequence + 1.`,
      );
    }
    // A reader-local retention gap snapshot (or a legacy reason-less snapshot)
    // sits at earliest - 1 with nextSequence = earliest, jumping ahead of the
    // lagging cursor; provider resets and every other event must stay contiguous.
    const canJumpToRecoveryBoundary =
      event.type === "snapshot" &&
      event.payload.reason !== "reset" &&
      event.sequence >= previous + 1;
    if (!canJumpToRecoveryBoundary && event.sequence !== previous + 1) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} expected sequence ${previous + 1}, received ${event.sequence}.`,
      );
    }
    lastByStream.set(event.streamId, event.sequence);
    if (event.terminal) {
      terminalStreams.add(event.streamId);
    }
  }
}

export function parseAidenRemoteInboxHintEvent(
  value: unknown,
): AidenRemoteInboxHintEvent {
  if (!isRecord(value)) throw new Error("Inbox hint event must be an object.");
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Inbox hint event protocolVersion is invalid.");
  }
  if (value.type === "ready") {
    assertExactKeys(
      value,
      ["protocolVersion", "type"],
      "Inbox hint ready event",
    );
    return {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "ready",
    };
  }
  if (value.type === "hint") {
    assertExactKeys(
      value,
      ["protocolVersion", "type", "domains"],
      "Inbox hint event",
    );
    if (
      !Array.isArray(value.domains) ||
      value.domains.length < 1 ||
      value.domains.length > AIDEN_REMOTE_INBOX_HINT_DOMAINS.length
    ) {
      throw new Error(
        "Inbox hint event domains must be a non-empty bounded list.",
      );
    }
    const seen = new Set<AidenRemoteInboxHintDomain>();
    const domains: AidenRemoteInboxHintDomain[] = [];
    for (const entry of value.domains) {
      const domain = enumMember(
        entry,
        AIDEN_REMOTE_INBOX_HINT_DOMAINS,
        "Inbox hint domain",
      );
      if (seen.has(domain))
        throw new Error(`Inbox hint domain "${domain}" is duplicated.`);
      seen.add(domain);
      domains.push(domain);
    }
    return {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "hint",
      domains,
    };
  }
  throw new Error("Inbox hint event type is invalid.");
}

export function parseAidenRemoteCurrentRunPromptProjection(
  value: unknown,
): AidenRemoteCurrentRunPromptProjection {
  if (!isRecord(value))
    throw new Error("Current run prompt snapshot must be an object.");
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
      : boundedText(
          value.runId,
          "Current run prompt runId",
          AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
        );
  const state =
    value.state === null
      ? null
      : enumMember(
          value.state,
          AIDEN_REMOTE_RUN_STATES,
          "Current run prompt state",
        );
  if ((runId === null) !== (state === null)) {
    throw new Error(
      "Current run prompt runId and state must both be null or both be present.",
    );
  }
  if (
    !Array.isArray(value.approvals) ||
    !value.approvals.every((item) => isRecord(item))
  ) {
    throw new Error("Current run prompt approvals must be a list of objects.");
  }
  if (
    !Array.isArray(value.questions) ||
    !value.questions.every((item) => isRecord(item))
  ) {
    throw new Error("Current run prompt questions must be a list of objects.");
  }
  if (
    runId === null &&
    (value.approvals.length > 0 || value.questions.length > 0)
  ) {
    throw new Error(
      "Current run prompt without an active run must carry no prompts.",
    );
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
