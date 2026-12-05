// Electron-free Slice A4 supervisor escalation registry and `contact_supervisor`
// child tool implementing D5 split routing & deadlock freedom:
// - `progress_update`: non-blocking, bounded activity update.
// - `need_decision` (foreground): refuses immediately (`foreground_parent_busy`).
// - `need_decision` (background): pauses deadline, yields inference lease,
//   transitions `running -> needs_attention`, posts fenced waking notice to
//   parent chat first (so parent model can answer via `steer`), while also
//   exposing to human UI/Remote; 30m timeout.
// - `interview_request` (foreground or background): pauses deadline, yields
//   inference lease, transitions to `needs_attention`, surfaces directly to
//   the human in Inbox / Helper Chat / paired phones; 30m timeout.

import { randomUUID } from "node:crypto";
import type { AgentTool } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import { fenceAsData } from "../../../renderer/shared/agent-notices.js";
import {
  MAX_SUBAGENT_ESCALATION_OPTIONS,
  MAX_SUBAGENT_ESCALATION_OPTION_CHARS,
  MAX_SUBAGENT_ESCALATION_REPLY_CHARS,
  MAX_SUBAGENT_ESCALATION_SUMMARY_CHARS,
  MAX_SUBAGENT_ESCALATIONS_PER_RUN,
  MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN,
  MIN_SUBAGENT_ESCALATION_OPTIONS,
  SUBAGENT_ESCALATION_WAIT_TIMEOUT_MS,
  sanitizeSubagentEscalationOption,
  sanitizeSubagentEscalationSummary,
  type SubagentEscalationAnsweredBy,
  type SubagentEscalationBlockingKind,
  type SubagentEscalationKind,
  type SubagentEscalationStatus,
  type SubagentPendingEscalationView,
} from "../../../renderer/shared/subagent-escalations.js";
import {
  isSafeSubagentIdentifier,
  subagentPendingQuestionActivity,
  type SubagentSnapshotRole,
} from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotText,
} from "../../../renderer/shared/subagent-safe-text.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { normalizeSubagentModelText } from "./model-text.js";

export const CONTACT_SUPERVISOR_TOOL_NAME = "contact_supervisor";

export interface ParsedContactSupervisorParams {
  readonly kind: SubagentEscalationKind;
  readonly summary: string;
  readonly options?: readonly string[];
  readonly blocking: boolean;
}

export type SubagentEscalationResolution =
  | {
      readonly status: "answered";
      readonly answeredBy: SubagentEscalationAnsweredBy;
      readonly reply: string;
    }
  | { readonly status: "timed_out" }
  | { readonly status: "cancelled"; readonly reason: string };

interface PendingEscalationEntry {
  readonly view: SubagentPendingEscalationView;
  status: SubagentEscalationStatus;
  resolve(result: SubagentEscalationResolution): void;
  readonly cleanup: () => void;
}

export interface SubagentEscalationRegistryDependencies {
  readonly now?: () => number;
  readonly randomUUID?: () => string;
  readonly timeoutMs?: number;
  readonly onPendingOpened?: (view: SubagentPendingEscalationView) => void;
  readonly onPendingSettled?: (
    view: SubagentPendingEscalationView,
    resolution: SubagentEscalationResolution,
  ) => void;
}

/**
 * Sanitize and validate an incoming human or supervisor reply before delivering
 * it back to a waiting subagent child. Returns `undefined` when empty,
 * control/bidi-only, NUL-bearing, or over `MAX_SUBAGENT_ESCALATION_REPLY_CHARS`.
 */
export function parseSubagentEscalationReply(value: unknown): string | undefined {
  if (
    typeof value !== "string" ||
    value.includes("\0") ||
    value.length > MAX_SUBAGENT_ESCALATION_REPLY_CHARS
  ) {
    return undefined;
  }
  const normalized = normalizeSubagentModelText(value).trim();
  if (
    normalized.length === 0 ||
    normalized.length > MAX_SUBAGENT_ESCALATION_REPLY_CHARS ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0
  ) {
    return undefined;
  }
  return normalized;
}

