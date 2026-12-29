import { parseAidenRemoteApprovalCard } from "../aiden-remote-bot-ux.js";
import { approvalCardAllows } from "../../../renderer/shared/approval-card-model.js";
import { type ToolApprovalScope } from "../../../renderer/shared/tool-approval-scope.js";
import { parseAidenRemoteApprovalSchedule } from "../aiden-remote-approval-schedule.js";
import { isRecord } from "../../shared/guards.js";
import { hasOwn, assertBoundedString, assertExactKeys } from "./primitives.js";
import { AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH } from "./revisions.js";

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

function parsePhoneApprovalCommon(payload: Record<string, unknown>, label: string): void {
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
