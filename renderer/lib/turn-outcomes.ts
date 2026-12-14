import type { Attachment } from "./types";
import type { AgentActivity } from "./agent-activity";
import { activityIssueCount, isStoppedByUser } from "./agent-steps";
import type { BrowserRecordingRecapV1 } from "../shared/browser-recording";
import { withoutGrabbedElementThumbnails } from "../shared/browser-element-grab";
import { isCanonicalRasterImageMimeType } from "../shared/attachment-contract";
import {
  isToolStep,
  latestActiveAgentStep,
  type AgentToolStep,
  type GenerationTimeline,
} from "../shared/generation-timeline";
import {
  assistantPresentationRows,
  liveAssistantPresentationRows,
} from "./assistant-message-presentation";
import { ASK_USER_QUESTION_TOOL_NAME } from "../shared/ask-user-question";
import { RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME } from "../shared/generative-ui";
import type { SubagentMessageReferenceV1, SubagentRunSnapshot } from "../shared/subagent-runs";

export interface TurnDiffFile {
  path: string;
  operation?: "written" | "edited" | "deleted" | "moved";
  additions: number;
  deletions: number;
}

export type TurnOutcome =
  | {
      id: string;
      kind: "issue";
      count: number;
      label: string;
      stepIds: string[];
    }
  | {
      id: string;
      kind: "diff";
      files: TurnDiffFile[];
      totalAdditions: number;
      totalDeletions: number;
    }
  | {
      id: string;
      kind: "image";
      attachment: Attachment;
      index: number;
    }
  | {
      id: string;
      kind: "file";
      attachment: Attachment;
    }
  | {
      id: string;
      kind: "recording";
      recording: BrowserRecordingRecapV1;
      stepId: string;
    }
  | {
      id: string;
      kind: "artifact";
      title: string;
      stepId: string;
    }
  | {
      id: string;
      kind: "subagent";
      count: number;
      needsAttention: number;
      runIds: string[];
      label: string;
    }
  | {
      id: string;
      kind: "check";
      count: number;
      title: string;
      durationMs?: number;
    };

export interface DeriveTurnOutcomesInput {
  timeline?: GenerationTimeline | null;
  attachments?: readonly Attachment[];
  subagents?: readonly SubagentRunSnapshot[];
  subagentReference?: SubagentMessageReferenceV1 | null;
}

export interface WorkingBubblePhase {
  label: string;
  mark: AgentActivity["mark"];
  tone: "default" | "warning";
  counter?: string;
  canRetryNow?: boolean;
}

export const FILE_MUTATION_TOOLS = new Set(["write_file", "edit_file", "delete_file", "move_file"]);
export const READ_ONLY_TOOLS = new Set([
  "read_file",
  "list_dir",
  "glob",
  "grep",
  "web_search",
  "vcc_recall",
  "compact_context",
  "todo",
  "browser_status",
  "browser_snapshot",
  "browser_scroll",
  "browser_wait_for",
  "browser_resize",
  "device_list",
]);
const VERIFICATION_DETAIL_PATTERN =
  /\b(test|tests|lint|type-?check|format:check|build|verify|checks|vitest|jest|playwright|pytest|cargo\s+test|go\s+test|tsc)\b/iu;
const IMAGE_TOOL_PATTERN = /^(?:generate|display|share)_image$/u;
const SEARCH_READ_TOOL_PATTERN =
  /(?:^|[_:-])(find|glob|grep|list|read|search|web_fetch|vcc_recall)(?:$|[_:-])/iu;
const SUBAGENT_TOOL_PATTERN = /^(?:agent_)?subagent/u;

/** Normalize workspace-relative paths to canonical POSIX form for deduplication and git:review matching. */
export function normalizeWorkspaceRelativePath(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  let normalized = raw.trim().replace(/\\/gu, "/").replace(/\/+/gu, "/");
  while (normalized.startsWith("./")) {
    normalized = normalized.slice(2);
  }
  while (normalized.endsWith("/") && normalized.length > 1) {
    normalized = normalized.slice(0, -1);
  }
  return normalized.length > 0 && normalized !== "." ? normalized : undefined;
}

function clampNonNegativeInt(value: number | undefined): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return 0;
  return Math.trunc(value);
}

function isImageAttachment(attachment: Attachment): boolean {
  if (attachment.kind !== "image") return false;
  if (!isCanonicalRasterImageMimeType(attachment.mimeType)) return false;
  return Boolean(attachment.data || attachment.url?.startsWith("aiden-attachment:"));
}

