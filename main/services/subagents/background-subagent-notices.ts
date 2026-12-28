// Coalesced completion notices and wakeups for background subagent runs
// (mirrors main/services/chat-orchestration/completion-delivery.ts).
//
// Electron-free so both Electron main and the headless `aiden serve` daemon
// share the exact same delivery, taint propagation, CAS idempotency, and
// startup-recovery rules.

import {
  agentNotice,
  fenceAsData,
  type AgentNoticeTone,
  type AgentNoticeV1,
} from "../../../renderer/shared/agent-notices.js";
import {
  isSubagentRunStateTerminal,
  type SubagentRunStateV2,
} from "../../../renderer/shared/subagent-runs.js";
import { sanitizeSubagentSnapshotText } from "../../../renderer/shared/subagent-safe-text.js";
import type { AgentNoticeOutcome, AgentNoticePost } from "../follow-through/notice-delivery.js";
import type { BackgroundSubagentRunV2 } from "./background-lifecycle-v2.js";

/** Terminal background runs in the same `(chatId, groupId)` within 10 s coalesce into one notice. */
export const SUBAGENT_NOTICE_COALESCE_MS = 10_000;

/** Maximum sanitized report characters embedded inside a background subagent notice. */
export const MAX_SUBAGENT_NOTICE_REPORT_CHARS = 8_000;

const MAX_SUPPRESSED_RUN_IDS = 1_024;
const MAX_DELETED_CHAT_IDS = 512;

export interface BackgroundSubagentNoticesDeps {
  readonly listRuns: () => Promise<readonly BackgroundSubagentRunV2[]>;
  readonly listRunsForChat: (chatId: string) => Promise<readonly BackgroundSubagentRunV2[]>;
  readonly getRun: (runId: string) => Promise<BackgroundSubagentRunV2 | null>;
  readonly markNoticeDelivered: (run: BackgroundSubagentRunV2) => Promise<boolean>;
  readonly post: (post: AgentNoticePost) => Promise<AgentNoticeOutcome>;
  readonly setTimer: (run: () => void, ms: number) => unknown;
  readonly clearTimer: (handle: unknown) => void;
  readonly onError?: (error: unknown) => void;
}

interface PendingGroup {
  readonly chatId: string;
  readonly groupId: string;
  readonly runIds: Set<string>;
  timer: unknown;
}

export interface SubagentNoticeScope {
  readonly chatId: string;
  readonly workspaceId: string;
}

function groupKey(chatId: string, groupId: string): string {
  return `${chatId}\0${groupId}`;
}

function suppressedKey(chatId: string, runId: string): string {
  return `${chatId}\0${runId}`;
}

function effectiveGroupId(run: BackgroundSubagentRunV2): string {
  return run.groupId ?? run.snapshot.groupId ?? run.snapshot.runId;
}

function statePhrase(state: SubagentRunStateV2): string {
  switch (state) {
    case "completed":
      return "finished";
    case "failed":
      return "failed";
    case "timed_out":
      return "timed out";
    case "interrupted":
      return "was interrupted";
    case "stopped":
      return "was stopped";
    default:
      return "ended";
  }
}

function safeLabel(run: BackgroundSubagentRunV2): string {
  const sanitized = sanitizeSubagentSnapshotText(run.snapshot.label)
    .replace(/[\r\n]+/gu, " ")
    .trim();
  return sanitized || run.snapshot.role;
}

function runHasExternalCapabilities(run: BackgroundSubagentRunV2): boolean {
  const caps = run.manifest.authority.capabilities;
  return caps.web === true || caps.mcp.length > 0;
}

function clipUnicode(text: string, maxChars: number): { text: string; truncated: boolean } {
  const chars = Array.from(text);
  if (chars.length <= maxChars) return { text, truncated: false };
  return { text: chars.slice(0, maxChars).join(""), truncated: true };
}

function rememberBounded(set: Set<string>, value: string, limit: number): void {
  if (set.has(value)) return;
  set.add(value);
  if (set.size > limit) {
    const oldest = set.values().next().value;
    if (oldest !== undefined) set.delete(oldest);
  }
}