/** Strictly parse and sanitize `contact_supervisor` tool arguments (fail-closed exact keys). */
export function parseContactSupervisorParams(value: unknown): ParsedContactSupervisorParams {
  if (!isRecord(value) || !hasExactKeys(value, ["kind", "summary"], ["options", "blocking"])) {
    throw new Error("Invalid contact_supervisor arguments.");
  }
  const kind = value.kind;
  if (kind !== "need_decision" && kind !== "interview_request" && kind !== "progress_update") {
    throw new Error("Invalid contact_supervisor kind.");
  }
  if (value.blocking !== undefined && typeof value.blocking !== "boolean") {
    throw new Error("Invalid contact_supervisor blocking flag.");
  }
  if (typeof value.summary !== "string" || value.summary.includes("\0")) {
    throw new Error("contact_supervisor summary must be a non-empty string.");
  }
  const normalizedSummary = normalizeSubagentModelText(value.summary).trim();
  const safeSummary = sanitizeSubagentEscalationSummary(normalizedSummary);
  if (!safeSummary) {
    throw new Error(
      `contact_supervisor summary must be 1..${MAX_SUBAGENT_ESCALATION_SUMMARY_CHARS} non-empty characters.`,
    );
  }
  let options: string[] | undefined;
  if (value.options !== undefined) {
    if (kind === "progress_update") {
      throw new Error("progress_update escalations may not include options.");
    }
    if (
      !Array.isArray(value.options) ||
      value.options.length < MIN_SUBAGENT_ESCALATION_OPTIONS ||
      value.options.length > MAX_SUBAGENT_ESCALATION_OPTIONS
    ) {
      throw new Error(
        `contact_supervisor options must contain ${MIN_SUBAGENT_ESCALATION_OPTIONS}..${MAX_SUBAGENT_ESCALATION_OPTIONS} choices.`,
      );
    }
    const seen = new Set<string>();
    const parsedOptions: string[] = [];
    for (const rawOption of value.options) {
      if (typeof rawOption !== "string" || rawOption.includes("\0")) {
        throw new Error("Each contact_supervisor option must be a non-empty string.");
      }
      const normalizedOption = normalizeSubagentModelText(rawOption);
      const safeOption = sanitizeSubagentEscalationOption(normalizedOption);
      if (!safeOption || seen.has(safeOption)) {
        throw new Error(
          `Each contact_supervisor option must be a distinct 1..${MAX_SUBAGENT_ESCALATION_OPTION_CHARS} character string.`,
        );
      }
      seen.add(safeOption);
      parsedOptions.push(safeOption);
    }
    options = parsedOptions;
  }
  if (kind === "progress_update" && value.blocking === true) {
    throw new Error("progress_update escalations are always non-blocking.");
  }
  if (kind !== "progress_update" && value.blocking === false) {
    throw new Error(
      "Blocking escalations (need_decision and interview_request) must wait for a reply; use progress_update for non-blocking updates.",
    );
  }
  const blocking = kind !== "progress_update";
  return {
    kind,
    summary: safeSummary,
    ...(options ? { options } : {}),
    blocking,
  };
}

/**
 * Format a `need_decision` escalation for posting to the parent chat notice queue.
 * Wraps child-authored summary and options inside `fenceAsData` so untrusted
 * child text cannot prompt-inject the parent model.
 */
export function formatNeedDecisionParentNotice(view: SubagentPendingEscalationView): {
  readonly title: string;
  readonly summary: string;
  readonly detail: string;
} {
  const safeLabel =
    collapseSubagentTextToSingleLine(sanitizeSubagentSnapshotText(view.label)).trim() || view.role;
  const title = `Helper needs a decision: ${safeLabel}`;
  const summary = view.activity;
  const bodyLines = [
    `Subagent runId: ${view.runId}`,
    `Role: ${view.role}`,
    `Question: ${view.summary}`,
  ];
  if (view.options && view.options.length > 0) {
    bodyLines.push("Options:");
    view.options.forEach((option, index) => {
      bodyLines.push(`${index + 1}. ${option}`);
    });
  }
  const detail = [
    fenceAsData(
      `Decision request from helper "${safeLabel}" (${view.runId})`,
      bodyLines.join("\n"),
    ),
    `Reply to this helper using subagent({ action: "steer", runId: "${view.runId}", instruction: "<your decision>" }) so it can resume.`,
  ].join("\n\n");
  return { title, summary, detail };
}