function normalizeMutationOperation(step: AgentToolStep): TurnDiffFile["operation"] {
  if (step.producedFile?.operation) return step.producedFile.operation;
  if (step.toolName === "delete_file") return "deleted";
  if (step.toolName === "move_file") return "moved";
  if (step.toolName === "write_file") return "written";
  if (step.toolName === "edit_file") return "edited";
  return undefined;
}

function isWorkspaceArtifactMutation(step: AgentToolStep): boolean {
  if (step.toolName !== "workspace_artifact") return false;
  if (step.status !== "completed") return false;
  const label = step.label.toLowerCase();
  return (
    label.includes("creat") ||
    label.includes("updat") ||
    label.includes("sav") ||
    label.includes("writ") ||
    label.includes("restor")
  );
}

function isVerificationCommand(step: AgentToolStep): boolean {
  if (step.status !== "completed") return false;
  if (step.toolName !== "run_command" && step.toolName !== "computer_shell") {
    return false;
  }
  const text = `${step.label} ${step.detail ?? ""}`;
  return VERIFICATION_DETAIL_PATTERN.test(text);
}

function stepDurationMs(step: AgentToolStep): number | undefined {
  if (step.finishedAt === undefined) return undefined;
  const delta = step.finishedAt - step.startedAt;
  return Number.isFinite(delta) && delta >= 0 ? delta : undefined;
}

// WeakMap cache for settled turns with no dynamic live subagent snapshots.
const settledOutcomesCache = new WeakMap<
  GenerationTimeline,
  {
    attachments: readonly Attachment[] | undefined;
    subagentReference: SubagentMessageReferenceV1 | null | undefined;
    result: TurnOutcome[];
  }
>();

/**
 * Distills a potentially long, noisy turn timeline + attachments into a tiny,
 * priority-ordered set of high-signal outcome items in a single pass over
 * `timeline.steps`. Pure and deterministic: reads only host-confirmed fields,
 * never parses prose.
 */