export function buildSubagentNoticeCard(
  owed: readonly BackgroundSubagentRunV2[],
  stillRunning: readonly BackgroundSubagentRunV2[],
): AgentNoticeV1 {
  const troubled = owed.some(
    (run) =>
      run.snapshot.state === "failed" ||
      run.snapshot.state === "timed_out" ||
      run.snapshot.state === "interrupted",
  );
  const allCompleted = owed.every((run) => run.snapshot.state === "completed");
  const tone: AgentNoticeTone = troubled ? "failure" : allCompleted ? "success" : "info";
  const title =
    owed.length === 1
      ? `“${safeLabel(owed[0]!)}” ${statePhrase(owed[0]!.snapshot.state)}`
      : `${owed.length} background helpers ${troubled ? "ended" : "finished"}`;
  const summaryParts: string[] = [];
  if (owed.length === 1) {
    const first = owed[0]!;
    if (first.snapshot.worktreeSummary) {
      const wt = first.snapshot.worktreeSummary;
      if (wt.disposition === "retained_dirty" || wt.disposition === "retained_commits") {
        summaryParts.push(
          `${wt.branch} (${wt.changedFileCount} changed, ${wt.aheadCommitCount} ahead)`,
        );
      }
    }
  } else {
    summaryParts.push(
      owed.map((run) => `${safeLabel(run)}: ${statePhrase(run.snapshot.state)}`).join(" · "),
    );
  }
  if (stillRunning.length > 0) {
    summaryParts.push(
      `${stillRunning.length} sibling ${stillRunning.length === 1 ? "helper" : "helpers"} still running`,
    );
  }
  const outside = owed.some(runHasExternalCapabilities);
  return agentNotice({
    source: "subagent",
    tone,
    title,
    summary: summaryParts.join(" · "),
    ...(outside ? { outside: true as const } : {}),
  });
}

export function buildSubagentNoticeText(
  groupId: string,
  owed: readonly BackgroundSubagentRunV2[],
  stillRunning: readonly BackgroundSubagentRunV2[],
): string {
  const parts: string[] = [
    owed.length === 1
      ? `A background helper in group ${groupId} has ended.`
      : `${owed.length} background helpers in group ${groupId} have ended.`,
  ];

  for (const run of owed) {
    const label = safeLabel(run);
    const headerLines = [
      `Helper “${label}” (runId: ${run.snapshot.runId}, role: ${run.snapshot.role}) ${statePhrase(run.snapshot.state)}.`,
    ];
    if (run.structuredOutputStatus !== undefined) {
      headerLines.push(`Structured output: ${run.structuredOutputStatus}.`);
    }
    if (run.acceptanceStatus !== undefined) {
      headerLines.push(`Acceptance: ${run.acceptanceStatus}.`);
    }
    if (run.snapshot.worktreeSummary) {
      const wt = run.snapshot.worktreeSummary;
      const details = [
        `branch=${wt.branch}`,
        `disposition=${wt.disposition}`,
        `changedFiles=${wt.changedFileCount}`,
        `aheadCommits=${wt.aheadCommitCount}`,
      ];
      if (wt.statLine) details.push(`stat=${wt.statLine}`);
      headerLines.push(`Worktree: ${details.join(", ")}.`);
      if (wt.changedFiles.length > 0) {
        headerLines.push(
          `Changed paths: ${wt.changedFiles.join(", ")}${wt.truncated ? " (truncated)" : ""}.`,
        );
      }
    }
    parts.push(headerLines.join("\n"));

    const rawReport =
      run.terminalReport ??
      run.snapshot.terminalMarkdown ??
      run.snapshot.error ??
      run.snapshot.activity;
    if (rawReport) {
      const sanitized = sanitizeSubagentSnapshotText(rawReport).trim();
      if (sanitized) {
        const clipped = clipUnicode(sanitized, MAX_SUBAGENT_NOTICE_REPORT_CHARS);
        const isCut = clipped.truncated || run.reportTruncated === true;
        parts.push(
          fenceAsData(
            `Report from “${label}”${isCut ? " (truncated; use subagent status for details)" : ""}`,
            clipped.text,
          ),
        );
      }
    }
  }

  if (stillRunning.length > 0) {
    const names = stillRunning
      .map(
        (run) => `“${safeLabel(run)}” (runId: ${run.snapshot.runId}, state: ${run.snapshot.state})`,
      )
      .join(", ");
    parts.push(
      `Still running in group ${groupId}: ${names}. Their reports will arrive in later notices; do not poll in a loop.`,
    );
  }

  parts.push(
    "Reconcile these results and continue your response to the user, or use subagent status/stop/steer if follow-up is needed.",
  );
  return parts.join("\n\n");
}