/**
 * Main-owned, Electron-free coordinator for active blocking `contact_supervisor`
 * escalations. Enforces:
 * - atomic max-3 blocking escalations per run (`MAX_SUBAGENT_ESCALATIONS_PER_RUN`),
 * - at most 1 simultaneous pending blocking escalation per run,
 * - strict `(chatId, workspaceId, runId, escalationId)` ownership verification,
 * - single-winner settlement across human reply, parent `steer` (for `need_decision`),
 *   30-minute timeout, and abort / Stop / chatDeleted / workspaceRevoked / shutdown,
 * - deterministic timer + abort listener cleanup on every exit path.
 */
export class SubagentEscalationRegistryV2 {
  private readonly now: () => number;
  private readonly allocateUuid: () => string;
  private readonly defaultTimeoutMs: number;
  private readonly pendingById = new Map<string, PendingEscalationEntry>();
  private readonly pendingByRunId = new Map<string, PendingEscalationEntry>();
  private readonly blockingCountByRunId = new Map<string, number>();
  private readonly changeListeners = new Set<(chatId: string) => void>();
  private readonly openedListeners = new Set<(view: SubagentPendingEscalationView) => void>();
  private readonly settledListeners = new Set<
    (view: SubagentPendingEscalationView, resolution: SubagentEscalationResolution) => void
  >();

  constructor(dependencies: SubagentEscalationRegistryDependencies = {}) {
    this.now = dependencies.now ?? Date.now;
    this.allocateUuid = dependencies.randomUUID ?? randomUUID;
    this.defaultTimeoutMs =
      dependencies.timeoutMs !== undefined &&
      Number.isFinite(dependencies.timeoutMs) &&
      dependencies.timeoutMs > 0
        ? dependencies.timeoutMs
        : SUBAGENT_ESCALATION_WAIT_TIMEOUT_MS;
    if (dependencies.onPendingOpened) this.openedListeners.add(dependencies.onPendingOpened);
    if (dependencies.onPendingSettled) this.settledListeners.add(dependencies.onPendingSettled);
  }

  onChanged(listener: (chatId: string) => void): () => void {
    this.changeListeners.add(listener);
    return () => {
      this.changeListeners.delete(listener);
    };
  }

  onOpened(listener: (view: SubagentPendingEscalationView) => void): () => void {
    this.openedListeners.add(listener);
    return () => {
      this.openedListeners.delete(listener);
    };
  }

  onSettled(
    listener: (
      view: SubagentPendingEscalationView,
      resolution: SubagentEscalationResolution,
    ) => void,
  ): () => void {
    this.settledListeners.add(listener);
    return () => {
      this.settledListeners.delete(listener);
    };
  }

  private emitChanged(chatId: string): void {
    for (const listener of [...this.changeListeners]) {
      try {
        listener(chatId);
      } catch {
        // Observers cannot interfere with escalation settlement.
      }
    }
  }

  private allocateEscalationId(): string {
    for (let attempt = 0; attempt < 128; attempt += 1) {
      const candidate = `esc-${this.allocateUuid()}`;
      if (isSafeSubagentIdentifier(candidate) && !this.pendingById.has(candidate)) {
        return candidate;
      }
    }
    throw new Error("Could not allocate a safe subagent escalation identifier.");
  }

