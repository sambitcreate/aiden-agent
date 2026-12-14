import type { ChatRunInputRejectionReason } from "../../../renderer/shared/chat-run-input.js";
import { isRecord } from "../../shared/guards.js";
import { parseGenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import { parseAskUserQuestions } from "../../../renderer/shared/ask-user-question.js";
import {
  AIDEN_REMOTE_PROTOCOL_VERSION,
  assertExactKeys,
  enumMember,
  AIDEN_REMOTE_RUN_INPUT_MODES,
  boundedText,
  AIDEN_REMOTE_RUN_INPUT_MAX_TEXT,
  hasOwn,
  EVENT_PAYLOAD_KEYS,
  assertBoundedString,
  requiredString,
  parseStrictRfc3339,
  AIDEN_REMOTE_ERROR_CODES,
  requiredInteger,
  AIDEN_REMOTE_EVENT_TYPES,
  assertNoForbiddenWireKeys,
  TERMINAL_EVENT_TYPES,
  parseHostEnvelope,
  AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
} from "./core.js";
import type { AidenRemoteEventType, AidenRemoteRunInputMode, AidenSseFrame } from "./core.js";
import { parsePhoneApprovalCommon, parseAidenRemotePhoneRunApproval } from "./approvals.js";
import {
  parseAidenRemoteChatTaskProgress,
  parseAidenRemoteChatAgentRoster,
  AIDEN_REMOTE_SNAPSHOT_REASONS,
} from "./chats.js";

/**
 * Event types on the run streams. Content events share the vocabulary of
 * `/streams/{streamId}/events`; `run.started`, `run.ended` and the two
 * resolution events exist only on run streams.
 */
export const AIDEN_REMOTE_RUN_EVENT_TYPES = [
  "snapshot",
  "run.started",
  "status",
  "text_delta",
  "reasoning_delta",
  "tool_started",
  "tool_finished",
  "timeline",
  "approval_required",
  "approval_resolved",
  "question_required",
  "question_resolved",
  "done",
  "error",
  "cancelled",
  "run.ended",
] as const;

export interface AidenRemoteStreamEvent {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  streamId: string;
  sequence: number;
  timestamp: string;
  type: AidenRemoteEventType;
  terminal: boolean;
  payload: Record<string, unknown>;
}

export interface AidenRemoteStreamInputRequest {
  mode: AidenRemoteRunInputMode;
  text: string;
}

export type AidenRemoteStreamInputRejectionReason = ChatRunInputRejectionReason;

/**
 * Admission receipt for `POST /streams/{streamId}/inputs`. `committed` means
 * the user message is durable in the chat transcript; a rejected-but-committed
 * input remains conversation history and must not be resent.
 */
export interface AidenRemoteStreamInputResult {
  streamId: string;
  chatId: string;
  turnId: string;
  mode: AidenRemoteRunInputMode;
  status: "admitted" | "rejected";
  queue?: "steer" | "follow-up";
  reason?: AidenRemoteStreamInputRejectionReason;
  committed: boolean;
  messageId?: string;
}

export function parseAidenRemoteStreamInputRequest(value: unknown): AidenRemoteStreamInputRequest {
  if (!isRecord(value)) {
    throw new Error("Stream input request must be an object.");
  }
  assertExactKeys(value, ["mode", "text"], "Stream input request");
  const mode = enumMember(value.mode, AIDEN_REMOTE_RUN_INPUT_MODES, "Stream input mode");
  const text = boundedText(value.text, "Stream input text", AIDEN_REMOTE_RUN_INPUT_MAX_TEXT);
  return { mode, text };
}

export function parseAidenRemoteStreamInputResult(value: unknown): AidenRemoteStreamInputResult {
  if (!isRecord(value)) {
    throw new Error("Stream input result must be an object.");
  }
  assertExactKeys(
    value,
    ["streamId", "chatId", "turnId", "mode", "status", "queue", "reason", "committed", "messageId"],
    "Stream input result",
  );
  const streamId = boundedText(value.streamId, "Stream input result streamId", 128);
  const chatId = boundedText(value.chatId, "Stream input result chatId", 128);
  const turnId = boundedText(value.turnId, "Stream input result turnId", 128);
  const mode = enumMember(value.mode, AIDEN_REMOTE_RUN_INPUT_MODES, "Stream input result mode");
  const status = enumMember(
    value.status,
    ["admitted", "rejected"] as const,
    "Stream input result status",
  );
  const queue = hasOwn(value, "queue")
    ? enumMember(value.queue, ["steer", "follow-up"] as const, "Stream input result queue")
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
    throw new Error("Admitted stream input results must carry queue, committed, and messageId.");
  }
  if (status === "rejected" && (reason === undefined || queue !== undefined)) {
    throw new Error("Rejected stream input results must carry reason and no queue.");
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

function validateEventPayload(
  type: AidenRemoteEventType,
  payload: Record<string, unknown>,
  streamId: string,
): void {
  if (type === "task_update") {
    const progress = parseAidenRemoteChatTaskProgress(payload, "task_update payload");
    if (progress.chatId !== streamId) {
      throw new Error("task_update payload chatId must match the event streamId.");
    }
    return;
  }
  if (type === "agents_update") {
    const roster = parseAidenRemoteChatAgentRoster(payload, "agents_update payload");
    if (roster.chatId !== streamId) {
      throw new Error("agents_update payload chatId must match the event streamId.");
    }
    return;
  }
  const keys = EVENT_PAYLOAD_KEYS[type];
  const allowedKeys = type === "snapshot" ? [...keys, "reason"] : keys;
  assertExactKeys(payload, allowedKeys, `${type} payload`);
  for (const key of keys) {
    if (!(key in payload)) throw new Error(`${type} payload is missing required field ${key}.`);
  }
  if (type === "app_controls_changed") {
    if (!Number.isSafeInteger(payload.revision) || (payload.revision as number) < 0)
      throw new Error("Invalid app control revision.");
  } else if (type === "snapshot") {
    assertBoundedString(payload, "chatId", 128);
    assertBoundedString(payload, "turnId", 128);
    if (!Number.isSafeInteger(payload.nextSequence) || (payload.nextSequence as number) < 1)
      throw new Error("snapshot nextSequence must be positive.");
    if (
      "reason" in payload &&
      (typeof payload.reason !== "string" ||
        !(AIDEN_REMOTE_SNAPSHOT_REASONS as readonly string[]).includes(payload.reason))
    ) {
      throw new Error("snapshot reason is invalid.");
    }
  } else if (type === "status") {
    const state = requiredString(payload, "state");
    if (!["queued", "running", "waiting_for_approval", "reconciling"].includes(state))
      throw new Error("status state is invalid.");
  } else if (type === "text_delta" || type === "reasoning_delta") {
    assertBoundedString(payload, "text", 200_000);
  } else if (type === "tool_started") {
    assertBoundedString(payload, "toolId", 128);
    assertBoundedString(payload, "name", 120);
  } else if (type === "tool_finished") {
    assertBoundedString(payload, "toolId", 128);
    if (!["succeeded", "failed", "cancelled"].includes(requiredString(payload, "status")))
      throw new Error("tool status is invalid.");
  } else if (type === "timeline") {
    if (!parseGenerationTimeline(payload.timeline)) {
      throw new Error("timeline payload must contain a renderer-safe generation timeline.");
    }
  } else if (type === "approval_required") {
    assertBoundedString(payload, "approvalId", 128);
    assertBoundedString(payload, "summary", 2_000);
    parseStrictRfc3339(requiredString(payload, "expiresAt"), "Approval expiry");
  } else if (type === "question_required") {
    assertBoundedString(payload, "promptId", 128);
    if (!parseAskUserQuestions(payload.questions)) {
      throw new Error("question_required payload must contain valid questions.");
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

export function parseAidenRemoteStreamEvent(value: unknown): AidenRemoteStreamEvent | null {
  if (!isRecord(value)) throw new Error("Aiden Remote event must be an object.");
  if ("payload" in value && !isRecord(value.payload)) {
    throw new Error("Aiden Remote event payload must be an object.");
  }
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Aiden Remote event has an unsupported protocolVersion.");
  }
  const streamId = assertBoundedString(value, "streamId", 128);
  const sequence = requiredInteger(value, "sequence");
  if (sequence < 1) throw new Error("Aiden Remote event sequence must be positive.");
  const timestamp = requiredString(value, "timestamp");
  parseStrictRfc3339(timestamp, "Aiden Remote event timestamp");
  const type = assertBoundedString(value, "type", 80);
  if (typeof value.terminal !== "boolean")
    throw new Error("Aiden Remote event terminal must be boolean.");
  if (!isRecord(value.payload)) throw new Error("Aiden Remote event payload must be an object.");
  if (Object.keys(value.payload).length > 32)
    throw new Error("Aiden Remote event payload has too many properties.");
  if (!(AIDEN_REMOTE_EVENT_TYPES as readonly string[]).includes(type)) {
    if (value.terminal) throw new Error(`Unknown terminal Aiden Remote event type ${type}.`);
    assertNoForbiddenWireKeys(value, "event");
    return null;
  }
  const knownType = type as AidenRemoteEventType;
  if (value.terminal !== TERMINAL_EVENT_TYPES.has(knownType)) {
    throw new Error(`Aiden Remote event ${type} has an invalid terminal classification.`);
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

export function assertOrderedAidenRemoteEvents(events: readonly AidenRemoteStreamEvent[]): void {
  const lastByStream = new Map<string, number>();
  const terminalStreams = new Set<string>();
  for (const event of events) {
    if (terminalStreams.has(event.streamId)) {
      throw new Error(
        `Aiden Remote stream ${event.streamId} contains an event after terminal state.`,
      );
    }
    const previous = lastByStream.get(event.streamId) ?? 0;
    if (event.type === "snapshot" && event.payload.nextSequence !== event.sequence + 1) {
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

/** A phone's own stream approval (`GET /streams/{id}/approval`). */
export function parseAidenRemotePhoneStreamApproval(value: unknown): Record<string, unknown> {
  if (!isRecord(value)) throw new Error("Stream approval must be an object.");
  assertExactKeys(
    value,
    [
      "approvalId",
      "streamId",
      "chatId",
      "summary",
      "toolCallId",
      "toolName",
      "expiresAt",
      "canAllow",
      "scopes",
      "schedule",
      "card",
    ],
    "Stream approval",
  );
  parsePhoneApprovalCommon(value, "Stream approval");
  return value;
}

export function parseRunEventSequence(
  value: unknown,
  label: string,
  projection: "host" | "phone",
): void {
  if (!Array.isArray(value) || value.length === 0) {
    throw new Error(`${label} must be a non-empty array.`);
  }
  let runStream: string | undefined;
  let runSequence = 0;
  let runEnded = false;
  value.forEach((entry, index) => {
    const event = parseHostEnvelope(entry, `Run event ${index}`, AIDEN_REMOTE_RUN_EVENT_TYPES);
    if (runEnded) throw new Error("A run stream carries nothing after run.ended.");
    runStream ??= event.streamId;
    if (event.streamId !== runStream) throw new Error("A run stream fixture names one run.");
    // run.ended repeats the last event's sequence so a resumed cursor stays valid.
    const expected = event.type === "run.ended" ? runSequence : runSequence + 1;
    if (event.sequence !== expected)
      throw new Error(`Run event ${index} must use sequence ${expected}.`);
    runSequence = event.sequence;
    if (event.type === "run.started") {
      assertExactKeys(event.payload, ["runId", "chatId", "origin"], "Run started");
      if (event.payload.runId !== runStream) throw new Error("run.started names another run.");
    } else if (event.type === "run.ended") {
      assertExactKeys(event.payload, ["runId", "chatId", "state"], "Run ended");
      if (!event.terminal || event.payload.runId !== runStream)
        throw new Error("run.ended must be terminal for its run.");
      if (!["done", "failed", "cancelled"].includes(event.payload.state as string)) {
        throw new Error("run.ended must carry a terminal run state.");
      }
      runEnded = true;
    } else if (event.type === "approval_resolved") {
      assertExactKeys(event.payload, ["approvalId", "decision"], "Approval resolved");
      boundedText(
        event.payload.approvalId,
        "Approval resolved approvalId",
        AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
      );
    } else if (event.type === "question_resolved") {
      assertExactKeys(event.payload, ["promptId", "outcome"], "Question resolved");
      boundedText(
        event.payload.promptId,
        "Question resolved promptId",
        AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
      );
    } else if (projection === "phone" && event.type === "approval_required") {
      parseAidenRemotePhoneRunApproval(event.payload);
    } else if (
      projection === "phone" &&
      event.type === "snapshot" &&
      Array.isArray(event.payload.approvals)
    ) {
      // A gap snapshot repeats each waiting approval as the phone would have read it.
      event.payload.approvals.forEach((approval) => parseAidenRemotePhoneRunApproval(approval));
    } else if (projection === "phone" && event.type === "question_required") {
      const payload = event.payload;
      assertExactKeys(
        payload,
        ["promptId", "questions", "toolCallId", "expiresAt"],
        "Phone run question",
      );
      assertBoundedString(payload, "promptId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
      assertBoundedString(payload, "toolCallId", 128);
      if (!parseAskUserQuestions(payload.questions))
        throw new Error("Phone run question questions are invalid.");
      if (payload.expiresAt !== undefined)
        parseStrictRfc3339(requiredString(payload, "expiresAt"), "Question expiry");
    } else if (event.type !== "snapshot") {
      // Content events reuse the `/streams` envelope and validation unchanged.
      parseAidenRemoteStreamEvent(entry);
    }
  });
  if (!runEnded) throw new Error("A run stream fixture ends with run.ended.");
}

export function reconcileAidenSseFrames(
  frames: readonly AidenSseFrame[],
  lastEventId: number,
  expectedStreamId: string,
): { events: AidenRemoteStreamEvent[]; reconcileRequired: boolean } {
  if (expectedStreamId.length === 0 || expectedStreamId.length > 128) {
    throw new Error("Aiden SSE expected streamId must be a bounded non-empty string.");
  }
  const events: AidenRemoteStreamEvent[] = [];
  let expected = lastEventId + 1;
  let terminalSeen = false;
  for (const frame of frames) {
    const event = parseAidenRemoteStreamEvent(frame.data);
    const streamId =
      event?.streamId ??
      (isRecord(frame.data) && typeof frame.data.streamId === "string"
        ? frame.data.streamId
        : undefined);
    if (streamId !== expectedStreamId) return { events, reconcileRequired: true };
    const sequence = event?.sequence ?? (isRecord(frame.data) ? frame.data.sequence : undefined);
    if (!Number.isSafeInteger(sequence) || frame.id !== String(sequence))
      return { events, reconcileRequired: true };
    if ((sequence as number) <= lastEventId) continue;
    if (sequence !== expected) return { events, reconcileRequired: true };
    if (terminalSeen) return { events, reconcileRequired: true };
    if (event) {
      events.push(event);
      terminalSeen = event.terminal;
    }
    expected += 1;
  }
  return { events, reconcileRequired: false };
}
