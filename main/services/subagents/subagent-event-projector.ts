import type { AssistantMessage } from "@earendil-works/pi-ai";
import {
  accumulateSubagentRunUsage,
  adaptSubagentRunSnapshotV2ToV1,
  MAX_SUBAGENT_ACTIVITY_CHARS,
  MAX_SUBAGENT_ERROR_CHARS,
  MAX_SUBAGENT_LATEST_TEXT_CHARS,
  MAX_SUBAGENT_MILESTONES,
  MAX_SUBAGENT_TASK_PREVIEW_CHARS,
  MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS,
  MAX_SUBAGENT_WARNING_CHARS,
  SUBAGENT_PROJECTION_NOTICE_KINDS,
  SUBAGENT_RUN_SNAPSHOT_VERSION,
  parseSubagentRunSnapshotV1,
  parseSubagentRunSnapshotV2,
  subagentPendingQuestionActivity,
  type SubagentRunSnapshotV1,
  type SubagentRunSnapshotV2,
  type SubagentRunState,
  type SubagentRunUsageSummaryV2,
  type SubagentMilestoneKind,
  type SubagentProjectionNoticeKind,
} from "../../../renderer/shared/subagent-runs.js";
import { reportedTokens } from "../usage-accounting.js";
import {
  subagentContextUsageFromReport,
  type SubagentContextUsageV1,
} from "../../../renderer/shared/subagent-context-usage.js";
import type { SubagentTaskRequest, SubagentTaskResult } from "./contracts.js";
import type { GenerationThinkingLevel } from "../../../renderer/shared/generation-thinking.js";
import type { SubagentModelSelectionSource } from "../../../renderer/shared/subagent-runs.js";
import {
  collapseSubagentTextToSingleLine,
  sanitizeSubagentSnapshotTextWithFacts,
} from "../../../renderer/shared/subagent-safe-text.js";

const MAX_DURABLE_LIVE_MILESTONES = 4;

export interface SubagentRunIdentity {
  runId: string;
  groupId: string;
  childId: string;
}

/** The model one child actually runs with, when per-child selection resolved it. */
export interface SubagentRunModelProjection {
  providerId: string;
  modelId: string;
  thinkingLevel: GenerationThinkingLevel;
  modelSelection: SubagentModelSelectionSource;
  contextWindow?: number;
}

export interface SubagentRunProjectorInput {
  generationId: string;
  chatId: string;
  workspaceId: string;
  modelId: string;
  /** The child model's context window, for live context-usage readings. */
  contextWindow?: number;
  /**
   * Live, non-durable context reading after each child response. It never
   * enters the run snapshot, so it cannot bump a revision or reach storage.
   */
  onContextUsage?: (runId: string, usage: SubagentContextUsageV1) => void;
  /** Synchronous authority/admission seam that runs before a new run is published. */
  prepareSnapshot?: (snapshot: SubagentRunSnapshotV1) => void;
  onSnapshot?: (snapshot: SubagentRunSnapshotV1) => void | Promise<void>;
  onControlSnapshot?: (snapshot: SubagentRunSnapshotV2) => void | Promise<void>;
  now?: () => number;
}

interface ProjectedText {
  text: string;
  truncated: boolean;
  displayFiltered: boolean;
}

function sanitizeProjectedText(value: string): { text: string; displayFiltered: boolean } {
  const sanitized = sanitizeSubagentSnapshotTextWithFacts(value);
  return {
    text: sanitized.text,
    displayFiltered: sanitized.privacyReplacement,
  };
}

function normalizeProjectedTextWithFacts(value: string): Omit<ProjectedText, "truncated"> {
  const first = sanitizeProjectedText(value);
  const normalized = Array.from(first.text.replace(/\r\n?/gu, "\n"))
    .map((character) => {
      const code = character.codePointAt(0) ?? 0;
      if (code === 0x2028 || code === 0x2029) return "\n";
      if (code === 10) return character;
      if (code <= 31 || (code >= 127 && code <= 159)) return " ";
      return character;
    })
    .join("");
  const second = sanitizeProjectedText(normalized);
  return {
    text: second.text,
    displayFiltered: first.displayFiltered || second.displayFiltered,
  };
}

