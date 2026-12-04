import {
  isSafeSubagentIdentifier,
  isSubagentAcceptanceStatus,
  isSubagentWatchdogStatus,
  MAX_SUBAGENT_MILESTONES,
  mergeMonotonicSubagentRunUsage,
  parseSubagentRunSnapshotV2,
  parseSubagentRunUsageSummaryV2,
  parseSubagentWorktreeSummary,
  subagentAcceptanceStatusProgresses,
  subagentPendingQuestionActivity,
  subagentRunUsageTotalTokens,
  subagentWatchdogStatusProgresses,
  type SubagentAcceptanceStatus,
  type SubagentMilestoneKind,
  type SubagentRunSnapshotV2,
  type SubagentRunStateV2,
  type SubagentRunUsageSummaryV2,
  type SubagentWatchdogStatus,
  type SubagentWorktreeSummary,
} from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "../../../renderer/shared/subagent-safe-text.js";
import {
  SUBAGENT_AUTHORITY_VERSION,
  createSubagentAuthorityV2,
  type CreateSubagentAuthorityV2Input,
  type SubagentAuthorityV2,
} from "./authority-v2.js";
import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";
import {
  isSubagentOutputSchemaDigest,
  isSubagentStructuredOutputStatus,
  type SubagentStructuredOutputStatus,
} from "./subagent-structured-output.js";
import { isSubagentAcceptanceDigest } from "./subagent-acceptance-core.js";

export const MAX_BACKGROUND_EVENTS_V2 = 128;
export const MAX_BACKGROUND_STEERS_V2 = 16;
export const MAX_BACKGROUND_WAITS_V2 = 64;
export const MAX_BACKGROUND_WAIT_MS_V2 = 30_000;
export const MAX_BACKGROUND_STEER_CHARS_V2 = 8_000;
export const MAX_BACKGROUND_TASK_CHARS_V2 = 8_000;
export const MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2 = 240;
export const MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2 = 8_000;
export const MAX_BACKGROUND_ACTIVITY_CHARS_V2 = 160;

export type BackgroundSubagentTerminalStateV2 =
  | "completed"
  | "failed"
  | "timed_out"
  | "stopped"
  | "interrupted"
  | "unknown";

const TERMINAL_STATES = new Set<BackgroundSubagentTerminalStateV2>([
  "completed",
  "failed",
  "timed_out",
  "stopped",
  "interrupted",
  "unknown",
]);

const ACTIVE = new Set<SubagentRunStateV2>([
  "queued",
  "starting",
  "running",
  "needs_attention",
]);
const TRANSITIONS: Readonly<Record<string, ReadonlySet<SubagentRunStateV2>>> = {
  // A queued run whose child could not be created fails without starting.
  queued: new Set(["starting", "failed", "stopped", "interrupted"]),
  starting: new Set([
    "running",
    "failed",
    "timed_out",
    "stopped",
    "interrupted",
    "unknown",
  ]),
  running: new Set([
    "needs_attention",
    "completed",
    "failed",
    "timed_out",
    "stopped",
    "interrupted",
    "unknown",
  ]),
  needs_attention: new Set([
    "running",
    "failed",
    "timed_out",
    "stopped",
    "interrupted",
    "unknown",
  ]),
};

export interface BackgroundSubagentEventV2 {
  sequence: number;
  at: number;
  kind:
    | "accepted"
    | "transition"
    | "wait"
    | "steer"
    | "stop_requested"
    | "reconciled";
  state: SubagentRunStateV2;
}

export interface BackgroundSubagentSteerV2 {
  sequence: number;
  at: number;
  instruction: string;
  consumed: boolean;
}

export interface BackgroundSubagentRunV2 {
  version: 2;
  manifest: {
    version: 2;
    execution: "background";
    context: "fresh";
    reusableAuthority: false;
    acceptedAt: number;
    task: string;
    authority: SubagentAuthorityV2;
    /** Canonical SHA-256 hex digest of the task's outputSchema; raw schema is never persisted. */
    outputSchemaDigest?: string;
    /** Canonical SHA-256 hex digest of the resolved acceptance policy; raw commands/schemas are never persisted. */
    acceptancePolicyDigest?: string;
    /** Approved custom Markdown agent slug (never prompt body or host path). */
    customAgentName?: string;
    /** Canonical SHA-256 hex digest of the approved custom Markdown agent definition. */
    customAgentDigest?: string;
  };
  snapshot: SubagentRunSnapshotV2;
  events: BackgroundSubagentEventV2[];
  steering: BackgroundSubagentSteerV2[];
  waitCount: number;
  waitedMs: number;
  /** Sanitized, redacted terminal report (<= 8,000 chars); present only on terminal runs. */
  terminalReport?: string;
  reportTruncated?: boolean;
  noticeDelivered?: boolean;
  groupId?: string;
  resumedFromRunId?: string;
  /**
   * Explicit worktree owner run ID, set ONLY when a foreground run owning an
   * allocated managed worktree is detached to the background. Never set for
   * `resume` or `retry` (which do not inherit ancestor worktree ownership).
   */
  worktreeOwnerRunId?: string;
  /** Terminal structured output compliance outcome when `outputSchemaDigest` was set. */
  structuredOutputStatus?: SubagentStructuredOutputStatus;
  /** Closed acceptance outcome persisted monotonically; zero raw commands or findings. */
  acceptanceStatus?: SubagentAcceptanceStatus;
}

export interface BackgroundSubagentCompleteOptionsV2 {
  activity?: string;
  report?: string;
  reportTruncated?: boolean;
  noticeDelivered?: boolean;
  worktreeSummary?: SubagentWorktreeSummary;
  structuredOutputStatus?: SubagentStructuredOutputStatus;
  acceptanceStatus?: SubagentAcceptanceStatus;
  watchdogStatus?: SubagentWatchdogStatus;
  usage?: SubagentRunUsageSummaryV2;
}