  /**
   * Atomically reserve an escalation slot and register a pending blocking wait.
   * Returns either a typed refusal (`escalation_limit_reached` or
   * `escalation_already_pending`) or the live `{ view, wait, cancel }` handle.
   */
  openBlocking(input: {
    readonly runId: string;
    readonly chatId: string;
    readonly workspaceId: string;
    readonly role: SubagentSnapshotRole;
    readonly label: string;
    readonly execution: "foreground" | "background";
    readonly kind: SubagentEscalationBlockingKind;
    readonly summary: string;
    readonly options?: readonly string[];
    readonly signal?: AbortSignal;
    readonly timeoutMs?: number;
  }):
    | {
        readonly accepted: false;
        readonly reason: "escalation_limit_reached" | "escalation_already_pending";
      }
    | {
        readonly accepted: true;
        readonly view: SubagentPendingEscalationView;
        readonly wait: Promise<SubagentEscalationResolution>;
        readonly cancel: (reason: string) => void;
      } {
    if (
      !isSafeSubagentIdentifier(input.runId) ||
      !isSafeSubagentIdentifier(input.chatId) ||
      !isSafeSubagentIdentifier(input.workspaceId)
    ) {
      throw new Error("Invalid subagent escalation scope.");
    }
    if (this.pendingByRunId.has(input.runId)) {
      return { accepted: false, reason: "escalation_already_pending" };
    }
    const used = this.blockingCountByRunId.get(input.runId) ?? 0;
    if (used >= MAX_SUBAGENT_ESCALATIONS_PER_RUN) {
      return { accepted: false, reason: "escalation_limit_reached" };
    }

    const createdAt = this.now();
    const waitTimeoutMs =
      input.timeoutMs !== undefined && Number.isFinite(input.timeoutMs) && input.timeoutMs > 0
        ? Math.min(input.timeoutMs, SUBAGENT_ESCALATION_WAIT_TIMEOUT_MS)
        : this.defaultTimeoutMs;
    const escalationId = this.allocateEscalationId();
    const safeLabel =
      collapseSubagentTextToSingleLine(sanitizeSubagentSnapshotText(input.label)).trim() ||
      input.role;
    const activity = subagentPendingQuestionActivity(input.summary);
    const view: SubagentPendingEscalationView = Object.freeze({
      escalationId,
      runId: input.runId,
      chatId: input.chatId,
      workspaceId: input.workspaceId,
      role: input.role,
      label: safeLabel,
      execution: input.execution,
      kind: input.kind,
      summary: input.summary,
      activity,
      ...(input.options && input.options.length > 0
        ? { options: Object.freeze([...input.options]) }
        : {}),
      createdAt,
      expiresAt: createdAt + waitTimeoutMs,
    });

    // Check pre-aborted signal BEFORE reserving a blocking slot so an already-
    // cancelled call never consumes one of the run's MAX_SUBAGENT_ESCALATIONS_PER_RUN slots.
    if (input.signal?.aborted) {
      const reason =
        input.signal.reason instanceof Error
          ? input.signal.reason.message
          : "Subagent escalation was cancelled.";
      return {
        accepted: true,
        view,
        wait: Promise.resolve({ status: "cancelled", reason }),
        cancel: () => {},
      };
    }

    // Reserve the slot synchronously before any await so parallel tool calls
    // in one batch can never race past MAX_SUBAGENT_ESCALATIONS_PER_RUN.
    this.blockingCountByRunId.set(input.runId, used + 1);

    let resolveWait!: (result: SubagentEscalationResolution) => void;
    const wait = new Promise<SubagentEscalationResolution>((resolve) => {
      resolveWait = resolve;
    });

    let timer: ReturnType<typeof setTimeout> | undefined;
    let removeAbort = () => {};
    const cleanup = () => {
      if (timer) {
        clearTimeout(timer);
        timer = undefined;
      }
      removeAbort();
      removeAbort = () => {};
    };

    const entry: PendingEscalationEntry = {
      view,
      status: "pending",
      resolve: resolveWait,
      cleanup,
    };

    const settle = (resolution: SubagentEscalationResolution) => {
      if (entry.status !== "pending") return;
      entry.status = resolution.status;
      entry.cleanup();
      this.pendingById.delete(escalationId);
      if (this.pendingByRunId.get(input.runId) === entry) {
        this.pendingByRunId.delete(input.runId);
      }
      for (const listener of [...this.settledListeners]) {
        try {
          listener(view, resolution);
        } catch {
          // Observers cannot interfere with settlement.
        }
      }
      this.emitChanged(view.chatId);
      entry.resolve(resolution);
    };

    this.pendingById.set(escalationId, entry);
    this.pendingByRunId.set(input.runId, entry);

    timer = setTimeout(() => {
      settle({ status: "timed_out" });
    }, waitTimeoutMs);
    timer.unref?.();

    if (input.signal) {
      const onAbort = () => {
        const reason =
          input.signal?.reason instanceof Error
            ? input.signal.reason.message
            : "Subagent escalation was cancelled.";
        settle({ status: "cancelled", reason });
      };
      input.signal.addEventListener("abort", onAbort, { once: true });
      removeAbort = () => input.signal?.removeEventListener("abort", onAbort);
    }

    for (const listener of [...this.openedListeners]) {
      try {
        listener(view);
      } catch {
        // Observers cannot prevent escalation registration.
      }
    }
    this.emitChanged(view.chatId);

    return {
      accepted: true,
      view,
      wait,
      cancel: (reason: string) => settle({ status: "cancelled", reason }),
    };
  }