function normalizeProjectedText(value: string): string {
  return normalizeProjectedTextWithFacts(value).text;
}

function boundedProjection(value: string, maximum: number, marker = "…"): ProjectedText {
  const initial = normalizeProjectedTextWithFacts(value);
  let safe = initial.text.trim();
  let displayFiltered = initial.displayFiltered;
  const safeMarker = normalizeProjectedText(marker);
  const truncated = safe.length > maximum;
  for (let attempt = 0; attempt < 8 && safe.length > maximum; attempt += 1) {
    let end = Math.max(0, maximum - safeMarker.length);
    // Do not leave an unpaired high surrogate at the truncation boundary.
    if (end > 0 && /[\uD800-\uDBFF]/u.test(safe[end - 1]!)) end -= 1;
    // Truncation can create a new credential-like suffix even when the full
    // value was safe. Re-run the privacy projection after every cut rather
    // than sending that unstable prefix to the strict snapshot parser.
    const next = normalizeProjectedTextWithFacts(`${safe.slice(0, end)}${safeMarker}`);
    safe = next.text.trim();
    displayFiltered ||= next.displayFiltered;
  }
  return {
    text: safe.length <= maximum ? safe : safeMarker.slice(0, maximum),
    truncated,
    displayFiltered,
  };
}

function bounded(value: string, maximum: number, marker = "…"): string {
  return boundedProjection(value, maximum, marker).text;
}

function boundedSingleLineProjection(
  value: string,
  maximum: number,
  marker?: string,
): ProjectedText {
  const normalized = normalizeProjectedTextWithFacts(value);
  const projected = boundedProjection(
    collapseSubagentTextToSingleLine(normalized.text),
    maximum,
    marker,
  );
  return {
    ...projected,
    displayFiltered: normalized.displayFiltered || projected.displayFiltered,
  };
}

function boundedRequiredSingleLineProjection(
  value: string,
  maximum: number,
  fallback: string,
  marker?: string,
): ProjectedText {
  const projected = boundedSingleLineProjection(value, maximum, marker);
  return {
    text: projected.text || fallback,
    truncated: projected.truncated,
    displayFiltered: projected.displayFiltered,
  };
}

function mergeProjectionNotices(
  current: readonly SubagentProjectionNoticeKind[] | undefined,
  ...notices: Array<SubagentProjectionNoticeKind | false>
): SubagentProjectionNoticeKind[] | undefined {
  const included = new Set(current);
  for (const notice of notices) if (notice) included.add(notice);
  const ordered = SUBAGENT_PROJECTION_NOTICE_KINDS.filter((notice) => included.has(notice));
  return ordered.length > 0 ? ordered : undefined;
}

function safeToolMilestone(toolName: string): {
  activity: string;
  milestone: SubagentMilestoneKind;
} {
  switch (toolName) {
    case "read_file":
      return { activity: "Reading a workspace file", milestone: "reading" };
    case "list_dir":
      return {
        activity: "Listing a workspace directory",
        milestone: "listing",
      };
    case "glob":
      return {
        activity: "Matching workspace file names",
        milestone: "matching",
      };
    case "grep":
      return { activity: "Searching workspace text", milestone: "searching" };
    case "write_file":
    case "edit_file":
      return {
        activity: "Preparing a workspace update",
        milestone: "inspecting",
      };
    case "run_command":
      return {
        activity: "Preparing a command",
        milestone: "inspecting",
      };
    case "web_search":
      return {
        activity: "Using public-web access",
        milestone: "inspecting",
      };
    case "subagent":
      return {
        activity: "Preparing a delegation",
        milestone: "inspecting",
      };
    case "contact_supervisor":
      return {
        activity: "Contacting supervisor",
        milestone: "inspecting",
      };
    case "submit_result":
      return {
        activity: "Submitting structured result",
        milestone: "inspecting",
      };
    default:
      // A child's only `<server>__<tool>` names are its scoped MCP tools.
      return toolName.includes("__")
        ? {
            activity: "Preparing connector access",
            milestone: "inspecting",
          }
        : { activity: "Preparing a tool", milestone: "inspecting" };
  }
}