export function deriveTurnOutcomes({
  timeline,
  attachments,
  subagents,
  subagentReference,
}: DeriveTurnOutcomesInput): TurnOutcome[] {
  const hasLiveSubagents = Boolean(subagents && subagents.length > 0);
  if (timeline && !hasLiveSubagents) {
    const cached = settledOutcomesCache.get(timeline);
    if (
      cached &&
      cached.attachments === attachments &&
      cached.subagentReference === subagentReference
    ) {
      return cached.result;
    }
  }

  const outcomes: TurnOutcome[] = [];
  const steps = timeline?.steps ?? [];

  let issueStepIds: string[] | null = null;
  let seenIssueIds: Set<string> | null = null;
  if (timeline?.claimCheck?.stepIds?.length) {
    issueStepIds = [];
    seenIssueIds = new Set<string>();
    for (const id of timeline.claimCheck.stepIds) {
      if (!seenIssueIds.has(id)) {
        seenIssueIds.add(id);
        issueStepIds.push(id);
      }
    }
  }

  let diffByPath: Map<string, TurnDiffFile> | null = null;
  let recordings: Extract<TurnOutcome, { kind: "recording" }>[] | null = null;
  let artifacts: Extract<TurnOutcome, { kind: "artifact" }>[] | null = null;
  let seenArtifacts: Set<string> | null = null;
  let checks: AgentToolStep[] | null = null;

  for (const step of steps) {
    if (!isToolStep(step)) continue;

    if (timeline) {
      const isUnexpectedCancel = step.status === "cancelled" && !isStoppedByUser(timeline, step);
      if (step.status === "failed" || step.status === "blocked" || isUnexpectedCancel) {
        seenIssueIds ??= new Set<string>();
        issueStepIds ??= [];
        if (!seenIssueIds.has(step.id)) {
          seenIssueIds.add(step.id);
          issueStepIds.push(step.id);
        }
      }
    }

    if (step.status === "completed" && !READ_ONLY_TOOLS.has(step.toolName)) {
      if (
        FILE_MUTATION_TOOLS.has(step.toolName) ||
        Boolean(step.producedFile) ||
        Boolean(step.lineChanges)
      ) {
        const path = normalizeWorkspaceRelativePath(step.producedFile?.relativePath ?? step.target);
        if (path) {
          diffByPath ??= new Map<string, TurnDiffFile>();
          const additions = clampNonNegativeInt(step.lineChanges?.additions);
          const deletions = clampNonNegativeInt(step.lineChanges?.deletions);
          const operation = normalizeMutationOperation(step);
          const existing = diffByPath.get(path);
          if (existing) {
            existing.additions += additions;
            existing.deletions += deletions;
            if (operation) existing.operation = operation;
          } else {
            diffByPath.set(path, { path, operation, additions, deletions });
          }
        }
      }
    }

    if (step.recording) {
      recordings ??= [];
      recordings.push({
        id: `recording:${step.id}`,
        kind: "recording",
        recording: step.recording,
        stepId: step.id,
      });
    }

    if (isWorkspaceArtifactMutation(step)) {
      seenArtifacts ??= new Set<string>();
      const title = step.detail?.trim() || step.label;
      const dedupKey = title.toLowerCase();
      if (!seenArtifacts.has(dedupKey)) {
        seenArtifacts.add(dedupKey);
        artifacts ??= [];
        artifacts.push({
          id: `artifact:${step.id}`,
          kind: "artifact",
          title,
          stepId: step.id,
        });
      }
    }

    if (isVerificationCommand(step)) {
      checks ??= [];
      checks.push(step);
    }
  }

  // Priority 1 — Issues / unverified claims (never silently buried)
  if (timeline) {
    const issueCount = Math.max(issueStepIds?.length ?? 0, activityIssueCount(timeline));
    if (issueCount > 0 || timeline.claimCheck) {
      const displayCount = Math.max(1, issueCount);
      outcomes.push({
        id: "issue",
        kind: "issue",
        count: displayCount,
        label: displayCount === 1 ? "1 issue" : `${displayCount} issues`,
        stepIds: issueStepIds ?? [],
      });
    }
  }

  // Priority 2 — Consolidated code diff card across host-confirmed completed file mutations
  if (diffByPath && diffByPath.size > 0) {
    const files = [...diffByPath.values()];
    let totalAdditions = 0;
    let totalDeletions = 0;
    for (const file of files) {
      totalAdditions += file.additions;
      totalDeletions += file.deletions;
    }
    outcomes.push({
      id: "diff",
      kind: "diff",
      files,
      totalAdditions,
      totalDeletions,
    });
  }

  // Priority 3 — Visual media & file attachments: generated/displayed images, non-image files & browser recordings
  if (attachments && attachments.length > 0) {
    const visibleAttachments = withoutGrabbedElementThumbnails(attachments);
    let imageIndex = 0;
    for (const attachment of visibleAttachments) {
      if (isImageAttachment(attachment)) {
        outcomes.push({
          id: `image:${attachment.id}`,
          kind: "image",
          attachment,
          index: imageIndex++,
        });
      } else {
        outcomes.push({
          id: `file:${attachment.id}`,
          kind: "file",
          attachment,
        });
      }
    }
  }
  if (recordings) {
    for (const rec of recordings) outcomes.push(rec);
  }

  // Priority 4 — Created/updated/restored workspace artifact pages
  if (artifacts) {
    for (const artifact of artifacts) outcomes.push(artifact);
  }

  // Priority 5 — Spawned subagents (union live snapshots + persisted reference, collapsed to 1 group)
  if (hasLiveSubagents || subagentReference?.runIds?.length) {
    const mergedRunIds: string[] = [];
    const seenRunIds = new Set<string>();
    let needsAttention = 0;
    for (const run of subagents ?? []) {
      if (run.state === "needs_attention") needsAttention += 1;
      if (!seenRunIds.has(run.runId)) {
        seenRunIds.add(run.runId);
        mergedRunIds.push(run.runId);
      }
    }
    for (const runId of subagentReference?.runIds ?? []) {
      if (!seenRunIds.has(runId)) {
        seenRunIds.add(runId);
        mergedRunIds.push(runId);
      }
    }
    if (mergedRunIds.length > 0) {
      const singleLabel =
        mergedRunIds.length === 1
          ? (subagents?.[0]?.label ??
            subagents?.[0]?.role ??
            subagentReference?.items?.[0]?.label ??
            subagentReference?.items?.[0]?.role ??
            "1 scout")
          : `${mergedRunIds.length} scouts`;
      outcomes.push({
        id: "subagent",
        kind: "subagent",
        count: mergedRunIds.length,
        needsAttention,
        runIds: mergedRunIds,
        label: singleLabel,
      });
    }
  }

  // Priority 6 — Passing verification commands (at most 1 collapsed card)
  if (checks && checks.length > 0) {
    let totalDurationMs = 0;
    let hasDuration = false;
    for (const check of checks) {
      const ms = stepDurationMs(check);
      if (ms !== undefined) {
        totalDurationMs += ms;
        hasDuration = true;
      }
    }
    const title =
      checks.length === 1
        ? checks[0].detail?.trim() || "Checks passed"
        : `${checks.length} checks passed`;
    outcomes.push({
      id: "check",
      kind: "check",
      count: checks.length,
      title,
      durationMs: hasDuration ? totalDurationMs : undefined,
    });
  }

  if (timeline && !hasLiveSubagents) {
    settledOutcomesCache.set(timeline, { attachments, subagentReference, result: outcomes });
  }

  return outcomes;
}