export interface BackgroundSubagentStoreV2 {
  get(runId: string): Promise<BackgroundSubagentRunV2 | null>;
  put(
    run: BackgroundSubagentRunV2,
    expectedRevision: number | null,
  ): Promise<boolean>;
  list(): Promise<BackgroundSubagentRunV2[]>;
}

const AUTHORITY_KEYS = [
  "version", "grantId", "treeRootId", "runId", "depth", "authorityRevision",
  "generationId", "chatId", "workspaceId", "workspaceRevision", "ownerDocumentId",
  "providerFingerprint", "modelFingerprint", "contextRevision", "execution", "context",
  "thinkingLevel", "capabilities", "budgets", "expiresAt",
] as const;
const EVENT_KINDS = new Set<BackgroundSubagentEventV2["kind"]>([
  "accepted", "transition", "wait", "steer", "stop_requested", "reconciled",
]);
const RUN_STATES = new Set<SubagentRunStateV2>([
  "queued", "starting", "running", "needs_attention", "completed", "failed",
  "timed_out", "stopped", "interrupted", "unknown",
]);

function exact(value: Record<string, unknown>, required: readonly string[], optional: readonly string[] = []): boolean {
  const keys = Object.keys(value);
  return required.every((key) => key in value) && keys.every((key) => required.includes(key) || optional.includes(key)) && keys.length >= required.length && keys.length <= required.length + optional.length;
}

function parseBackgroundAuthority(value: unknown): SubagentAuthorityV2 | undefined {
  if (!record(value) || !exact(value, AUTHORITY_KEYS, ["parentRunId"])) return undefined;
  try {
    const authority = createSubagentAuthorityV2(value as unknown as CreateSubagentAuthorityV2Input);
    assertBackgroundAuthority(authority);
    return authority;
  } catch {
    return undefined;
  }
}

/** Strict private parser used before any background record crosses durable storage. */
export function parseBackgroundSubagentRunV2(value: unknown): BackgroundSubagentRunV2 | undefined {
  if (
    !record(value) ||
    !exact(
      value,
      ["version", "manifest", "snapshot", "events", "steering", "waitCount", "waitedMs"],
      [
        "terminalReport",
        "reportTruncated",
        "noticeDelivered",
        "groupId",
        "resumedFromRunId",
        "worktreeOwnerRunId",
        "structuredOutputStatus",
        "acceptanceStatus",
      ],
    ) ||
    value.version !== 2 ||
    !record(value.manifest) ||
    !exact(
      value.manifest,
      ["version", "execution", "context", "reusableAuthority", "acceptedAt", "task", "authority"],
      ["outputSchemaDigest", "acceptancePolicyDigest", "customAgentName", "customAgentDigest"],
    ) ||
    value.manifest.version !== 2 || value.manifest.execution !== "background" ||
    value.manifest.context !== "fresh" || value.manifest.reusableAuthority !== false ||
    typeof value.manifest.acceptedAt !== "number" || !Number.isFinite(value.manifest.acceptedAt) || value.manifest.acceptedAt < 0 ||
    !bounded(value.manifest.task, MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2) || sanitizeSubagentText(value.manifest.task) !== value.manifest.task ||
    (value.manifest.outputSchemaDigest !== undefined && !isSubagentOutputSchemaDigest(value.manifest.outputSchemaDigest)) ||
    (value.manifest.acceptancePolicyDigest !== undefined && !isSubagentAcceptanceDigest(value.manifest.acceptancePolicyDigest)) ||
    (value.manifest.customAgentName !== undefined &&
      (typeof value.manifest.customAgentName !== "string" ||
        !/^[a-z0-9][a-z0-9_-]{0,63}$/u.test(value.manifest.customAgentName))) ||
    (value.manifest.customAgentDigest !== undefined && !isSubagentAcceptanceDigest(value.manifest.customAgentDigest)) ||
    ((value.manifest.customAgentName === undefined) !== (value.manifest.customAgentDigest === undefined)) ||
    !Array.isArray(value.events) || value.events.length < 1 || value.events.length > MAX_BACKGROUND_EVENTS_V2 ||
    !Array.isArray(value.steering) || value.steering.length > MAX_BACKGROUND_STEERS_V2 ||
    !Number.isSafeInteger(value.waitCount) || (value.waitCount as number) < 0 || (value.waitCount as number) > MAX_BACKGROUND_WAITS_V2 ||
    !Number.isSafeInteger(value.waitedMs) || (value.waitedMs as number) < 0 || (value.waitedMs as number) > MAX_BACKGROUND_WAITS_V2 * MAX_BACKGROUND_WAIT_MS_V2
  ) return undefined;
  const authority = parseBackgroundAuthority(value.manifest.authority);
  const snapshot = parseSubagentRunSnapshotV2(value.snapshot);
  if (
    !authority || !snapshot || snapshot.execution !== "background" || snapshot.context !== "fresh" ||
    snapshot.runId !== authority.runId || snapshot.generationId !== authority.generationId ||
    snapshot.chatId !== authority.chatId || snapshot.workspaceId !== authority.workspaceId ||
    snapshot.authorityRevision !== authority.authorityRevision || snapshot.taskPreview !== value.manifest.task
  ) return undefined;
  const isTerminal = !ACTIVE.has(snapshot.state);
  if (
    (value.terminalReport !== undefined &&
      (!isTerminal ||
        !bounded(value.terminalReport, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2) ||
        sanitizeSubagentText(value.terminalReport) !== value.terminalReport)) ||
    (value.reportTruncated !== undefined &&
      (typeof value.reportTruncated !== "boolean" ||
        (value.reportTruncated && (!isTerminal || value.terminalReport === undefined)))) ||
    (value.noticeDelivered !== undefined &&
      (typeof value.noticeDelivered !== "boolean" || (value.noticeDelivered && !isTerminal))) ||
    (value.groupId !== undefined && !isSafeSubagentIdentifier(value.groupId)) ||
    (value.resumedFromRunId !== undefined &&
      (!isSafeSubagentIdentifier(value.resumedFromRunId) ||
        value.resumedFromRunId === snapshot.runId)) ||
    (value.worktreeOwnerRunId !== undefined &&
      (!isSafeSubagentIdentifier(value.worktreeOwnerRunId) ||
        value.worktreeOwnerRunId === snapshot.runId)) ||
    (value.structuredOutputStatus !== undefined &&
      (!isTerminal ||
        (value.manifest.outputSchemaDigest === undefined &&
          value.manifest.acceptancePolicyDigest === undefined) ||
        !isSubagentStructuredOutputStatus(value.structuredOutputStatus))) ||
    (value.acceptanceStatus !== undefined &&
      !isSubagentAcceptanceStatus(value.acceptanceStatus))
  ) {
    return undefined;
  }
  const events: BackgroundSubagentEventV2[] = [];
  let previousEventSequence = 0;
  for (let index = 0; index < value.events.length; index += 1) {
    const item = value.events[index];
    if (!record(item) || !exact(item, ["sequence", "at", "kind", "state"]) ||
      !Number.isSafeInteger(item.sequence) || (item.sequence as number) < 1 ||
      (index > 0 && item.sequence !== previousEventSequence + 1) ||
      typeof item.at !== "number" || !Number.isFinite(item.at) || item.at < 0 ||
      !EVENT_KINDS.has(item.kind as BackgroundSubagentEventV2["kind"]) || !RUN_STATES.has(item.state as SubagentRunStateV2)
    ) return undefined;
    previousEventSequence = item.sequence as number;
    events.push({ sequence: item.sequence as number, at: item.at, kind: item.kind as BackgroundSubagentEventV2["kind"], state: item.state as SubagentRunStateV2 });
  }
  const steering: BackgroundSubagentSteerV2[] = [];
  for (let index = 0; index < value.steering.length; index += 1) {
    const item = value.steering[index];
    if (!record(item) || !exact(item, ["sequence", "at", "instruction", "consumed"]) ||
      item.sequence !== index + 1 || typeof item.at !== "number" || !Number.isFinite(item.at) || item.at < 0 ||
      !bounded(item.instruction, MAX_BACKGROUND_STEER_CHARS_V2) || sanitizeSubagentText(item.instruction) !== item.instruction || typeof item.consumed !== "boolean"
    ) return undefined;
    steering.push({ sequence: item.sequence, at: item.at, instruction: item.instruction, consumed: item.consumed });
  }
  return {
    version: 2,
    manifest: {
      version: 2,
      execution: "background",
      context: "fresh",
      reusableAuthority: false,
      acceptedAt: value.manifest.acceptedAt,
      task: value.manifest.task,
      authority,
      ...(value.manifest.outputSchemaDigest === undefined
        ? {}
        : { outputSchemaDigest: value.manifest.outputSchemaDigest }),
      ...(value.manifest.acceptancePolicyDigest === undefined
        ? {}
        : { acceptancePolicyDigest: value.manifest.acceptancePolicyDigest }),
      ...(value.manifest.customAgentName === undefined
        ? {}
        : { customAgentName: value.manifest.customAgentName }),
      ...(value.manifest.customAgentDigest === undefined
        ? {}
        : { customAgentDigest: value.manifest.customAgentDigest }),
    },
    snapshot,
    events,
    steering,
    waitCount: value.waitCount as number,
    waitedMs: value.waitedMs as number,
    ...(value.terminalReport === undefined ? {} : { terminalReport: value.terminalReport }),
    ...(value.reportTruncated === undefined ? {} : { reportTruncated: value.reportTruncated }),
    ...(value.noticeDelivered === undefined ? {} : { noticeDelivered: value.noticeDelivered }),
    ...(value.groupId === undefined ? {} : { groupId: value.groupId }),
    ...(value.resumedFromRunId === undefined ? {} : { resumedFromRunId: value.resumedFromRunId }),
    ...(value.worktreeOwnerRunId === undefined
      ? {}
      : { worktreeOwnerRunId: value.worktreeOwnerRunId }),
    ...(value.structuredOutputStatus === undefined
      ? {}
      : { structuredOutputStatus: value.structuredOutputStatus }),
    ...(value.acceptanceStatus === undefined
      ? {}
      : { acceptanceStatus: value.acceptanceStatus }),
  };
}