function appendMilestone(
  current: readonly SubagentMilestoneKind[] | undefined,
  next: SubagentMilestoneKind,
): SubagentMilestoneKind[] {
  const milestones = current ?? [];
  if (milestones[milestones.length - 1] === next || milestones.length >= MAX_SUBAGENT_MILESTONES) {
    return [...milestones];
  }
  return [...milestones, next];
}

function stateForResult(result: SubagentTaskResult): SubagentRunState {
  return result.status;
}

/**
 * Converts child lifecycle facts into a strict renderer-safe projection. Raw
 * tool arguments/results, reasoning, prompts, and runtime transport data never
 * enter this class.
 */
export class SubagentEventProjector {
  private readonly records = new Map<string, SubagentRunSnapshotV1>();
  private readonly usageByRunId = new Map<string, SubagentRunUsageSummaryV2>();
  private readonly durableLiveMilestones = new Map<string, number>();
  private readonly contextWindows = new Map<string, number | undefined>();
  private readonly now: () => number;
  private persistenceTail: Promise<void> = Promise.resolve();
  private persistenceError: unknown;

  constructor(private readonly input: SubagentRunProjectorInput) {
    this.now = input.now ?? Date.now;
  }

  begin(
    identity: SubagentRunIdentity,
    request: SubagentTaskRequest,
    model?: SubagentRunModelProjection,
  ): void {
    if (this.records.has(identity.runId)) {
      throw new Error("Subagent run identity was reused.");
    }
    const now = this.now();
    const taskPreview = boundedRequiredSingleLineProjection(
      request.task,
      MAX_SUBAGENT_TASK_PREVIEW_CHARS,
      "Private task details redacted.",
      "... [task preview truncated]",
    );
    const label = boundedRequiredSingleLineProjection(request.label, 120, "Subagent task");
    const modelId = boundedRequiredSingleLineProjection(
      model?.modelId ?? this.input.modelId,
      160,
      "Unknown model",
    );
    const providerId = model
      ? boundedRequiredSingleLineProjection(model.providerId, 160, "Unknown provider")
      : undefined;
    const projectionNotices = mergeProjectionNotices(
      undefined,
      taskPreview.truncated && "task_truncated",
      (taskPreview.displayFiltered ||
        label.displayFiltered ||
        modelId.displayFiltered ||
        providerId?.displayFiltered === true) &&
        "display_filtered",
    );
    this.publish({
      version: SUBAGENT_RUN_SNAPSHOT_VERSION,
      ...identity,
      generationId: this.input.generationId,
      chatId: this.input.chatId,
      workspaceId: this.input.workspaceId,
      revision: 1,
      role: request.role,
      label: label.text,
      taskPreview: taskPreview.text,
      state: "queued",
      activity: "Waiting for an execution slot",
      startedAt: now,
      updatedAt: now,
      modelId: modelId.text,
      ...(model && providerId
        ? {
            providerId: providerId.text,
            thinkingLevel: model.thinkingLevel,
            modelSelection: model.modelSelection,
          }
        : {}),
      turns: 0,
      tools: 0,
      tokens: 0,
      milestones: [],
      ...(projectionNotices ? { projectionNotices } : {}),
      warnings: [],
    });
    this.durableLiveMilestones.set(identity.runId, 0);
    this.contextWindows.set(identity.runId, model ? model.contextWindow : this.input.contextWindow);
  }

  starting(runId: string): void {
    this.update(runId, {
      state: "starting",
      activity: "Starting a fresh child agent",
    });
  }

  running(runId: string): void {
    this.update(runId, {
      state: "running",
      activity: "Reviewing workspace context",
    });
  }

  verifying(runId: string, activity = "Verifying acceptance checks"): void {
    const current = this.require(runId);
    if (current.finishedAt !== undefined) return;
    this.update(runId, {
      activity:
        boundedSingleLineProjection(activity, MAX_SUBAGENT_ACTIVITY_CHARS).text ||
        "Verifying acceptance checks",
    });
  }