  /**
   * Single-winner human reply (from Desktop Helper Chat, Inbox, or Remote Rev 74).
   * Enforces exact `(chatId, workspaceId, runId, escalationId)` ownership and
   * reply sanitization.
   */
  answerByHuman(input: {
    readonly chatId: string;
    readonly workspaceId: string;
    readonly runId: string;
    readonly escalationId: string;
    readonly reply: string;
  }):
    | { readonly resolved: true; readonly view: SubagentPendingEscalationView }
    | { readonly resolved: false; readonly reason: "invalid_reply" | "not_found" | "stale" } {
    const reply = parseSubagentEscalationReply(input.reply);
    if (!reply) return { resolved: false, reason: "invalid_reply" };
    if (
      !isSafeSubagentIdentifier(input.chatId) ||
      !isSafeSubagentIdentifier(input.workspaceId) ||
      !isSafeSubagentIdentifier(input.runId) ||
      !isSafeSubagentIdentifier(input.escalationId)
    ) {
      return { resolved: false, reason: "not_found" };
    }
    const entry = this.pendingById.get(input.escalationId);
    if (!entry) return { resolved: false, reason: "stale" };
    if (
      entry.view.chatId !== input.chatId ||
      entry.view.workspaceId !== input.workspaceId ||
      entry.view.runId !== input.runId
    ) {
      return { resolved: false, reason: "not_found" };
    }
    if (entry.status !== "pending") return { resolved: false, reason: "stale" };
    this.settleEntry(entry, { status: "answered", answeredBy: "human", reply });
    return { resolved: true, view: entry.view };
  }

  /**
   * Single-winner parent-model reply routed from background `steer` for an
   * active `need_decision` escalation owned by `(chatId, workspaceId, runId)`.
   * Does NOT hijack human-directed `interview_request` escalations.
   */
  answerByParentSteer(input: {
    readonly chatId: string;
    readonly workspaceId: string;
    readonly runId: string;
    readonly instruction: string;
  }): { readonly resolved: true; readonly escalationId: string } | { readonly resolved: false } {
    if (
      !isSafeSubagentIdentifier(input.chatId) ||
      !isSafeSubagentIdentifier(input.workspaceId) ||
      !isSafeSubagentIdentifier(input.runId)
    ) {
      return { resolved: false };
    }
    const entry = this.pendingByRunId.get(input.runId);
    if (
      !entry ||
      entry.status !== "pending" ||
      entry.view.kind !== "need_decision" ||
      entry.view.chatId !== input.chatId ||
      entry.view.workspaceId !== input.workspaceId
    ) {
      return { resolved: false };
    }
    const reply = parseSubagentEscalationReply(input.instruction);
    if (!reply) return { resolved: false };
    this.settleEntry(entry, { status: "answered", answeredBy: "supervisor", reply });
    return { resolved: true, escalationId: entry.view.escalationId };
  }