export interface BackgroundSubagentHooksV2 {
  stop?(
    runId: string,
    reason: "explicit" | "chat_deleted" | "workspace_revoked" | "shutdown",
  ): void;
  steer?(runId: string): void;
}

export interface BackgroundSubagentManagementRequestV2 {
  version: 2;
  action: "status" | "wait" | "stop" | "steer";
  runId: string;
  chatId: string;
  workspaceId: string;
  /** Optional document pin; omitted for reload-resilient chat-scoped proofs. */
  ownerDocumentId?: string;
  authorityRevision: number;
  expectedRevision: number;
  timeoutMs?: number;
  instruction?: string;
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function bounded(value: unknown, maximum = 256): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= maximum &&
    !value.includes("\0")
  );
}

export function parseBackgroundSubagentManagementRequestV2(
  value: unknown,
): BackgroundSubagentManagementRequestV2 {
  if (!record(value))
    throw new Error("Invalid background subagent management request.");
  const required = [
    "version",
    "action",
    "runId",
    "chatId",
    "workspaceId",
    "authorityRevision",
    "expectedRevision",
    ...(value.action === "wait"
      ? ["timeoutMs"]
      : value.action === "steer"
        ? ["instruction"]
        : []),
  ];
  if (
    value.version !== SUBAGENT_AUTHORITY_VERSION ||
    !["status", "wait", "stop", "steer"].includes(String(value.action)) ||
    !exact(value, required, ["ownerDocumentId"]) ||
    ![value.runId, value.chatId, value.workspaceId].every(
      isSafeSubagentIdentifier,
    ) ||
    (value.ownerDocumentId !== undefined && !bounded(value.ownerDocumentId)) ||
    !Number.isSafeInteger(value.authorityRevision) ||
    (value.authorityRevision as number) < 1 ||
    !Number.isSafeInteger(value.expectedRevision) ||
    (value.expectedRevision as number) < 1 ||
    (value.action === "wait" &&
      (!Number.isSafeInteger(value.timeoutMs) ||
        (value.timeoutMs as number) < 0 ||
        (value.timeoutMs as number) > MAX_BACKGROUND_WAIT_MS_V2)) ||
    (value.action === "steer" &&
      (!bounded(value.instruction, MAX_BACKGROUND_STEER_CHARS_V2) ||
        !(value.instruction as string).trim()))
  ) {
    throw new Error("Invalid background subagent management request fields.");
  }
  return { ...value } as unknown as BackgroundSubagentManagementRequestV2;
}