  /**
   * Persist a non-terminal `needs_attention` transition (for example a live
   * `contact_supervisor` `interview_request`), normalizing the question via
   * `subagentPendingQuestionActivity` (≤160 chars single-line redacted).
   */
  needsAttention(runId: string, question: string): void {
    const current = this.require(runId);
    if (current.finishedAt !== undefined) return;
    this.update(
      runId,
      {
        activity: subagentPendingQuestionActivity(question),
      },
      undefined,
      true,
    );
  }

  /** Clear pending-question activity once answered or timed out. */
  resumedFromAttention(runId: string, activity = "Continuing work"): void {
    const current = this.require(runId);
    if (current.finishedAt !== undefined || current.state !== "running") return;
    this.update(
      runId,
      {
        activity: bounded(activity, MAX_SUBAGENT_ACTIVITY_CHARS) || "Continuing work",
      },
      undefined,
      true,
    );
  }

  /** Non-blocking progress activity update from `contact_supervisor({ kind: "progress_update" })`. */
  activityUpdated(runId: string, activity: string): void {
    const current = this.require(runId);
    if (current.finishedAt !== undefined || current.state !== "running") return;
    const safeActivity = subagentPendingQuestionActivity(activity);
    if (safeActivity === current.activity) return;
    this.update(runId, { activity: safeActivity }, undefined, false);
  }

  turnStarted(runId: string): void {
    const current = this.require(runId);
    this.update(runId, { turns: current.turns + 1 }, undefined, false);
  }

  toolStarted(runId: string, toolName: string): void {
    const current = this.require(runId);
    const projected = safeToolMilestone(toolName);
    const activity = bounded(projected.activity, MAX_SUBAGENT_ACTIVITY_CHARS);
    const milestones = this.durableLiveMilestones.get(runId) ?? 0;
    const durable = activity !== current.activity && milestones < MAX_DURABLE_LIVE_MILESTONES;
    if (durable) this.durableLiveMilestones.set(runId, milestones + 1);
    this.update(
      runId,
      {
        tools: current.tools + 1,
        activity,
        milestones: appendMilestone(current.milestones, projected.milestone),
      },
      undefined,
      durable,
    );
  }

  textDelta(runId: string, delta: string): void {
    const current = this.require(runId);
    // A stream fragment cannot be proven safe in isolation: a later delta may
    // complete a credential or path prefix. V1 therefore exposes activity
    // while the child is live and publishes text only from the terminal result,
    // where the complete bounded value can be sanitized in one pass.
    void delta;
    if (current.activity === "Writing its report") return;
    const milestones = this.durableLiveMilestones.get(runId) ?? 0;
    const durable = milestones < MAX_DURABLE_LIVE_MILESTONES;
    if (durable) this.durableLiveMilestones.set(runId, milestones + 1);
    this.update(
      runId,
      {
        activity: "Writing its report",
        milestones: appendMilestone(current.milestones, "composing"),
      },
      undefined,
      durable,
    );
  }

  usageForRun(runId: string): SubagentRunUsageSummaryV2 | undefined {
    const entry = this.usageByRunId.get(runId);
    return entry ? { ...entry } : undefined;
  }

  usage(runId: string, message: AssistantMessage): void {
    const current = this.require(runId);
    const breakdown = reportedTokens(message.usage);
    const reported = breakdown?.total ?? 0;
    this.publishContextUsage(current, reported);
    const tokens = Number.isSafeInteger(reported)
      ? reported
      : Math.min(Number.MAX_SAFE_INTEGER, Math.max(0, Math.floor(reported)));
    if (breakdown) {
      const nextUsage = accumulateSubagentRunUsage(this.usageByRunId.get(runId), {
        inputTokens: breakdown.input,
        outputTokens: breakdown.output,
        cacheReadTokens: breakdown.cacheRead,
        cacheWriteTokens: breakdown.cacheWrite,
        turns: 1,
        estimatedCostUsd: message.usage?.cost?.total,
      });
      this.usageByRunId.set(runId, nextUsage);
    }
    this.update(
      runId,
      {
        tokens: Math.min(Number.MAX_SAFE_INTEGER, current.tokens + tokens),
      },
      undefined,
      false,
    );
  }

