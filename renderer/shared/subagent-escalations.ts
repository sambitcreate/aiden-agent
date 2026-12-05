import { isRecord } from "../../main/shared/guards.js";
import {
  isSafeSubagentIdentifier,
  subagentPendingQuestionActivity,
  type SubagentSnapshotRole,
} from "./subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "./subagent-safe-text.js";

/** Maximum number of blocking escalations (`need_decision` or `interview_request`) per run. */
export const MAX_SUBAGENT_ESCALATIONS_PER_RUN = 3;
/** Maximum number of non-blocking `progress_update` calls per run to bound revision churn. */
export const MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN = 32;
/** Default timeout for a blocking escalation wait before returning `{ status: "timed_out" }`. */
export const SUBAGENT_ESCALATION_WAIT_TIMEOUT_MS = 30 * 60_000;
/** Hard upper bound on total child deadline pause accumulation across a run (3 × 30 min). */
export const MAX_SUBAGENT_ESCALATION_PAUSE_TOTAL_MS =
  MAX_SUBAGENT_ESCALATIONS_PER_RUN * SUBAGENT_ESCALATION_WAIT_TIMEOUT_MS;
export const MAX_SUBAGENT_ESCALATION_SUMMARY_CHARS = 500;
export const MIN_SUBAGENT_ESCALATION_OPTIONS = 2;
export const MAX_SUBAGENT_ESCALATION_OPTIONS = 5;
export const MAX_SUBAGENT_ESCALATION_OPTION_CHARS = 120;
export const MAX_SUBAGENT_ESCALATION_REPLY_CHARS = 8_000;

export type SubagentEscalationKind =
  | "need_decision"
  | "interview_request"
  | "progress_update";

export type SubagentEscalationBlockingKind = "need_decision" | "interview_request";

export type SubagentEscalationStatus =
  | "pending"
  | "answered"
  | "timed_out"
  | "cancelled";

export type SubagentEscalationAnsweredBy = "human" | "supervisor";

/**
 * Redacted, bounded renderer- and host-safe projection of one active blocking
 * `contact_supervisor` escalation waiting for an answer.
 */
export interface SubagentPendingEscalationView {
  readonly escalationId: string;
  readonly runId: string;
  readonly chatId: string;
  readonly workspaceId: string;
  readonly role: SubagentSnapshotRole;
  readonly label: string;
  readonly execution: "foreground" | "background";
  readonly kind: SubagentEscalationBlockingKind;
  readonly summary: string;
  readonly activity: string;
  readonly options?: readonly string[];
  readonly createdAt: number;
  readonly expiresAt: number;
}

export interface SubagentEscalationAnswerRequest {
  readonly chatId: string;
  readonly runId: string;
  readonly escalationId: string;
  readonly reply: string;
}

export interface SubagentEscalationAnswerResult {
  readonly answered: boolean;
}

const VALID_ROLES = new Set<string>(["scout", "planner", "reviewer", "implementer"]);
const VALID_BLOCKING_KINDS = new Set<string>(["need_decision", "interview_request"]);
const VIEW_REQUIRED_KEYS = new Set([
  "escalationId",
  "runId",
  "chatId",
  "workspaceId",
  "role",
  "label",
  "execution",
  "kind",
  "summary",
  "activity",
  "createdAt",
  "expiresAt",
]);
const VIEW_OPTIONAL_KEYS = new Set(["options"]);

function hasAllowedKeys(
  value: Record<string, unknown>,
  required: ReadonlySet<string>,
  optional: ReadonlySet<string> = new Set(),
): boolean {
  const keys = Object.keys(value);
  for (const key of required) {
    if (!Object.prototype.hasOwnProperty.call(value, key)) return false;
  }
  for (const key of keys) {
    if (!required.has(key) && !optional.has(key)) return false;
  }
  return true;
}