function assertBackgroundAuthority(authority: SubagentAuthorityV2): void {
  const capabilities = authority.capabilities;
  if (
    authority.execution !== "background" ||
    authority.context !== "fresh" ||
    authority.depth !== 1 ||
    authority.parentRunId !== undefined ||
    authority.treeRootId !== authority.runId ||
    capabilities.delegation
  ) {
    throw new Error(
      "Background subagent authority must be fresh, depth-1, and non-delegating.",
    );
  }
}

function safeVisible(value: unknown, maximum: number, field: string): string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > maximum
  ) {
    throw new Error(`Invalid background ${field}.`);
  }
  const safe = sanitizeSubagentText(value);
  if (!safe.trim()) throw new Error(`Invalid background ${field}.`);
  return safe;
}

function stripSingleLineControls(value: string): string {
  let out = "";
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code <= 31 || (code >= 127 && code <= 159) || code === 0x2028 || code === 0x2029) {
      out += " ";
    } else {
      out += value[index];
    }
  }
  return out;
}

/**
 * Project any activity text into a single-line, snapshot-safe string (`<= 160`
 * chars, no control chars, idempotent under `sanitizeSubagentSnapshotText`)
 * guaranteed to pass `parseSubagentRunSnapshotV2`.
 */
export function projectBackgroundActivityV2(
  value: unknown,
  fallback = "Background work updated.",
): string {
  const safeFallback =
    typeof fallback === "string" &&
    fallback.trim().length > 0 &&
    fallback.length <= MAX_BACKGROUND_ACTIVITY_CHARS_V2 &&
    sanitizeSubagentSnapshotText(fallback) === fallback
      ? fallback
      : "Background work updated.";
  if (typeof value !== "string" || value.trim().length === 0) return safeFallback;
  const marker = "...";
  let safe = sanitizeSubagentSnapshotText(
    collapseSubagentTextToSingleLine(stripSingleLineControls(value)),
  ).trim();
  for (
    let attempt = 0;
    attempt < 8 && safe.length > MAX_BACKGROUND_ACTIVITY_CHARS_V2;
    attempt += 1
  ) {
    let end = Math.max(0, MAX_BACKGROUND_ACTIVITY_CHARS_V2 - marker.length);
    if (end > 0 && /[\uD800-\uDBFF]/u.test(safe[end - 1]!)) end -= 1;
    safe = sanitizeSubagentSnapshotText(`${safe.slice(0, end)}${marker}`).trim();
  }
  if (
    !safe ||
    safe.length > MAX_BACKGROUND_ACTIVITY_CHARS_V2 ||
    sanitizeSubagentSnapshotText(safe) !== safe
  ) {
    return safeFallback;
  }
  return safe;
}

/** Validate and sanitize an in-memory background task (up to 8,000 chars). */
export function sanitizeBackgroundTaskV2(value: unknown): string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > MAX_BACKGROUND_TASK_CHARS_V2 ||
    value.includes("\0")
  ) {
    throw new Error("Invalid background task.");
  }
  const safe = sanitizeSubagentText(value);
  if (!safe.trim()) throw new Error("Invalid background task.");
  return safe;
}

/** Project a sanitized background task into a <=240-char snapshot/manifest preview. */
export function projectBackgroundTaskPreviewV2(fullTask: string): string {
  const marker = "...";
  let safe = sanitizeSubagentSnapshotText(
    collapseSubagentTextToSingleLine(fullTask),
  ).trim();
  for (
    let attempt = 0;
    attempt < 8 && safe.length > MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2;
    attempt += 1
  ) {
    let end = Math.max(0, MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2 - marker.length);
    if (end > 0 && /[\uD800-\uDBFF]/u.test(safe[end - 1]!)) end -= 1;
    safe = sanitizeSubagentSnapshotText(`${safe.slice(0, end)}${marker}`).trim();
  }
  if (
    !safe ||
    safe.length > MAX_BACKGROUND_TASK_PREVIEW_CHARS_V2 ||
    sanitizeSubagentText(safe) !== safe
  ) {
    return "Background task";
  }
  return safe;
}

/** Sanitize, redact, and bound a terminal background report to <=8,000 chars. */
export function projectBackgroundTerminalReportV2(report: string): {
  terminalReport?: string;
  reportTruncated: boolean;
} {
  if (typeof report !== "string") return { reportTruncated: false };
  const withoutNul = report.replace(/\0/gu, "");
  let safe = sanitizeSubagentText(withoutNul);
  if (!safe.trim()) return { reportTruncated: false };
  if (safe.length <= MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2) {
    return { terminalReport: safe, reportTruncated: false };
  }
  const marker = "\n\n... [truncated] ...";
  for (
    let attempt = 0;
    attempt < 8 && safe.length > MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2;
    attempt += 1
  ) {
    let end = Math.max(0, MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2 - marker.length);
    if (end > 0 && /[\uD800-\uDBFF]/u.test(safe[end - 1]!)) end -= 1;
    safe = sanitizeSubagentText(`${safe.slice(0, end)}${marker}`);
  }
  if (
    !safe.trim() ||
    safe.length > MAX_BACKGROUND_TERMINAL_REPORT_CHARS_V2 ||
    sanitizeSubagentText(safe) !== safe
  ) {
    return { terminalReport: "[REDACTED TEXT]", reportTruncated: true };
  }
  return { terminalReport: safe, reportTruncated: true };
}

function copy(run: BackgroundSubagentRunV2): BackgroundSubagentRunV2 {
  return structuredClone(run);
}