export class BackgroundSubagentNotices {
  private readonly pending = new Map<string, PendingGroup>();
  private readonly quietChats = new Set<string>();
  private readonly deletedChats = new Set<string>();
  private readonly suppressedRuns = new Set<string>();
  private readonly flushing = new Set<string>();
  private readonly reflushNeeded = new Set<string>();
  private readonly changeListeners = new Set<(chatId: string) => void>();
  private disposed = false;

  constructor(private readonly deps: BackgroundSubagentNoticesDeps) {}

  /** Whether any background subagent completion notice is coalescing or flushing for `chatId`. */
  hasPending(chatId: string): boolean {
    const prefix = `${chatId}\0`;
    for (const group of this.pending.values()) {
      if (group.chatId === chatId) return true;
    }
    for (const key of this.flushing) {
      if (key.startsWith(prefix)) return true;
    }
    for (const key of this.reflushNeeded) {
      if (key.startsWith(prefix)) return true;
    }
    return false;
  }

  /** Subscribe to pending/flushing state transitions for any chat. */
  onChange(listener: (chatId: string) => void): () => void {
    this.changeListeners.add(listener);
    return () => {
      this.changeListeners.delete(listener);
    };
  }

  private notifyChange(chatId: string): void {
    if (this.changeListeners.size === 0) return;
    for (const listener of [...this.changeListeners]) {
      try {
        listener(chatId);
      } catch {
        // An observer fault must never break notice delivery.
      }
    }
  }

  /**
   * Called when a background subagent reaches a terminal state.
   * Coalesces within `(chatId, groupId)` for 10 seconds before posting.
   * Never rejects.
   */
  async onTerminal(run: BackgroundSubagentRunV2): Promise<void> {
    try {
      if (this.disposed) return;
      if (!isSubagentRunStateTerminal(run.snapshot.state)) return;
      if (run.noticeDelivered === true) return;
      const chatId = run.snapshot.chatId;
      const runId = run.snapshot.runId;
      if (this.deletedChats.has(chatId)) return;
      if (this.suppressedRuns.has(suppressedKey(chatId, runId))) {
        await this.deps.markNoticeDelivered(run).catch((error) => this.deps.onError?.(error));
        return;
      }
      const groupId = effectiveGroupId(run);
      const key = groupKey(chatId, groupId);
      const existing = this.pending.get(key);
      if (existing) {
        existing.runIds.add(runId);
        return;
      }
      const group: PendingGroup = {
        chatId,
        groupId,
        runIds: new Set([runId]),
        timer: undefined,
      };
      group.timer = this.deps.setTimer(() => {
        void this.flushGroup(chatId, groupId);
      }, SUBAGENT_NOTICE_COALESCE_MS);
      this.pending.set(key, group);
    } catch (error) {
      this.deps.onError?.(error);
    }
  }

  /**
   * Mark a run's report as already consumed by `subagent({ action: "wait" })`
   * so no duplicate waking notice is delivered. Scoped to `{ chatId, workspaceId }`.
   */
  async markConsumedByWait(scope: SubagentNoticeScope, runId: string): Promise<void> {
    await this.suppressRun(scope, runId);
  }

  /**
   * Mark a run as explicitly stopped by the caller (`subagent({ action: "stop" })`)
   * so stopping it does not wake the chat. Scoped to `{ chatId, workspaceId }`.
   */
  async markStoppedByCaller(scope: SubagentNoticeScope, runId: string): Promise<void> {
    await this.suppressRun(scope, runId);
  }