/** Sanitize and clip one escalation option into a bounded single-line display string. */
export function sanitizeSubagentEscalationOption(value: unknown): string | undefined {
  if (typeof value !== "string" || value.includes("\0")) return undefined;
  const cleaned = collapseSubagentTextToSingleLine(sanitizeSubagentSnapshotText(value)).trim();
  if (cleaned.length === 0) return undefined;
  const scalars = Array.from(cleaned);
  if (scalars.length > MAX_SUBAGENT_ESCALATION_OPTION_CHARS) return undefined;
  return cleaned;
}

/** Sanitize and bound an escalation summary (1..500 Unicode scalars, redacted, non-empty). */
export function sanitizeSubagentEscalationSummary(value: unknown): string | undefined {
  if (typeof value !== "string" || value.includes("\0")) return undefined;
  const cleaned = sanitizeSubagentSnapshotText(value.replace(/\r\n?/gu, "\n")).trim();
  if (cleaned.length === 0) return undefined;
  const scalars = Array.from(cleaned);
  if (scalars.length > MAX_SUBAGENT_ESCALATION_SUMMARY_CHARS) return undefined;
  return cleaned;
}

/** Strictly parse a renderer- or IPC-delivered `SubagentPendingEscalationView`. */
export function parseSubagentPendingEscalationView(
  value: unknown,
): SubagentPendingEscalationView | undefined {
  if (!isRecord(value) || !hasAllowedKeys(value, VIEW_REQUIRED_KEYS, VIEW_OPTIONAL_KEYS)) {
    return undefined;
  }
  if (
    !isSafeSubagentIdentifier(value.escalationId) ||
    !isSafeSubagentIdentifier(value.runId) ||
    !isSafeSubagentIdentifier(value.chatId) ||
    !isSafeSubagentIdentifier(value.workspaceId) ||
    typeof value.role !== "string" ||
    !VALID_ROLES.has(value.role) ||
    typeof value.label !== "string" ||
    (value.execution !== "foreground" && value.execution !== "background") ||
    typeof value.kind !== "string" ||
    !VALID_BLOCKING_KINDS.has(value.kind) ||
    typeof value.createdAt !== "number" ||
    !Number.isFinite(value.createdAt) ||
    value.createdAt < 0 ||
    typeof value.expiresAt !== "number" ||
    !Number.isFinite(value.expiresAt) ||
    value.expiresAt < value.createdAt
  ) {
    return undefined;
  }
  const label = collapseSubagentTextToSingleLine(sanitizeSubagentSnapshotText(value.label)).trim();
  const summary = sanitizeSubagentEscalationSummary(value.summary);
  if (!label || !summary || typeof value.activity !== "string") return undefined;
  const expectedActivity = subagentPendingQuestionActivity(value.activity);
  if (expectedActivity !== value.activity) return undefined;

  let options: string[] | undefined;
  if (value.options !== undefined) {
    if (
      !Array.isArray(value.options) ||
      value.options.length < MIN_SUBAGENT_ESCALATION_OPTIONS ||
      value.options.length > MAX_SUBAGENT_ESCALATION_OPTIONS
    ) {
      return undefined;
    }
    const seen = new Set<string>();
    const parsedOptions: string[] = [];
    for (const rawOption of value.options) {
      const parsedOption = sanitizeSubagentEscalationOption(rawOption);
      if (!parsedOption || seen.has(parsedOption)) return undefined;
      seen.add(parsedOption);
      parsedOptions.push(parsedOption);
    }
    options = parsedOptions;
  }

  return {
    escalationId: value.escalationId,
    runId: value.runId,
    chatId: value.chatId,
    workspaceId: value.workspaceId,
    role: value.role as SubagentSnapshotRole,
    label,
    execution: value.execution,
    kind: value.kind as SubagentEscalationBlockingKind,
    summary,
    activity: value.activity,
    ...(options ? { options } : {}),
    createdAt: value.createdAt,
    expiresAt: value.expiresAt,
  };
}