function event(
  run: BackgroundSubagentRunV2,
  kind: BackgroundSubagentEventV2["kind"],
  at: number,
  required = false,
): BackgroundSubagentEventV2[] {
  const next = {
    sequence: (run.events[run.events.length - 1]?.sequence ?? 0) + 1,
    at,
    kind,
    state: run.snapshot.state,
  };
  if (run.events.length >= MAX_BACKGROUND_EVENTS_V2) {
    if (!required) throw new Error("Background event ledger is full.");
    return [...run.events.slice(1), next];
  }
  return [...run.events, next];
}

export class BackgroundSubagentLifecycleV2 {
  /** Full sanitized task (<= 8,000 chars) kept in memory only; never persisted to disk. */
  private readonly fullTasks = new Map<string, string>();

  constructor(
    private readonly store: BackgroundSubagentStoreV2,
    private readonly hooks: BackgroundSubagentHooksV2 = {},
    private readonly now: () => number = Date.now,
  ) {}

  /** In-memory full task for an active accepted run, or undefined if not held. */
  fullTask(runId: string): string | undefined {
    return this.fullTasks.get(runId);
  }

  async accept(input: {
    authority: SubagentAuthorityV2;
    snapshot: SubagentRunSnapshotV2;
    task: string;
    groupId?: string;
    resumedFromRunId?: string;
    worktreeOwnerRunId?: string;
    outputSchemaDigest?: string;
    acceptancePolicyDigest?: string;
    customAgentName?: string;
    customAgentDigest?: string;
  }): Promise<{
    accepted: true;
    runId: string;
    revision: number;
    state: "queued";
  }> {
    assertBackgroundAuthority(input.authority);
    const { snapshot, authority } = input;
    const acceptedAt = this.now();
    const fullTask = sanitizeBackgroundTaskV2(input.task);
    const taskPreview = projectBackgroundTaskPreviewV2(fullTask);
    if (
      (input.groupId !== undefined && !isSafeSubagentIdentifier(input.groupId)) ||
      (input.resumedFromRunId !== undefined &&
        (!isSafeSubagentIdentifier(input.resumedFromRunId) ||
          input.resumedFromRunId === authority.runId)) ||
      (input.worktreeOwnerRunId !== undefined &&
        (!isSafeSubagentIdentifier(input.worktreeOwnerRunId) ||
          input.worktreeOwnerRunId === authority.runId)) ||
      (input.outputSchemaDigest !== undefined &&
        !isSubagentOutputSchemaDigest(input.outputSchemaDigest)) ||
      (input.acceptancePolicyDigest !== undefined &&
        !isSubagentAcceptanceDigest(input.acceptancePolicyDigest)) ||
      (input.customAgentName !== undefined &&
        !/^[a-z0-9][a-z0-9_-]{0,63}$/u.test(input.customAgentName)) ||
      (input.customAgentDigest !== undefined &&
        !isSubagentAcceptanceDigest(input.customAgentDigest)) ||
      ((input.customAgentName === undefined) !== (input.customAgentDigest === undefined))
    ) {
      throw new Error("Invalid background launch metadata.");
    }
    const parsedSnapshot = parseSubagentRunSnapshotV2({
      ...snapshot,
      label: safeVisible(snapshot.label, 80, "label"),
      taskPreview,
      ...(snapshot.activity === undefined
        ? {}
        : { activity: safeVisible(snapshot.activity, 512, "activity") }),
    });
    if (
      !parsedSnapshot ||
      parsedSnapshot.execution !== "background" ||
      parsedSnapshot.context !== "fresh" ||
      parsedSnapshot.state !== "queued" ||
      parsedSnapshot.finishedAt !== undefined ||
      parsedSnapshot.depth !== 1 ||
      parsedSnapshot.parentRunId !== undefined ||
      authority.expiresAt <= acceptedAt ||
      parsedSnapshot.runId !== authority.runId ||
      parsedSnapshot.generationId !== authority.generationId ||
      parsedSnapshot.chatId !== authority.chatId ||
      parsedSnapshot.workspaceId !== authority.workspaceId ||
      parsedSnapshot.authorityRevision !== authority.authorityRevision
    )
      throw new Error("Invalid or duplicate background launch acceptance.");
    const run: BackgroundSubagentRunV2 = {
      version: 2,
      manifest: {
        version: 2,
        execution: "background",
        context: "fresh",
        reusableAuthority: false,
        acceptedAt,
        task: taskPreview,
        authority,
        ...(input.outputSchemaDigest === undefined
          ? {}
          : { outputSchemaDigest: input.outputSchemaDigest }),
        ...(input.acceptancePolicyDigest === undefined
          ? {}
          : { acceptancePolicyDigest: input.acceptancePolicyDigest }),
        ...(input.customAgentName === undefined
          ? {}
          : { customAgentName: input.customAgentName }),
        ...(input.customAgentDigest === undefined
          ? {}
          : { customAgentDigest: input.customAgentDigest }),
      },
      snapshot: parsedSnapshot,
      events: [],
      steering: [],
      waitCount: 0,
      waitedMs: 0,
      ...(input.groupId === undefined ? {} : { groupId: input.groupId }),
      ...(input.resumedFromRunId === undefined
        ? {}
        : { resumedFromRunId: input.resumedFromRunId }),
      ...(input.worktreeOwnerRunId === undefined
        ? {}
        : { worktreeOwnerRunId: input.worktreeOwnerRunId }),
    };
    run.events = event(run, "accepted", acceptedAt);
    if (!(await this.store.put(copy(run), null)))
      throw new Error("Duplicate background launch acceptance.");
    this.fullTasks.set(parsedSnapshot.runId, fullTask);
    return {
      accepted: true,
      runId: snapshot.runId,
      revision: snapshot.revision,
      state: "queued",
    };
  }