  private settleEntry(
    entry: PendingEscalationEntry,
    resolution: SubagentEscalationResolution,
  ): void {
    if (entry.status !== "pending") return;
    entry.status = resolution.status;
    entry.cleanup();
    this.pendingById.delete(entry.view.escalationId);
    if (this.pendingByRunId.get(entry.view.runId) === entry) {
      this.pendingByRunId.delete(entry.view.runId);
    }
    for (const listener of [...this.settledListeners]) {
      try {
        listener(entry.view, resolution);
      } catch {
        // Observers cannot interfere with settlement.
      }
    }
    this.emitChanged(entry.view.chatId);
    entry.resolve(resolution);
  }

  listPendingForChat(scope: {
    readonly chatId: string;
    readonly workspaceId: string;
  }): SubagentPendingEscalationView[] {
    if (!isSafeSubagentIdentifier(scope.chatId) || !isSafeSubagentIdentifier(scope.workspaceId)) {
      return [];
    }
    const items: SubagentPendingEscalationView[] = [];
    for (const entry of this.pendingById.values()) {
      if (
        entry.status === "pending" &&
        entry.view.chatId === scope.chatId &&
        entry.view.workspaceId === scope.workspaceId
      ) {
        items.push(entry.view);
      }
    }
    return items.sort(
      (left, right) =>
        left.createdAt - right.createdAt || left.escalationId.localeCompare(right.escalationId),
    );
  }

  listPendingForChatId(chatId: string): SubagentPendingEscalationView[] {
    if (!isSafeSubagentIdentifier(chatId)) return [];
    const items: SubagentPendingEscalationView[] = [];
    for (const entry of this.pendingById.values()) {
      if (entry.status === "pending" && entry.view.chatId === chatId) {
        items.push(entry.view);
      }
    }
    return items.sort(
      (left, right) =>
        left.createdAt - right.createdAt || left.escalationId.localeCompare(right.escalationId),
    );
  }

  getPendingForRun(scope: {
    readonly chatId: string;
    readonly workspaceId: string;
    readonly runId: string;
  }): SubagentPendingEscalationView | undefined {
    const entry = this.pendingByRunId.get(scope.runId);
    if (
      !entry ||
      entry.status !== "pending" ||
      entry.view.chatId !== scope.chatId ||
      entry.view.workspaceId !== scope.workspaceId
    ) {
      return undefined;
    }
    return entry.view;
  }

  /** Clear pending escalation & counter state when a run settles or is stopped. */
  cancelRun(runId: string, reason = "Subagent run stopped."): boolean {
    const entry = this.pendingByRunId.get(runId);
    this.blockingCountByRunId.delete(runId);
    if (!entry) return false;
    this.settleEntry(entry, { status: "cancelled", reason });
    return true;
  }

  /** Clear all pending escalations belonging to a deleted chat. */
  cancelChat(chatId: string, reason = "Chat was deleted."): number {
    let count = 0;
    for (const entry of [...this.pendingById.values()]) {
      if (entry.view.chatId === chatId) {
        this.blockingCountByRunId.delete(entry.view.runId);
        this.settleEntry(entry, { status: "cancelled", reason });
        count += 1;
      }
    }
    return count;
  }

  /** Clear all pending escalations belonging to a revoked workspace. */
  cancelWorkspace(workspaceId: string, reason = "Workspace access was revoked."): number {
    let count = 0;
    for (const entry of [...this.pendingById.values()]) {
      if (entry.view.workspaceId === workspaceId) {
        this.blockingCountByRunId.delete(entry.view.runId);
        this.settleEntry(entry, { status: "cancelled", reason });
        count += 1;
      }
    }
    return count;
  }

  /** Clear all pending escalations during shutdown. */
  cancelAll(reason = "Aiden is shutting down."): number {
    let count = 0;
    for (const entry of [...this.pendingById.values()]) {
      this.settleEntry(entry, { status: "cancelled", reason });
      count += 1;
    }
    this.blockingCountByRunId.clear();
    return count;
  }

  /** Exposed for tests to verify counters clean up on terminal settlement. */
  get pendingCount(): number {
    return this.pendingById.size;
  }
}