/**
 * Coalesces raw tool/activity signals into one calm human phase for the single
 * AI working bubble — never leaking raw tool names, paths, or commands.
 */
export function resolveWorkingBubblePhase(
  activity: AgentActivity | null | undefined,
  timeline: GenerationTimeline | null | undefined,
): WorkingBubblePhase {
  if (activity?.phase === "stopping") {
    return { label: "Stopping…", mark: "bounce", tone: "default" };
  }
  if (activity?.phase === "waiting") {
    return { label: "Waiting on your approval", mark: "glance", tone: "warning" };
  }
  if (activity?.phase === "limited" || activity?.phase === "retrying") {
    return {
      label: activity.label,
      mark: "glance",
      tone: "warning",
      canRetryNow: activity.canRetryNow,
    };
  }

  const activeStep = latestActiveAgentStep(timeline ?? null);
  if (activeStep && isToolStep(activeStep) && activeStep.status === "awaiting_approval") {
    return { label: "Waiting on your approval", mark: "glance", tone: "warning" };
  }

  const editedPaths = new Set<string>();
  for (const step of timeline?.steps ?? []) {
    if (!isToolStep(step)) continue;
    if (READ_ONLY_TOOLS.has(step.toolName)) continue;
    if (step.status !== "completed" && step.status !== "running") continue;
    if (
      FILE_MUTATION_TOOLS.has(step.toolName) ||
      Boolean(step.producedFile) ||
      Boolean(step.lineChanges)
    ) {
      const path = normalizeWorkspaceRelativePath(step.producedFile?.relativePath ?? step.target);
      if (path) editedPaths.add(path);
    }
  }
  const fileCounter =
    editedPaths.size > 0
      ? editedPaths.size === 1
        ? "1 file"
        : `${editedPaths.size} files`
      : undefined;

  if (activeStep && isToolStep(activeStep)) {
    const name = activeStep.toolName;
    if (name === ASK_USER_QUESTION_TOOL_NAME) {
      return { label: "Waiting for your answer", mark: "glance", tone: "warning" };
    }
    if (
      name === RENDER_ARTIFACT_TOOL_NAME ||
      name === RENDER_UI_TOOL_NAME ||
      IMAGE_TOOL_PATTERN.test(name)
    ) {
      return { label: "Creating visual…", mark: "scan-grid", tone: "default" };
    }
    if (FILE_MUTATION_TOOLS.has(name)) {
      return {
        label: "Making changes…",
        mark: "quad-shuffle",
        tone: "default",
        counter: fileCounter,
      };
    }
    if (name === "run_command" || name === "computer_shell") {
      const isCheck = VERIFICATION_DETAIL_PATTERN.test(
        `${activeStep.label} ${activeStep.detail ?? ""}`,
      );
      return {
        label: isCheck ? "Running checks…" : "Working on it…",
        mark: "quad-shuffle",
        tone: "default",
        counter: fileCounter,
      };
    }
    if (SUBAGENT_TOOL_PATTERN.test(name)) {
      return { label: "Coordinating scouts…", mark: "quad-shuffle", tone: "default" };
    }
    if (name !== "device_list" && SEARCH_READ_TOOL_PATTERN.test(name)) {
      const isWeb = name.includes("web") || name.includes("search");
      return {
        label: isWeb ? "Searching…" : "Reading files…",
        mark: "scan-grid",
        tone: "default",
      };
    }
    return {
      label: "Working on it…",
      mark: "quad-shuffle",
      tone: "default",
      counter: fileCounter,
    };
  }

  if (activity?.phase === "visualizing") {
    return { label: "Creating visual…", mark: "scan-grid", tone: "default" };
  }
  if (activity?.phase === "searching") {
    return { label: "Reading files…", mark: "scan-grid", tone: "default" };
  }
  if (activity?.phase === "responding") {
    return { label: "Writing reply…", mark: "compose", tone: "default", counter: fileCounter };
  }

  return {
    label: "Working on it…",
    mark: activity?.mark ?? "tri-step",
    tone: "default",
    counter: fileCounter,
  };
}