  private async owned(
    request: BackgroundSubagentManagementRequestV2,
  ): Promise<BackgroundSubagentRunV2> {
    const run = await this.store.get(request.runId);
    const authority = run?.manifest.authority;
    if (
      !run ||
      !authority ||
      authority.chatId !== request.chatId ||
      authority.workspaceId !== request.workspaceId ||
      (request.ownerDocumentId !== undefined &&
        authority.ownerDocumentId !== request.ownerDocumentId) ||
      authority.authorityRevision !== request.authorityRevision ||
      run.snapshot.revision !== request.expectedRevision
    ) {
      throw new Error("Background subagent ownership or revision changed.");
    }
    return copy(run);
  }

  async manage(value: unknown): Promise<BackgroundSubagentRunV2> {
    const request = parseBackgroundSubagentManagementRequestV2(value);
    const run = await this.owned(request);
    if (request.action === "status") return run;
    if (request.action === "stop" && !ACTIVE.has(run.snapshot.state)) {
      return run;
    }
    const at = this.now();
    if (request.action === "wait") {
      if (run.waitCount >= MAX_BACKGROUND_WAITS_V2)
        throw new Error("Background wait ledger is full.");
      run.waitCount += 1;
      run.waitedMs += request.timeoutMs!;
      run.snapshot = {
        ...run.snapshot,
        revision: run.snapshot.revision + 1,
        updatedAt: Math.max(run.snapshot.updatedAt, at),
      };
      run.events = event(run, "wait", at);
    } else if (request.action === "steer") {
      if (
        run.snapshot.state !== "running" &&
        run.snapshot.state !== "needs_attention"
      )
        throw new Error(
          "Background run cannot be steered in its current state.",
        );
      if (run.steering.length >= MAX_BACKGROUND_STEERS_V2)
        throw new Error("Background steering ledger is full.");
      run.steering.push({
        sequence: run.steering.length + 1,
        at,
        instruction: safeVisible(
          request.instruction,
          MAX_BACKGROUND_STEER_CHARS_V2,
          "steering instruction",
        ),
        consumed: false,
      });
      run.snapshot = {
        ...run.snapshot,
        revision: run.snapshot.revision + 1,
        updatedAt: Math.max(run.snapshot.updatedAt, at),
      };
      run.events = event(run, "steer", at);
    } else {
      run.events = event(run, "stop_requested", at, true);
      this.setState(run, "stopped", "Stopped by owner.", at);
    }
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    if (!ACTIVE.has(run.snapshot.state)) {
      this.fullTasks.delete(run.snapshot.runId);
    }
    try {
      if (request.action === "steer") this.hooks.steer?.(run.snapshot.runId);
      if (request.action === "stop" && run.snapshot.state === "stopped") {
        this.hooks.stop?.(run.snapshot.runId, "explicit");
      }
    } catch {
      await this.recordHookFailure(run);
    }
    return run;
  }

  async transition(
    value: unknown,
    next: SubagentRunStateV2,
    activity: string,
  ): Promise<BackgroundSubagentRunV2> {
    const request = parseBackgroundSubagentManagementRequestV2(value);
    if (request.action !== "status")
      throw new Error("A status ownership proof is required for transition.");
    const run = await this.owned(request);
    if (!TRANSITIONS[run.snapshot.state]?.has(next))
      throw new Error("Invalid background subagent state transition.");
    const at = this.now();
    if (
      (next === "starting" || next === "running") &&
      run.manifest.authority.expiresAt <= at
    ) {
      throw new Error(
        "Background subagent authority expired before execution transition.",
      );
    }
    this.setState(
      run,
      next,
      // A waiting child surfaces its own pending question; the shared
      // normalizer bounds and redacts it, falling back to generic copy.
      next === "needs_attention"
        ? subagentPendingQuestionActivity(activity)
        : safeVisible(activity, 512, "activity"),
      at,
    );
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    if (!ACTIVE.has(run.snapshot.state)) {
      this.fullTasks.delete(run.snapshot.runId);
    }
    return run;
  }

  /**
   * Persist a bounded `progress_update` activity update on a running background
   * subagent without rewriting its state transition table or consuming event
   * ledger slots.
   */
  async updateActivity(
    value: unknown,
    activity: string,
  ): Promise<BackgroundSubagentRunV2> {
    const request = parseBackgroundSubagentManagementRequestV2(value);
    if (request.action !== "status") {
      throw new Error("A status ownership proof is required to update activity.");
    }
    const run = await this.owned(request);
    if (run.snapshot.state !== "running") {
      throw new Error("Only running background subagents may record progress updates.");
    }
    const at = this.now();
    if (!Number.isFinite(at) || at < run.snapshot.updatedAt) {
      throw new Error("Background lifecycle clock moved backwards.");
    }
    const nextActivity = projectBackgroundActivityV2(
      safeVisible(activity, 512, "activity"),
      "Background work running.",
    );
    run.snapshot = {
      ...run.snapshot,
      revision: run.snapshot.revision + 1,
      activity: nextActivity,
      updatedAt: at,
    };
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    return run;
  }