  finish(runId: string, result: SubagentTaskResult): void {
    if (result.usage) {
      const existing = this.usageByRunId.get(runId);
      const merged: SubagentRunUsageSummaryV2 = {
        inputTokens: Math.max(existing?.inputTokens ?? 0, result.usage.inputTokens),
        outputTokens: Math.max(existing?.outputTokens ?? 0, result.usage.outputTokens),
        cacheReadTokens: Math.max(existing?.cacheReadTokens ?? 0, result.usage.cacheReadTokens),
        cacheWriteTokens: Math.max(existing?.cacheWriteTokens ?? 0, result.usage.cacheWriteTokens),
        turns: Math.max(existing?.turns ?? 0, result.usage.turns),
        ...(existing?.estimatedCostUsd !== undefined || result.usage.estimatedCostUsd !== undefined
          ? {
              estimatedCostUsd: Math.max(
                existing?.estimatedCostUsd ?? 0,
                result.usage.estimatedCostUsd ?? 0,
              ),
            }
          : {}),
      };
      this.usageByRunId.set(runId, merged);
    }
    const current = this.require(runId);
    const now = this.now();
    const warningProjection = result.warning
      ? boundedSingleLineProjection(result.warning, MAX_SUBAGENT_WARNING_CHARS)
      : undefined;
    const projectedWarning = warningProjection?.text ?? "";
    const warning = projectedWarning || undefined;
    // A helper that stopped, failed or timed out without a report has no
    // Result: its warning is shown once, in the warning notice, rather than
    // being copied into the Result body as well.
    const hasReport = Boolean(result.summary) || result.status === "completed";
    const terminalProjection = hasReport
      ? boundedProjection(
          result.summary || "[No textual result.]",
          MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS,
          "\n\n… [report truncated]",
        )
      : undefined;
    const terminalMarkdown = terminalProjection
      ? terminalProjection.text || "[No textual result.]"
      : undefined;
    const latestProjection = boundedProjection(
      result.summary || "",
      MAX_SUBAGENT_LATEST_TEXT_CHARS,
    );
    const latestText = latestProjection.text || undefined;
    const errorProjection = boundedSingleLineProjection(
      result.warning || "This helper couldn't finish.",
      MAX_SUBAGENT_ERROR_CHARS,
    );
    const error = errorProjection.text || "This helper couldn't finish.";
    const projectionNotices = mergeProjectionNotices(
      current.projectionNotices,
      terminalProjection !== undefined &&
        (result.summaryTruncated === true || terminalProjection.truncated) &&
        "report_truncated",
      (terminalProjection?.displayFiltered === true ||
        warningProjection?.displayFiltered === true ||
        (result.status === "failed" && errorProjection.displayFiltered)) &&
        "display_filtered",
    );
    const state = stateForResult(result);
    this.update(
      runId,
      {
        state,
        activity: undefined,
        finishedAt: now,
        ...(latestText ? { latestText } : {}),
        ...(terminalMarkdown ? { terminalMarkdown } : {}),
        ...(projectionNotices ? { projectionNotices } : {}),
        ...(result.status === "failed"
          ? {
              error,
            }
          : {}),
        warnings: warning ? [warning] : [],
      },
      now,
    );
  }

  /**
   * Apply the only foreground control transition that can arrive outside the
   * child telemetry stream. The private V2 record stays canonical while the
   * internal renderer projection becomes terminal synchronously, fencing every
   * late starting/running/finish callback before durability is acknowledged.
   */
  applyControlSnapshot(value: SubagentRunSnapshotV2): SubagentRunSnapshotV1 {
    const control = parseSubagentRunSnapshotV2(value);
    if (!control || control.state !== "stopped") {
      throw new Error("Invalid subagent terminal control snapshot.");
    }
    const current = this.require(control.runId);
    if (
      current.finishedAt !== undefined ||
      control.revision <= current.revision ||
      control.groupId !== current.groupId ||
      control.generationId !== current.generationId ||
      control.childId !== current.childId ||
      control.chatId !== current.chatId ||
      control.workspaceId !== current.workspaceId ||
      control.role !== current.role ||
      control.label !== current.label ||
      control.taskPreview !== current.taskPreview ||
      JSON.stringify(control.projectionNotices ?? []) !==
        JSON.stringify(current.projectionNotices ?? []) ||
      control.startedAt !== current.startedAt ||
      control.modelId !== current.modelId ||
      control.providerId !== current.providerId ||
      control.thinkingLevel !== current.thinkingLevel ||
      control.modelSelection !== current.modelSelection ||
      control.updatedAt < current.updatedAt ||
      control.turns < current.turns ||
      control.tools < current.tools ||
      control.tokens < current.tokens
    ) {
      throw new Error(
        "Subagent control snapshot changed immutable run identity or moved backward.",
      );
    }
    const projected = adaptSubagentRunSnapshotV2ToV1(control);
    if (!projected || projected.finishedAt === undefined) {
      throw new Error("Subagent control snapshot could not be projected safely.");
    }
    this.records.set(projected.runId, projected);
    this.enqueuePersistence(() =>
      Promise.resolve(this.input.onControlSnapshot?.(structuredClone(control))),
    );
    return structuredClone(projected);
  }