  private async suppressRun(scope: SubagentNoticeScope, runId: string): Promise<void> {
    rememberBounded(
      this.suppressedRuns,
      suppressedKey(scope.chatId, runId),
      MAX_SUPPRESSED_RUN_IDS,
    );
    let clearedPending = false;
    for (const [key, group] of this.pending.entries()) {
      if (group.chatId !== scope.chatId) continue;
      if (group.runIds.delete(runId) && group.runIds.size === 0) {
        this.deps.clearTimer(group.timer);
        this.pending.delete(key);
        clearedPending = true;
      }
    }
    if (clearedPending) this.notifyChange(scope.chatId);
    try {
      const current = await this.deps.getRun(runId);
      if (
        current &&
        current.snapshot.chatId === scope.chatId &&
        current.snapshot.workspaceId === scope.workspaceId &&
        isSubagentRunStateTerminal(current.snapshot.state) &&
        current.noticeDelivered !== true
      ) {
        await this.deps.markNoticeDelivered(current);
      }
    } catch (error) {
      this.deps.onError?.(error);
    }
  }

  /**
   * The user pressed Stop in `chatId`: cancel pending coalesce timers and keep
   * later notices non-waking until the user sends again.
   */
  quietChat(chatId: string): void {
    this.quietChats.add(chatId);
    this.cancelTimersForChat(chatId);
  }

  /** The user sent a new message in `chatId`: completion notices may wake it again. */
  resumeChat(chatId: string): void {
    this.quietChats.delete(chatId);
  }

  isQuiet(chatId: string): boolean {
    return this.quietChats.has(chatId);
  }

  /** A chat was deleted: cancel all pending notices and refuse further posts to it. */
  chatDeleted(chatId: string): void {
    rememberBounded(this.deletedChats, chatId, MAX_DELETED_CHAT_IDS);
    this.quietChats.delete(chatId);
    this.cancelTimersForChat(chatId);
  }

  private cancelTimersForChat(chatId: string): void {
    let changed = false;
    for (const [key, group] of this.pending.entries()) {
      if (group.chatId === chatId) {
        this.deps.clearTimer(group.timer);
        this.pending.delete(key);
        changed = true;
      }
    }
    for (const key of this.reflushNeeded) {
      if (key.startsWith(`${chatId}\0`)) {
        this.reflushNeeded.delete(key);
        changed = true;
      }
    }
    if (changed) this.notifyChange(chatId);
  }

  /**
   * Flush one `(chatId, groupId)` batch immediately. Called by the coalesce timer
   * or directly in tests. Never rejects.
   */
  async flushGroup(
    chatId: string,
    groupId: string,
    options?: { readonly wakeOverride?: boolean },
  ): Promise<AgentNoticeOutcome | undefined> {
    const key = groupKey(chatId, groupId);
    if (this.deletedChats.has(chatId)) {
      const pending = this.pending.get(key);
      if (pending) {
        this.deps.clearTimer(pending.timer);
        this.pending.delete(key);
      }
      this.reflushNeeded.delete(key);
      return undefined;
    }
    if (this.flushing.has(key)) {
      // Preserve pending runs and drain immediately once the in-flight flush settles.
      this.reflushNeeded.add(key);
      return undefined;
    }
    const pending = this.pending.get(key);
    if (pending) {
      this.deps.clearTimer(pending.timer);
      this.pending.delete(key);
    }
    this.flushing.add(key);
    try {
      const chatRuns = await this.deps.listRunsForChat(chatId);
      const groupRuns = chatRuns.filter((run) => effectiveGroupId(run) === groupId);
      const owed = groupRuns
        .filter(
          (run) =>
            isSubagentRunStateTerminal(run.snapshot.state) &&
            run.noticeDelivered !== true &&
            !this.suppressedRuns.has(suppressedKey(run.snapshot.chatId, run.snapshot.runId)),
        )
        .sort((left, right) => left.snapshot.startedAt - right.snapshot.startedAt);
      if (owed.length === 0) return undefined;
      const stillRunning = groupRuns
        .filter((run) => !isSubagentRunStateTerminal(run.snapshot.state))
        .sort((left, right) => left.snapshot.startedAt - right.snapshot.startedAt);

      if (this.deletedChats.has(chatId)) return undefined;
      const notice = buildSubagentNoticeCard(owed, stillRunning);
      const text = buildSubagentNoticeText(groupId, owed, stillRunning);
      // Explicit stops (from Desktop UI, Remote, or tool) never wake an idle chat.
      const hasWakingOutcome = owed.some((run) => run.snapshot.state !== "stopped");
      const wake =
        options?.wakeOverride !== undefined
          ? options.wakeOverride
          : !this.quietChats.has(chatId) && hasWakingOutcome;

      const outcome = await this.deps.post({ chatId, notice, text, wake });
      await this.settleOutcome(owed, outcome);
      return outcome;
    } catch (error) {
      this.deps.onError?.(error);
      return undefined;
    } finally {
      this.flushing.delete(key);
      if (!this.disposed && !this.deletedChats.has(chatId) && this.reflushNeeded.delete(key)) {
        void this.flushGroup(chatId, groupId);
      } else {
        this.notifyChange(chatId);
      }
    }
  }