  /**
   * Durably record verification milestone (`"verifying"`) and/or monotonic
   * `acceptanceStatus` progression while the background run is active.
   */
  async recordVerificationProgress(
    value: unknown,
    update: {
      readonly activity?: string;
      readonly milestone?: SubagentMilestoneKind;
      readonly acceptanceStatus?: SubagentAcceptanceStatus;
      readonly watchdogStatus?: SubagentWatchdogStatus;
    },
  ): Promise<BackgroundSubagentRunV2> {
    const request = parseBackgroundSubagentManagementRequestV2(value);
    if (request.action !== "status") {
      throw new Error("A status ownership proof is required to update acceptance progress.");
    }
    const run = await this.owned(request);
    if (!ACTIVE.has(run.snapshot.state)) {
      throw new Error("Only active background subagents may update acceptance progress.");
    }
    const at = this.now();
    if (!Number.isFinite(at) || at < run.snapshot.updatedAt) {
      throw new Error("Background lifecycle clock moved backwards.");
    }
    if (
      update.acceptanceStatus !== undefined &&
      (!isSubagentAcceptanceStatus(update.acceptanceStatus) ||
        !subagentAcceptanceStatusProgresses(run.snapshot.acceptanceStatus, update.acceptanceStatus))
    ) {
      throw new Error("Invalid background acceptance status transition.");
    }
    if (
      update.watchdogStatus !== undefined &&
      (!isSubagentWatchdogStatus(update.watchdogStatus) ||
        !subagentWatchdogStatusProgresses(run.snapshot.watchdogStatus, update.watchdogStatus))
    ) {
      throw new Error("Invalid background watchdog status transition.");
    }
    const currentMilestones = run.snapshot.milestones ?? [];
    const nextMilestones =
      update.milestone !== undefined &&
      currentMilestones[currentMilestones.length - 1] !== update.milestone &&
      currentMilestones.length < MAX_SUBAGENT_MILESTONES
        ? [...currentMilestones, update.milestone]
        : currentMilestones;
    const nextActivity =
      update.activity !== undefined
        ? projectBackgroundActivityV2(
            safeVisible(update.activity, 512, "activity"),
            run.snapshot.activity ?? "Verifying acceptance checks.",
          )
        : run.snapshot.activity;
    run.snapshot = {
      ...run.snapshot,
      revision: run.snapshot.revision + 1,
      ...(nextActivity === undefined ? {} : { activity: nextActivity }),
      ...(nextMilestones.length > 0 ? { milestones: nextMilestones } : {}),
      ...(update.acceptanceStatus === undefined
        ? {}
        : { acceptanceStatus: update.acceptanceStatus }),
      ...(update.watchdogStatus === undefined
        ? {}
        : { watchdogStatus: update.watchdogStatus }),
      updatedAt: at,
    };
    if (update.acceptanceStatus !== undefined) {
      run.acceptanceStatus = update.acceptanceStatus;
    }
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    return run;
  }

  /**
   * Atomically transition an active background run to a terminal outcome and
   * persist its sanitized terminal report in a single store CAS.
   */
  async complete(
    value: unknown,
    outcome: BackgroundSubagentTerminalStateV2,
    options: BackgroundSubagentCompleteOptionsV2 = {},
  ): Promise<BackgroundSubagentRunV2> {
    if (!TERMINAL_STATES.has(outcome)) {
      throw new Error("Invalid background subagent terminal outcome.");
    }
    const request = parseBackgroundSubagentManagementRequestV2(value);
    if (request.action !== "status") {
      throw new Error("A status ownership proof is required for completion.");
    }
    const run = await this.owned(request);
    if (!TRANSITIONS[run.snapshot.state]?.has(outcome)) {
      throw new Error("Invalid background subagent state transition.");
    }
    const at = this.now();
    const defaultActivity =
      outcome === "completed"
        ? "Background work completed."
        : outcome === "timed_out"
          ? "Background work timed out."
          : outcome === "stopped"
            ? "Stopped by owner."
            : outcome === "interrupted"
              ? "Background work interrupted."
              : outcome === "unknown"
                ? "Background work outcome could not be proven."
                : "Background work failed.";
    const projected =
      options.report !== undefined
        ? projectBackgroundTerminalReportV2(options.report)
        : { reportTruncated: false };
    if (projected.terminalReport !== undefined) {
      run.terminalReport = projected.terminalReport;
      run.reportTruncated = projected.reportTruncated || options.reportTruncated === true;
    } else {
      delete run.terminalReport;
      delete run.reportTruncated;
    }
    run.noticeDelivered = options.noticeDelivered === true;
    if (options.structuredOutputStatus !== undefined) {
      if (
        (run.manifest.outputSchemaDigest === undefined &&
          run.manifest.acceptancePolicyDigest === undefined) ||
        !isSubagentStructuredOutputStatus(options.structuredOutputStatus)
      ) {
        throw new Error("Invalid background structured output status.");
      }
      run.structuredOutputStatus = options.structuredOutputStatus;
    } else {
      delete run.structuredOutputStatus;
    }
    if (options.acceptanceStatus !== undefined) {
      if (
        !isSubagentAcceptanceStatus(options.acceptanceStatus) ||
        !subagentAcceptanceStatusProgresses(run.snapshot.acceptanceStatus, options.acceptanceStatus)
      ) {
        throw new Error("Invalid background acceptance status.");
      }
      run.acceptanceStatus = options.acceptanceStatus;
      run.snapshot = {
        ...run.snapshot,
        acceptanceStatus: options.acceptanceStatus,
      };
    }
    if (options.watchdogStatus !== undefined) {
      if (
        !isSubagentWatchdogStatus(options.watchdogStatus) ||
        !subagentWatchdogStatusProgresses(run.snapshot.watchdogStatus, options.watchdogStatus)
      ) {
        throw new Error("Invalid background watchdog status.");
      }
      run.snapshot = {
        ...run.snapshot,
        watchdogStatus: options.watchdogStatus,
      };
    }
    if (options.worktreeSummary !== undefined) {
      const parsedSummary = parseSubagentWorktreeSummary(options.worktreeSummary);
      if (!parsedSummary) {
        throw new Error("Invalid background worktree summary.");
      }
      run.snapshot = {
        ...run.snapshot,
        worktreeSummary: parsedSummary,
      };
    }
    if (options.usage !== undefined) {
      const parsedUsage = parseSubagentRunUsageSummaryV2(options.usage);
      if (!parsedUsage) {
        throw new Error("Invalid background usage summary.");
      }
      const mergedUsage = mergeMonotonicSubagentRunUsage(run.snapshot.usage, parsedUsage);
      run.snapshot = {
        ...run.snapshot,
        turns: Math.max(run.snapshot.turns, mergedUsage.turns),
        tokens: Math.max(run.snapshot.tokens, subagentRunUsageTotalTokens(mergedUsage)),
        usage: mergedUsage,
      };
    }
    this.setState(
      run,
      outcome,
      projectBackgroundActivityV2(options.activity ?? defaultActivity, defaultActivity),
      at,
    );
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    this.fullTasks.delete(run.snapshot.runId);
    return run;
  }