  snapshot(): SubagentRunSnapshotV1[] {
    return [...this.records.values()]
      .sort(
        (left, right) => left.startedAt - right.startedAt || left.runId.localeCompare(right.runId),
      )
      .map((record) => structuredClone(record));
  }

  async flush(): Promise<void> {
    await this.persistenceTail;
    if (this.persistenceError) throw this.persistenceError;
  }

  private publishContextUsage(current: SubagentRunSnapshotV1, reported: number): void {
    if (current.finishedAt !== undefined || !this.input.onContextUsage) return;
    const usage = subagentContextUsageFromReport(
      reported,
      this.contextWindows.has(current.runId)
        ? this.contextWindows.get(current.runId)
        : this.input.contextWindow,
    );
    if (!usage) return;
    try {
      this.input.onContextUsage(current.runId, usage);
    } catch {
      // A presentation-only observer must never affect the child run.
    }
  }

  private require(runId: string): SubagentRunSnapshotV1 {
    const record = this.records.get(runId);
    if (!record) throw new Error("Unknown subagent run.");
    return record;
  }

  private update(
    runId: string,
    patch: Partial<
      Pick<
        SubagentRunSnapshotV1,
        | "state"
        | "activity"
        | "finishedAt"
        | "turns"
        | "tools"
        | "tokens"
        | "milestones"
        | "projectionNotices"
        | "latestText"
        | "terminalMarkdown"
        | "error"
        | "warnings"
      >
    >,
    updatedAt = this.now(),
    durable = true,
  ): void {
    const current = this.require(runId);
    if (current.finishedAt !== undefined) return;
    const monotonicUpdatedAt = Math.max(current.updatedAt, updatedAt);
    const next: SubagentRunSnapshotV1 = {
      ...current,
      ...patch,
      revision: current.revision + 1,
      updatedAt: monotonicUpdatedAt,
      ...(patch.finishedAt !== undefined
        ? { finishedAt: Math.max(monotonicUpdatedAt, patch.finishedAt) }
        : {}),
    };
    for (const key of [
      "activity",
      "finishedAt",
      "latestText",
      "terminalMarkdown",
      "error",
    ] as const) {
      if (patch[key] === undefined && key in patch) delete next[key];
    }
    this.publish(next, durable);
  }

  private publish(candidate: SubagentRunSnapshotV1, durable = true): void {
    const snapshot = parseSubagentRunSnapshotV1(candidate);
    if (!snapshot) throw new Error("Invalid renderer-safe subagent snapshot.");
    if (!this.records.has(snapshot.runId)) {
      this.input.prepareSnapshot?.(structuredClone(snapshot));
    }
    this.records.set(snapshot.runId, snapshot);
    if (!durable || !this.input.onSnapshot) return;
    this.enqueuePersistence(() =>
      Promise.resolve(this.input.onSnapshot?.(structuredClone(snapshot))),
    );
  }

  private enqueuePersistence(operation: () => Promise<void>): void {
    const result = this.persistenceTail.then(operation, operation);
    this.persistenceTail = result.then(
      () => undefined,
      (error) => {
        this.persistenceError ??= error;
      },
    );
  }
}