  /**
   * Startup recovery: any terminal background runs (including runs just marked
   * `interrupted` by `reconcileStartup()`) whose `noticeDelivered` is not yet
   * `true` are posted grouped by `(chatId, groupId)` with `wake: false`.
   * Never wakes idle chats on boot and never rejects.
   */
  async recoverUndelivered(): Promise<void> {
    try {
      const runs = await this.deps.listRuns();
      const groups = new Map<string, { chatId: string; groupId: string }>();
      for (const run of runs) {
        if (!isSubagentRunStateTerminal(run.snapshot.state)) continue;
        if (run.noticeDelivered === true) continue;
        if (this.deletedChats.has(run.snapshot.chatId)) continue;
        if (this.suppressedRuns.has(suppressedKey(run.snapshot.chatId, run.snapshot.runId))) {
          await this.deps.markNoticeDelivered(run).catch((error) => this.deps.onError?.(error));
          continue;
        }
        const groupId = effectiveGroupId(run);
        const key = groupKey(run.snapshot.chatId, groupId);
        if (this.pending.has(key)) continue;
        groups.set(key, { chatId: run.snapshot.chatId, groupId });
      }
      for (const { chatId, groupId } of groups.values()) {
        await this.flushGroup(chatId, groupId, { wakeOverride: false });
      }
    } catch (error) {
      this.deps.onError?.(error);
    }
  }

  private async settleOutcome(
    owed: readonly BackgroundSubagentRunV2[],
    outcome: AgentNoticeOutcome,
  ): Promise<void> {
    const delivered = outcome.kind !== "dropped";
    if (!delivered && outcome.gone !== true) {
      // Transient delivery failure: leave noticeDelivered=false so startup recovery retries.
      return;
    }
    for (const run of owed) {
      await this.deps.markNoticeDelivered(run).catch((error) => this.deps.onError?.(error));
    }
  }

  /**
   * Post an immediate waking notice to the parent chat when a background
   * subagent requests a supervisor decision (`contact_supervisor({ kind: "need_decision" })`).
   * Honors deleted chats, `quietChats` (user Stop), outside taint propagation,
   * and `NoticeDelivery`'s hourly wakeup budget.
   */
  async postEscalationNotice(input: {
    readonly chatId: string;
    readonly runId: string;
    readonly escalationId: string;
    readonly title: string;
    readonly summary: string;
    readonly detail: string;
    readonly outside: boolean;
  }): Promise<AgentNoticeOutcome | undefined> {
    if (this.disposed || this.deletedChats.has(input.chatId)) return undefined;
    try {
      const notice: AgentNoticeV1 = agentNotice({
        source: "subagent",
        tone: "info",
        title: input.title,
        summary: input.summary,
        ...(input.outside ? { outside: true } : {}),
      });
      const wake = !this.quietChats.has(input.chatId);
      return await this.deps.post({
        chatId: input.chatId,
        notice,
        text: input.detail,
        wake,
      });
    } catch (error) {
      this.deps.onError?.(error);
      return undefined;
    }
  }

  dispose(): void {
    this.disposed = true;
    for (const group of this.pending.values()) {
      this.deps.clearTimer(group.timer);
    }
    this.pending.clear();
    this.reflushNeeded.clear();
  }
}