export interface CreateContactSupervisorToolInput {
  readonly registry: SubagentEscalationRegistryV2;
  readonly runId: string;
  readonly chatId: string;
  readonly workspaceId: string;
  readonly role: SubagentSnapshotRole;
  readonly label: string;
  readonly execution: "foreground" | "background";
  /** True when the child holds web or MCP capabilities (taints parent notices as `outside: true`). */
  readonly untrustedOutsideContext?: boolean;
  /** True during the runner's `reportingWarning` final-report turn. */
  readonly isReportingTurn?: () => boolean;
  /** Called for non-blocking `progress_update` activity updates. */
  readonly onProgressActivity?: (activity: string) => void | Promise<void>;
  /** Transitions the run into durable `needs_attention` state. */
  readonly markNeedsAttention: (activity: string) => void | Promise<void>;
  /** Transitions the run back from `needs_attention` to `running`. */
  readonly resumeFromNeedsAttention: () => void | Promise<void>;
  /** Pauses the child's active deadline timer while waiting on a supervisor/human. */
  readonly pauseDeadline?: () => void;
  /** Resumes the child's active deadline timer after waiting ends. */
  readonly resumeDeadline?: () => void;
  /** Yields the inference concurrency slot (`local: 1`) while waiting for a reply. */
  readonly withoutInferenceLease?: <T>(operation: () => Promise<T>) => Promise<T>;
  /** Posts an immediate waking notice to the parent chat for background `need_decision`. */
  readonly onPostParentNotice?: (notice: {
    readonly chatId: string;
    readonly runId: string;
    readonly escalationId: string;
    readonly title: string;
    readonly summary: string;
    readonly detail: string;
    readonly outside: boolean;
  }) => void | Promise<void>;
  readonly timeoutMs?: number;
}

const CONTACT_SUPERVISOR_SCHEMA = Type.Object(
  {
    kind: Type.Union([
      Type.Literal("need_decision"),
      Type.Literal("interview_request"),
      Type.Literal("progress_update"),
    ]),
    summary: Type.String({
      description:
        "Concise question, decision request, or status note (1-500 characters). Never include secrets or raw file dumps.",
    }),
    options: Type.Optional(
      Type.Array(Type.String(), {
        minItems: MIN_SUBAGENT_ESCALATION_OPTIONS,
        maxItems: MAX_SUBAGENT_ESCALATION_OPTIONS,
        description: "Optional 2-5 short, distinct choices for need_decision or interview_request.",
      }),
    ),
    blocking: Type.Optional(
      Type.Boolean({
        description:
          "Optional explicit blocking confirmation: must be true (or omitted) for need_decision and interview_request, and false (or omitted) for progress_update.",
      }),
    ),
  },
  { additionalProperties: false },
);

function jsonResult(payload: Record<string, unknown>) {
  return {
    content: [{ type: "text" as const, text: JSON.stringify(payload) }],
    details: payload,
  };
}

/**
 * Create the child-side `contact_supervisor` tool for an eligible depth-1
 * desktop or `aiden serve` workspace subagent. Never mounted for Bots,
 * unattended/goal-round implementers, or depth-2 nested children.
 */