  /**
   * Monotonically mark a terminal background run's completion notice as
   * delivered (`false/undefined -> true`) via a single CAS.
   */
  async markNoticeDelivered(
    value: unknown,
  ): Promise<{ run: BackgroundSubagentRunV2; changed: boolean }> {
    const request = parseBackgroundSubagentManagementRequestV2(value);
    if (request.action !== "status") {
      throw new Error("A status ownership proof is required for notice delivery.");
    }
    const run = await this.owned(request);
    if (ACTIVE.has(run.snapshot.state)) {
      throw new Error("Active background run cannot mark notice delivered.");
    }
    if (run.noticeDelivered === true) {
      return { run, changed: false };
    }
    run.noticeDelivered = true;
    run.snapshot = {
      ...run.snapshot,
      revision: run.snapshot.revision + 1,
    };
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    return { run, changed: true };
  }

  /**
   * Monotonically record a terminal background run's worktree as `"discarded"`
   * via a single CAS after the worktree manager completes removal.
   */
  async markWorktreeDiscarded(
    value: unknown,
    worktreeSummary: SubagentWorktreeSummary,
  ): Promise<BackgroundSubagentRunV2> {
    const request = parseBackgroundSubagentManagementRequestV2(value);
    if (request.action !== "status") {
      throw new Error("A status ownership proof is required to update worktree disposition.");
    }
    const parsedSummary = parseSubagentWorktreeSummary(worktreeSummary);
    if (!parsedSummary || parsedSummary.disposition !== "discarded") {
      throw new Error("Invalid discarded worktree summary.");
    }
    const run = await this.owned(request);
    if (ACTIVE.has(run.snapshot.state)) {
      throw new Error("Active background run cannot discard its worktree.");
    }
    run.snapshot = {
      ...run.snapshot,
      revision: run.snapshot.revision + 1,
      worktreeSummary: parsedSummary,
    };
    if (!(await this.store.put(copy(run), request.expectedRevision))) {
      throw new Error(
        "Background subagent revision changed before persistence.",
      );
    }
    return run;
  }

  private setState(
    run: BackgroundSubagentRunV2,
    state: SubagentRunStateV2,
    activity: string,
    at: number,
  ): void {
    if (!Number.isFinite(at) || at < run.snapshot.updatedAt)
      throw new Error("Background lifecycle clock moved backwards.");
    const fallbackActivity =
      state === "completed"
        ? "Background work completed."
        : state === "timed_out"
          ? "Background work timed out."
          : state === "stopped"
            ? "Stopped by owner."
            : state === "interrupted"
              ? "Background work interrupted."
              : state === "unknown"
                ? "Background work outcome could not be proven."
                : state === "failed"
                  ? "Background work failed."
                  : state === "needs_attention"
                    ? "Needs attention."
                    : "Running in the background.";
    run.snapshot = {
      ...run.snapshot,
      revision: run.snapshot.revision + 1,
      state,
      activity: projectBackgroundActivityV2(activity, fallbackActivity),
      updatedAt: at,
      ...(ACTIVE.has(state) ? { finishedAt: undefined } : { finishedAt: at }),
    };
    run.events = event(
      run,
      state === "interrupted" ? "reconciled" : "transition",
      at,
      state === "stopped" || state === "interrupted" || state === "unknown",
    );
  }

  private async recordHookFailure(run: BackgroundSubagentRunV2): Promise<void> {
    this.fullTasks.delete(run.snapshot.runId);
    const expectedRevision = run.snapshot.revision;
    this.setState(
      run,
      "unknown",
      "Lifecycle hook outcome could not be proven.",
      this.now(),
    );
    if (await this.store.put(copy(run), expectedRevision)) return;
    const current = await this.store.get(run.snapshot.runId);
    if (!current || !ACTIVE.has(current.snapshot.state)) return;
    const retryRevision = current.snapshot.revision;
    this.setState(
      current,
      "unknown",
      "Lifecycle hook outcome could not be proven.",
      this.now(),
    );
    if (!(await this.store.put(copy(current), retryRevision))) {
      throw new Error("Background hook ambiguity could not be persisted.");
    }
  }

  async reconcileStartup(): Promise<number> {
    return this.terminate(
      "shutdown",
      "interrupted",
      "Interrupted after Aiden restarted.",
    );
  }
  async chatDeleted(chatId: string): Promise<number> {
    return this.terminate(
      "chat_deleted",
      "stopped",
      "Stopped because the chat was deleted.",
      (run) => run.snapshot.chatId === chatId,
    );
  }
  async workspaceRevoked(workspaceId: string): Promise<number> {
    return this.terminate(
      "workspace_revoked",
      "stopped",
      "Stopped because workspace access was revoked.",
      (run) => run.snapshot.workspaceId === workspaceId,
    );
  }
  async shutdown(): Promise<number> {
    return this.terminate(
      "shutdown",
      "interrupted",
      "Interrupted during Aiden shutdown.",
    );
  }

  private async terminate(
    reason: "chat_deleted" | "workspace_revoked" | "shutdown",
    state: "stopped" | "interrupted",
    activity: string,
    matches: (run: BackgroundSubagentRunV2) => boolean = () => true,
  ): Promise<number> {
    let count = 0;
    for (const candidate of await this.store.list()) {
      if (!matches(candidate)) continue;
      let stored: BackgroundSubagentRunV2 | null = candidate;
      for (
        let attempt = 0;
        attempt < 2 && stored && ACTIVE.has(stored.snapshot.state);
        attempt += 1
      ) {
        const expectedRevision = stored.snapshot.revision;
        const run = copy(stored);
        this.setState(run, state, activity, this.now());
        if (!(await this.store.put(copy(run), expectedRevision))) {
          stored = await this.store.get(candidate.snapshot.runId);
          continue;
        }
        this.fullTasks.delete(run.snapshot.runId);
        try {
          this.hooks.stop?.(run.snapshot.runId, reason);
        } catch {
          await this.recordHookFailure(run);
        }
        count += 1;
        break;
      }
    }
    return count;
  }
}