export interface ExtractedFinalAnswer {
  /** Visible answer prose (keeping substantive pre-tool/pre-visual prose intact). */
  finalContent: string;
  /** Offset into `content` where the kept prose begins (used for streaming reveal alignment). */
  startOffset: number;
  /** Brief transitional pre-tool narration segments moved to Work Trace. */
  suppressedNarration: string[];
  /** True when tools/thinking are running and no substantive visible prose has appeared yet. */
  workingBeforeFinalAnswer: boolean;
}

const EMPTY_STRINGS: readonly string[] = [];
const BRIEF_PRE_TOOL_FILLER_MAX_CHARS = 160;
const BRIEF_PRE_TOOL_FILLER_PREFIX =
  /^(?:(?:sure|ok(?:ay)?|got it|alright|right|great|first|next|now|then)[,!.\s]+)?(?:let me|i(?:'ll| will|'m going to| am going to)|checking|looking|reading|searching|inspecting|exploring|running|fetching|opening|reviewing|verifying|investigating|updating|editing|fixing|creating|writing|building|testing|taking a look|hold on|one moment)\b/iu;
const MARKDOWN_STRUCTURE_PATTERN =
  /(?:```|~~~|^\s*#{1,6}\s|^\s*(?:[-*+]|\d+\.)\s|^\s*>\s|^\s*\|.*\|.*\||!\[[^\]]*\]\(|\[[^\]]+\]\()/mu;

function hasNonWhitespaceText(text: string | null | undefined): boolean {
  return Boolean(text && /\S/u.test(text));
}

/**
 * Only short, single-paragraph transitional tool narration ("Let me check
 * styles.css.") may tuck into Work Trace. Substantive explanations, lists,
 * code blocks, headings, links, or visual intros always stay visible in the
 * answer bubble, Copy, and ⌘F.
 */
function isBriefPreToolFiller(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > BRIEF_PRE_TOOL_FILLER_MAX_CHARS) return false;
  if (trimmed.includes("\n\n")) return false;
  if (trimmed.split("\n").length > 2) return false;
  if (MARKDOWN_STRUCTURE_PATTERN.test(trimmed)) return false;
  return BRIEF_PRE_TOOL_FILLER_PREFIX.test(trimmed);
}

const settledExtractCache = new WeakMap<
  GenerationTimeline,
  { content: string; result: ExtractedFinalAnswer }
>();

const streamingExtractCache = new WeakMap<
  GenerationTimeline,
  {
    activeWork: boolean;
    hasTailTextRow: boolean;
    prefixKept: string;
    startOffset: number;
    tailStartOffset: number;
    suppressedNarration: string[];
    prefixSnapshot: string;
  }
>();

function trimLeadingWithOffset(
  text: string,
  baseOffset: number,
): { trimmed: string; offset: number } {
  const leadingTrim = text.length - text.trimStart().length;
  return {
    trimmed: leadingTrim > 0 ? text.slice(leadingTrim) : text,
    offset: baseOffset + leadingTrim,
  };
}

/**
 * Separates visible answer prose from brief transitional pre-tool filler
 * ("Let me check composer.tsx…") while keeping substantive pre-tool/pre-visual
 * prose visible in the bubble, Copy, and ⌘F.
 *
 * Uses WeakMap caching keyed on `timeline` with consistent leading-whitespace
 * trimming on both tick 1 and tick 2 so `StreamingMarkdownReveal`'s monotonic
 * prefix check never resets or flashes blank.
 */
export function extractFinalAnswer(
  content: string,
  timeline: GenerationTimeline | null | undefined,
  _reasoning = "",
  streaming = false,
): ExtractedFinalAnswer {
  if (!timeline?.steps.length) {
    return {
      finalContent: content,
      startOffset: 0,
      suppressedNarration: EMPTY_STRINGS as string[],
      workingBeforeFinalAnswer: streaming && !hasNonWhitespaceText(content),
    };
  }

  if (!streaming) {
    const cached = settledExtractCache.get(timeline);
    if (cached && cached.content === content) return cached.result;
  } else {
    const cached = streamingExtractCache.get(timeline);
    if (
      cached &&
      !cached.activeWork &&
      cached.hasTailTextRow &&
      content.length >= cached.tailStartOffset &&
      content.startsWith(cached.prefixSnapshot)
    ) {
      const tail = content.slice(cached.tailStartOffset);
      if (hasNonWhitespaceText(tail)) {
        return {
          finalContent: cached.prefixKept ? `${cached.prefixKept}\n\n${tail}` : tail,
          startOffset: cached.startOffset,
          suppressedNarration: cached.suppressedNarration,
          workingBeforeFinalAnswer: false,
        };
      }
    }
  }

  const rows = streaming
    ? liveAssistantPresentationRows(content, timeline, "")
    : assistantPresentationRows(content, timeline, "");

  const activeWork = streaming && Boolean(latestActiveAgentStep(timeline));

  let result: ExtractedFinalAnswer;
  if (!rows || rows.length === 0) {
    result = {
      finalContent: activeWork ? "" : content,
      startOffset: 0,
      suppressedNarration: EMPTY_STRINGS as string[],
      workingBeforeFinalAnswer: activeWork || (streaming && !hasNonWhitespaceText(content)),
    };
  } else {
    const textRows = rows.filter(
      (row): row is Extract<(typeof rows)[number], { kind: "text" }> => row.kind === "text",
    );
    const lastRow = rows[rows.length - 1];

    if (textRows.length === 0) {
      result = {
        finalContent: "",
        startOffset: streaming ? content.length : 0,
        suppressedNarration: EMPTY_STRINGS as string[],
        workingBeforeFinalAnswer: streaming,
      };
    } else if (streaming && (activeWork || lastRow?.kind !== "text")) {
      const keptRows: typeof textRows = [];
      const suppressedNarration: string[] = [];
      for (const row of textRows) {
        if (isBriefPreToolFiller(row.content)) {
          suppressedNarration.push(row.content);
        } else {
          keptRows.push(row);
        }
      }
      if (keptRows.length === 0) {
        result = {
          finalContent: "",
          startOffset: content.length,
          suppressedNarration,
          workingBeforeFinalAnswer: true,
        };
      } else {
        const firstKept = trimLeadingWithOffset(keptRows[0]!.content, keptRows[0]!.startOffset);
        const joined =
          keptRows.length === 1
            ? firstKept.trimmed
            : keptRows.map((row) => row.content.trim()).join("\n\n");
        result = {
          finalContent: joined,
          startOffset: firstKept.offset,
          suppressedNarration:
            suppressedNarration.length > 0 ? suppressedNarration : (EMPTY_STRINGS as string[]),
          workingBeforeFinalAnswer: false,
        };
      }
    } else {
      const lastText = textRows[textRows.length - 1]!;
      const keptEarlier: typeof textRows = [];
      const suppressedNarration: string[] = [];
      for (let i = 0; i < textRows.length - 1; i += 1) {
        const row = textRows[i]!;
        if (isBriefPreToolFiller(row.content)) {
          suppressedNarration.push(row.content);
        } else {
          keptEarlier.push(row);
        }
      }
      const trimmedTail = trimLeadingWithOffset(lastText.content, lastText.startOffset);
      const prefixKept =
        keptEarlier.length > 0 ? keptEarlier.map((row) => row.content.trim()).join("\n\n") : "";
      const startOffset =
        keptEarlier.length > 0
          ? trimLeadingWithOffset(keptEarlier[0]!.content, keptEarlier[0]!.startOffset).offset
          : trimmedTail.offset;
      const finalContent = prefixKept
        ? `${prefixKept}\n\n${trimmedTail.trimmed}`
        : trimmedTail.trimmed;
      const normalizedSuppressed =
        suppressedNarration.length > 0 ? suppressedNarration : (EMPTY_STRINGS as string[]);

      result = {
        finalContent,
        startOffset,
        suppressedNarration: normalizedSuppressed,
        workingBeforeFinalAnswer: false,
      };
      if (streaming && !activeWork && lastRow?.kind === "text") {
        streamingExtractCache.set(timeline, {
          activeWork: false,
          hasTailTextRow: true,
          prefixKept,
          startOffset,
          tailStartOffset: trimmedTail.offset,
          suppressedNarration: normalizedSuppressed,
          prefixSnapshot: content.slice(0, trimmedTail.offset),
        });
      }
    }
  }

  if (!streaming) {
    settledExtractCache.set(timeline, { content, result });
  }
  return result;
}