export function createContactSupervisorTool(
  input: CreateContactSupervisorToolInput,
): AgentTool<typeof CONTACT_SUPERVISOR_SCHEMA> {
  let progressUpdates = 0;

  return {
    name: CONTACT_SUPERVISOR_TOOL_NAME,
    label: "Contact supervisor",
    description:
      "Ask the parent chat (need_decision, background only), ask the human directly (interview_request), or report a non-blocking progress_update. At most 3 blocking escalations are allowed per run.",
    parameters: CONTACT_SUPERVISOR_SCHEMA,
    async execute(_toolCallId, rawParams, signal) {
      const parsed = parseContactSupervisorParams(rawParams);

      if (parsed.kind === "progress_update") {
        if (progressUpdates >= MAX_SUBAGENT_PROGRESS_UPDATES_PER_RUN) {
          return jsonResult({
            status: "acknowledged",
            acknowledged: true,
            throttled: true,
          });
        }
        progressUpdates += 1;
        const activity = subagentPendingQuestionActivity(parsed.summary);
        await Promise.resolve(input.onProgressActivity?.(activity)).catch(() => undefined);
        return jsonResult({
          status: "acknowledged",
          acknowledged: true,
        });
      }

      if (input.isReportingTurn?.()) {
        return jsonResult({
          status: "reporting_turn_active",
          message:
            "This run is on its final reporting turn and cannot open a blocking escalation. Write your final report now.",
        });
      }

      // D5 Split Routing: foreground `need_decision` MUST refuse immediately
      // without blocking because the parent model is blocked inside this tool call.
      if (parsed.kind === "need_decision" && input.execution === "foreground") {
        return jsonResult({
          status: "foreground_parent_busy",
          message:
            "The parent model is currently waiting for this foreground run to finish and cannot answer need_decision. Use interview_request to ask the human directly, or finish and return a blocked report.",
        });
      }

      if (signal?.aborted) {
        throw signal.reason instanceof Error
          ? signal.reason
          : new Error("Subagent escalation aborted.");
      }

      const opened = input.registry.openBlocking({
        runId: input.runId,
        chatId: input.chatId,
        workspaceId: input.workspaceId,
        role: input.role,
        label: input.label,
        execution: input.execution,
        kind: parsed.kind,
        summary: parsed.summary,
        options: parsed.options,
        signal,
        timeoutMs: input.timeoutMs,
      });

      if (!opened.accepted) {
        return jsonResult({
          status: opened.reason,
          message:
            opened.reason === "escalation_limit_reached"
              ? `Reached the maximum of ${MAX_SUBAGENT_ESCALATIONS_PER_RUN} blocking escalations for this run. Proceed safely or return a blocked report.`
              : "Another blocking escalation is already waiting for this run.",
        });
      }

      let deadlinePaused = false;
      let markedAttention = false;
      let waitSettled = false;
      const runWait = async (): Promise<SubagentEscalationResolution> => {
        try {
          input.pauseDeadline?.();
          deadlinePaused = true;
          await Promise.resolve(input.markNeedsAttention(opened.view.activity));
          markedAttention = true;

          if (parsed.kind === "need_decision" && input.execution === "background") {
            const formatted = formatNeedDecisionParentNotice(opened.view);
            await Promise.resolve(
              input.onPostParentNotice?.({
                chatId: input.chatId,
                runId: input.runId,
                escalationId: opened.view.escalationId,
                title: formatted.title,
                summary: formatted.summary,
                detail: formatted.detail,
                outside: input.untrustedOutsideContext === true,
              }),
            ).catch(() => undefined);
          }

          const result = await opened.wait;
          waitSettled = true;
          return result;
        } finally {
          if (!waitSettled) {
            opened.cancel("Subagent escalation aborted before completion.");
          }
          if (markedAttention && !signal?.aborted) {
            await Promise.resolve(input.resumeFromNeedsAttention()).catch(() => undefined);
          }
          if (deadlinePaused) {
            input.resumeDeadline?.();
          }
        }
      };

      const resolution = input.withoutInferenceLease
        ? await input.withoutInferenceLease(runWait).catch((error: unknown) => {
            if (!waitSettled) {
              opened.cancel("Subagent escalation aborted while yielding inference slot.");
            }
            throw error;
          })
        : await runWait();

      if (resolution.status === "cancelled") {
        throw new Error(resolution.reason || "Subagent escalation was cancelled.");
      }
      if (resolution.status === "timed_out") {
        return jsonResult({
          status: "timed_out",
          message:
            "No reply arrived within 30 minutes. Proceed with a safe default or return a blocked report.",
        });
      }
      return jsonResult({
        status: "answered",
        answeredBy: resolution.answeredBy,
        reply: fenceAsData(
          resolution.answeredBy === "supervisor" ? "Supervisor decision" : "Human reply",
          resolution.reply,
        ),
      });
    },
  };
}
