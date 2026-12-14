import { approvalCardAllows } from "../../../renderer/shared/approval-card-model.js";
import type { ApprovalCard } from "../../../renderer/shared/approval-card-model.js";
import { isRecord } from "../../shared/guards.js";
import { parseAidenRemoteApprovalCard } from "../aiden-remote-bot-ux.js";
import type { ToolApprovalScope } from "../../../renderer/shared/tool-approval-scope.js";
import { parseAidenRemoteApprovalSchedule } from "../aiden-remote-approval-schedule.js";
import {
  boundedText,
  assertExactKeys,
  hasOwn,
  requiredBooleanValue,
  assertBoundedString,
  AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
} from "./core.js";

export interface AidenRemoteBotApproval {
  waitId: string;
  toolCallId: string;
  toolName: string;
  summary: string;
  canAllow: boolean;
  /** Only bot:allowed holders, on an offered card. Never the private class key. */
  alwaysCount?: number;
  /** Contract revision 61, only for `approval:cards` holders: the typed card. Its Always button only for `bot:allowed` holders. */
  card?: ApprovalCard;
}

const BOT_QUESTION_WAIT_ID = /^[A-Za-z0-9-]{1,64}$/u;

export function parseBotQuestionWaitId(value: unknown, label: string): string {
  const waitId = boundedText(value, label, 64);
  if (!BOT_QUESTION_WAIT_ID.test(waitId)) throw new Error(`${label} is invalid.`);
  return waitId;
}

/** A tool approval a Bot is waiting on. `null` in a session means nothing is waiting. */
export function parseBotApprovalCount(value: unknown): number {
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

/**
 * One complete run stream: contiguous sequences, with `run.ended` repeating
 * the last event's sequence. The `phone` projection (contract revision 24) is
 * what a phone holding the phone-scoped run subset receives: approvals carry a
 * summary, `canAllow` and offered scopes but never tool details.
 */
/**
 * Revision 61: a typed card on a phone's approval must agree with the summary
 * fields: `canAllow` is exactly whether the card has an allow button, and every
 * offered scope is one the card's buttons offer.
 */
function parsePhoneApprovalCard(payload: Record<string, unknown>, label: string): void {
  if (!hasOwn(payload, "card")) return;
  const card = parseAidenRemoteApprovalCard(payload.card);
  if (payload.canAllow !== approvalCardAllows(card))
    throw new Error(`${label} canAllow must match its card.`);
  if (
    Array.isArray(payload.scopes) &&
    payload.scopes.some((scope) => !approvalCardAllows(card, scope as ToolApprovalScope))
  ) {
    throw new Error(`${label} scopes must be ones its card offers.`);
  }
}

export function parsePhoneApprovalCommon(payload: Record<string, unknown>, label: string): void {
  // Revision 39: a display-only card for `schedule:cards` holders; it never changes canAllow.
  if (payload.schedule !== undefined) parseAidenRemoteApprovalSchedule(payload.schedule);
  assertBoundedString(payload, "approvalId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  assertBoundedString(payload, "summary", 2_000);
  assertBoundedString(payload, "toolCallId", 128, true);
  assertBoundedString(payload, "toolName", 120);
  if (typeof payload.canAllow !== "boolean") throw new Error(`${label} canAllow must be boolean.`);
  if (payload.scopes !== undefined) {
    if (!payload.canAllow)
      throw new Error(`A deny-only ${label.toLocaleLowerCase("en-US")} offers no scopes.`);
    if (
      !Array.isArray(payload.scopes) ||
      payload.scopes.some((scope) => !["once", "chat", "always"].includes(scope as string))
    ) {
      throw new Error(`${label} scopes are invalid.`);
    }
  }
  parsePhoneApprovalCard(payload, label);
}

/** A phone's `approval_required` run payload (and a gap snapshot's approvals). */
export function parseAidenRemotePhoneRunApproval(value: unknown): Record<string, unknown> {
  if (!isRecord(value)) throw new Error("Phone run approval must be an object.");
  assertExactKeys(
    value,
    ["approvalId", "summary", "toolCallId", "toolName", "canAllow", "scopes", "schedule", "card"],
    "Phone run approval",
  );
  parsePhoneApprovalCommon(value, "Phone run approval");
  return value;
}
