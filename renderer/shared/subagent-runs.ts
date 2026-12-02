import { sanitizeSubagentSnapshotText } from "./subagent-safe-text.js";
import { boundedUnicodePrefix } from "./unicode-prefix.js";
import { isGenerationThinkingLevel, type GenerationThinkingLevel } from "./generation-thinking.js";
import { hasExactKeys, isRecord, snapshotPlainDataRecord } from "../../main/shared/guards.js";

export const SUBAGENT_RUN_SNAPSHOT_VERSION = 1 as const;
export const MAX_SUBAGENT_RUNS_PER_GENERATION = 8;
export const MAX_SUBAGENT_LABEL_CHARS = 120;
export const MAX_SUBAGENT_TASK_PREVIEW_CHARS = 240;
export const MAX_SUBAGENT_ACTIVITY_CHARS = 160;
export const MAX_SUBAGENT_LATEST_TEXT_CHARS = 2_000;
export const MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS = 12_000;
export const MAX_SUBAGENT_ERROR_CHARS = 240;
export const MAX_SUBAGENT_WARNINGS = 5;
export const MAX_SUBAGENT_WARNING_CHARS = 240;
export const MAX_SUBAGENT_MILESTONES = 12;

export type SubagentSnapshotRole = "scout" | "planner" | "reviewer" | "implementer";

/**
 * Renderer-safe activity facts. These values are deliberately closed and
 * contain no tool names, arguments, results, commands, or filesystem data.
 */
export const SUBAGENT_V1_MILESTONE_KINDS = [
  "reading",
  "listing",
  "matching",
  "searching",
  "inspecting",
  "composing",
] as const;
export type SubagentMilestoneKindV1 = (typeof SUBAGENT_V1_MILESTONE_KINDS)[number];

export const SUBAGENT_WORKFLOW_MILESTONE_KINDS = [
  "workflow_started",
  "stage_completed",
  "lane_blocked",
  "stage_skipped",
  "stage_reused",
] as const;
export type SubagentWorkflowMilestoneKind = (typeof SUBAGENT_WORKFLOW_MILESTONE_KINDS)[number];

export const SUBAGENT_MILESTONE_KINDS = [
  ...SUBAGENT_V1_MILESTONE_KINDS,
  "verifying",
  ...SUBAGENT_WORKFLOW_MILESTONE_KINDS,
] as const;
export type SubagentMilestoneKind = (typeof SUBAGENT_MILESTONE_KINDS)[number];

export const SUBAGENT_WORKFLOW_LANE_STATUSES = [
  "running",
  "completed",
  "blocked",
  "failed",
  "skipped",
] as const;
export type SubagentWorkflowLaneStatus = (typeof SUBAGENT_WORKFLOW_LANE_STATUSES)[number];
const WORKFLOW_LANE_STATUSES = new Set<string>(SUBAGENT_WORKFLOW_LANE_STATUSES);

export const SUBAGENT_WORKFLOW_ISOLATIONS = ["shared", "lane-worktree"] as const;
export type SubagentWorkflowIsolation = (typeof SUBAGENT_WORKFLOW_ISOLATIONS)[number];
const WORKFLOW_ISOLATIONS = new Set<string>(SUBAGENT_WORKFLOW_ISOLATIONS);

export const MAX_SUBAGENT_WORKFLOW_LANES = 8;
export const MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE = 8;
export const MAX_SUBAGENT_WORKFLOW_ID_CHARS = 64;
export const MAX_SUBAGENT_WORKFLOW_LABEL_CHARS = 120;
export const MAX_SUBAGENT_WORKFLOW_SKIP_REASON_CHARS = 240;

/** Closed renderer-safe declarative workflow/lane stage metadata (Slice D1); stripped on V1 rollback. */
export interface SubagentWorkflowMetaV1 {
  workflowId: string;
  workflowLabel?: string;
  laneId: string;
  laneLabel?: string;
  laneIndex: number;
  stageKey: string;
  stageIndex: number;
  stageCount: number;
  laneStatus: SubagentWorkflowLaneStatus;
  blockedByStageKey?: string;
  skipReason?: string;
  isolation?: SubagentWorkflowIsolation;
}

export function isSubagentWorkflowLaneStatus(value: unknown): value is SubagentWorkflowLaneStatus {
  return typeof value === "string" && WORKFLOW_LANE_STATUSES.has(value);
}

export function isSubagentWorkflowIsolation(value: unknown): value is SubagentWorkflowIsolation {
  return typeof value === "string" && WORKFLOW_ISOLATIONS.has(value);
}

export function isSubagentWorkflowMilestoneKind(
  value: unknown,
): value is SubagentWorkflowMilestoneKind {
  return (
    value === "workflow_started" ||
    value === "stage_completed" ||
    value === "lane_blocked" ||
    value === "stage_skipped" ||
    value === "stage_reused"
  );
}

/** Closed renderer-safe acceptance outcome for V2 runs (Track B, Slice B2). */
export const SUBAGENT_ACCEPTANCE_STATUSES = [
  "pending",
  "pending_review",
  "accepted",
  "rejected",
] as const;
export type SubagentAcceptanceStatus = (typeof SUBAGENT_ACCEPTANCE_STATUSES)[number];
const ACCEPTANCE_STATUSES = new Set<string>(SUBAGENT_ACCEPTANCE_STATUSES);

export function isSubagentAcceptanceStatus(value: unknown): value is SubagentAcceptanceStatus {
  return typeof value === "string" && ACCEPTANCE_STATUSES.has(value);
}

/**
 * Monotonic lifecycle fence for acceptance status on V2 snapshots:
 * `undefined -> pending | pending_review | accepted | rejected`,
 * `pending -> pending | pending_review | accepted | rejected`,
 * `pending_review -> pending_review | accepted | rejected`,
 * terminal acceptance (`accepted` | `rejected`) is immutable.
 */
export function subagentAcceptanceStatusProgresses(
  current: SubagentAcceptanceStatus | undefined,
  next: SubagentAcceptanceStatus | undefined,
): boolean {
  if (current === undefined) return true;
  if (next === undefined) return false;
  if (current === next) return true;
  if (current === "pending") {
    return next === "pending_review" || next === "accepted" || next === "rejected";
  }
  if (current === "pending_review") {
    return next === "accepted" || next === "rejected";
  }
  return false;
}

export const SUBAGENT_WATCHDOG_STATUSES = [
  "passed",
  "concern",
  "blocked",
  "unavailable",
] as const;
export type SubagentWatchdogStatus = (typeof SUBAGENT_WATCHDOG_STATUSES)[number];
const WATCHDOG_STATUSES = new Set<string>(SUBAGENT_WATCHDOG_STATUSES);

export function isSubagentWatchdogStatus(value: unknown): value is SubagentWatchdogStatus {
  return typeof value === "string" && WATCHDOG_STATUSES.has(value);
}

/**
 * Watchdog status may appear during mid-run or boundary review and transition
 * between verdicts as the run progresses (e.g., `"concern"` -> `"passed"` after
 * fixing, or `"passed"` -> `"blocked"` / `"unavailable"` on later edits), but
 * once recorded it may never disappear.
 */
export function subagentWatchdogStatusProgresses(
  current: SubagentWatchdogStatus | undefined,
  next: SubagentWatchdogStatus | undefined,
): boolean {
  if (current === undefined) return true;
  return next !== undefined;
}

export const SUBAGENT_PROJECTION_NOTICE_KINDS = [
  "task_truncated",
  "report_truncated",
  "display_filtered",
] as const;
export type SubagentProjectionNoticeKind = (typeof SUBAGENT_PROJECTION_NOTICE_KINDS)[number];

/**
 * Projection facts describe immutable task handling plus terminal report
 * handling. Task provenance cannot change after launch; report/display facts
 * may only be added when a run becomes terminal, and no fact may disappear.
 */
export function subagentProjectionNoticesAreMonotonic(
  current: readonly SubagentProjectionNoticeKind[] | undefined,
  next: readonly SubagentProjectionNoticeKind[] | undefined,
  allowTerminalAdditions: boolean,
): boolean {
  const currentSet = new Set(current);
  const nextSet = new Set(next);
  if (currentSet.has("task_truncated") !== nextSet.has("task_truncated")) return false;
  if ([...currentSet].some((notice) => !nextSet.has(notice))) return false;
  return allowTerminalAdditions || [...nextSet].every((notice) => currentSet.has(notice));
}

/** How a child's model was chosen: inherited, requested by the agent, configured, or a locked role. */
export const SUBAGENT_MODEL_SELECTION_SOURCES = [
  "inherited",
  "requested",
  "configured",
  "role_locked",
] as const;
export type SubagentModelSelectionSource = (typeof SUBAGENT_MODEL_SELECTION_SOURCES)[number];
const MODEL_SELECTION_SOURCES = new Set<string>(SUBAGENT_MODEL_SELECTION_SOURCES);

export type SubagentRunState =
  | "queued"
  | "starting"
  | "running"
  | "completed"
  | "failed"
  | "timed_out"
  | "interrupted";

export const SUBAGENT_ACTIVE_STATES: ReadonlySet<SubagentRunState> = new Set([
  "queued",
  "starting",
  "running",
]);
export const SUBAGENT_TERMINAL_STATES: ReadonlySet<SubagentRunState> = new Set([
  "completed",
  "failed",
  "timed_out",
  "interrupted",
]);

/**
 * The complete renderer-safe record for one child run. This is deliberately a
 * projection, not a serialized Pi session or AgentEvent.
 */
export interface SubagentRunSnapshotV1 {
  version: typeof SUBAGENT_RUN_SNAPSHOT_VERSION;
  runId: string;
  groupId: string;
  generationId: string;
  childId: string;
  chatId: string;
  workspaceId: string;
  revision: number;
  role: SubagentSnapshotRole;
  label: string;
  taskPreview: string;
  state: SubagentRunState;
  activity?: string;
  startedAt: number;
  updatedAt: number;
  finishedAt?: number;
  modelId: string;
  /** Present for runs recorded with per-child model selection; older runs omit it. */
  providerId?: string;
  /** The reasoning effort this child actually ran with, when recorded. */
  thinkingLevel?: GenerationThinkingLevel;
  modelSelection?: SubagentModelSelectionSource;
  turns: number;
  tools: number;
  tokens: number;
  /** Bounded, ordered, renderer-safe activity kinds. */
  milestones?: SubagentMilestoneKind[];
  /** Closed producer facts about transformations applied to this saved view. */
  projectionNotices?: SubagentProjectionNoticeKind[];
  latestText?: string;
  terminalMarkdown?: string;
  error?: string;
  warnings: string[];
}

/** Bounded reference copied onto a terminal assistant message. */
export interface SubagentMessageReferenceV1 {
  version: typeof SUBAGENT_RUN_SNAPSHOT_VERSION;
  generationId: string;
  runIds: string[];
  /**
   * New V1 writers include renderer-ready terminal metadata. This remains
   * optional so persisted references written before the metadata was added can
   * still be replayed without a migration.
   */
  items?: SubagentMessageReferenceItemV1[];
  total: number;
  completed: number;
  failed: number;
  timedOut: number;
  interrupted: number;
}

export interface SubagentMessageReferenceItemV1 {
  runId: string;
  label: string;
  role: SubagentSnapshotRole;
  state: Exclude<SubagentRunState, "queued" | "starting" | "running">;
}

const RUN_STATES = new Set<SubagentRunState>([
  ...SUBAGENT_ACTIVE_STATES,
  ...SUBAGENT_TERMINAL_STATES,
]);
const ROLES = new Set<SubagentSnapshotRole>(["scout", "planner", "reviewer", "implementer"]);
const V1_MILESTONE_KINDS = new Set<SubagentMilestoneKindV1>(SUBAGENT_V1_MILESTONE_KINDS);
const MILESTONE_KINDS = new Set<SubagentMilestoneKind>(SUBAGENT_MILESTONE_KINDS);
const PROJECTION_NOTICE_KINDS = new Set<SubagentProjectionNoticeKind>(
  SUBAGENT_PROJECTION_NOTICE_KINDS,
);
const SAFE_ID = /^[A-Za-z0-9._:-]+$/u;
const IDENTIFIER_ENCODING_SEPARATOR = /[._:-]/u;
const IDENTIFIER_ENCODING_SEPARATORS = /[._:-]/gu;
const MAX_IDENTIFIER_ENCODING_SLICES = 512;
const REQUIRED_SNAPSHOT_KEYS = new Set([
  "version",
  "runId",
  "groupId",
  "generationId",
  "childId",
  "chatId",
  "workspaceId",
  "revision",
  "role",
  "label",
  "taskPreview",
  "state",
  "startedAt",
  "updatedAt",
  "modelId",
  "turns",
  "tools",
  "tokens",
  "warnings",
]);
const OPTIONAL_SNAPSHOT_KEYS = new Set([
  "activity",
  "finishedAt",
  "milestones",
  "projectionNotices",
  "latestText",
  "terminalMarkdown",
  "error",
  "providerId",
  "thinkingLevel",
  "modelSelection",
]);

function finiteTimestamp(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

function nonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function identifierEncodingSlicesAreSafe(value: string): boolean {
  const starts = [0];
  const ends = [value.length];
  for (let index = 0; index < value.length; index += 1) {
    if (!IDENTIFIER_ENCODING_SEPARATOR.test(value[index]!)) continue;
    if (index > 0) ends.push(index);
    if (index + 1 < value.length) starts.push(index + 1);
  }

  const seen = new Set<string>([value]);
  let checked = 0;
  for (const start of starts) {
    for (const end of ends) {
      if (end <= start || (start === 0 && end === value.length) || end - start < 8) continue;
      checked += 1;
      if (checked > MAX_IDENTIFIER_ENCODING_SLICES) return false;
      const slice = value.slice(start, end);
      if (!seen.has(slice)) {
        if (sanitizeSubagentSnapshotText(slice) !== slice) return false;
        seen.add(slice);
      }
      const compact = slice.replace(IDENTIFIER_ENCODING_SEPARATORS, "");
      if (compact.length >= 8 && !seen.has(compact)) {
        if (sanitizeSubagentSnapshotText(compact) !== compact) return false;
        seen.add(compact);
      }
    }
  }
  const compact = value.replace(IDENTIFIER_ENCODING_SEPARATORS, "");
  if (compact.length >= 8 && !seen.has(compact)) {
    if (sanitizeSubagentSnapshotText(compact) !== compact) return false;
  }
  return true;
}

/**
 * Shared privacy and syntax boundary for every identifier that can be
 * persisted in child history or reflected to a renderer.
 */
export function isSafeSubagentIdentifier(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= 160 &&
    value.normalize("NFKC") === value &&
    SAFE_ID.test(value) &&
    sanitizeSubagentSnapshotText(value) === value &&
    identifierEncodingSlicesAreSafe(value)
  );
}

function hasControl(value: string, allowNewlines: boolean): boolean {
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (allowNewlines && (code === 10 || code === 13)) continue;
    if (code <= 31 || (code >= 127 && code <= 159) || code === 0x2028 || code === 0x2029) {
      return true;
    }
  }
  return false;
}

function safeText(
  value: unknown,
  maximum: number,
  options: { allowEmpty?: boolean; allowNewlines?: boolean } = {},
): value is string {
  return (
    typeof value === "string" &&
    (options.allowEmpty === true || value.trim().length > 0) &&
    value.length <= maximum &&
    !hasControl(value, options.allowNewlines === true) &&
    sanitizeSubagentSnapshotText(value) === value
  );
}

/** Reject malformed or non-redacted values before they cross IPC or replay from disk. */
export function parseSubagentRunSnapshotV1(value: unknown): SubagentRunSnapshotV1 | undefined {
  if (!isRecord(value) || !hasExactKeys(value, REQUIRED_SNAPSHOT_KEYS, OPTIONAL_SNAPSHOT_KEYS)) {
    return undefined;
  }
  if (
    value.version !== SUBAGENT_RUN_SNAPSHOT_VERSION ||
    !isSafeSubagentIdentifier(value.runId) ||
    !isSafeSubagentIdentifier(value.groupId) ||
    !isSafeSubagentIdentifier(value.generationId) ||
    !isSafeSubagentIdentifier(value.childId) ||
    !isSafeSubagentIdentifier(value.chatId) ||
    !isSafeSubagentIdentifier(value.workspaceId) ||
    !nonNegativeInteger(value.revision) ||
    value.revision < 1 ||
    typeof value.role !== "string" ||
    !ROLES.has(value.role as SubagentSnapshotRole) ||
    !safeText(value.label, MAX_SUBAGENT_LABEL_CHARS) ||
    !safeText(value.taskPreview, MAX_SUBAGENT_TASK_PREVIEW_CHARS) ||
    typeof value.state !== "string" ||
    !RUN_STATES.has(value.state as SubagentRunState) ||
    !finiteTimestamp(value.startedAt) ||
    !finiteTimestamp(value.updatedAt) ||
    value.updatedAt < value.startedAt ||
    !safeText(value.modelId, 160) ||
    (value.providerId !== undefined && !safeText(value.providerId, 160)) ||
    (value.thinkingLevel !== undefined && !isGenerationThinkingLevel(value.thinkingLevel)) ||
    (value.modelSelection !== undefined &&
      (typeof value.modelSelection !== "string" || !MODEL_SELECTION_SOURCES.has(value.modelSelection))) ||
    !nonNegativeInteger(value.turns) ||
    !nonNegativeInteger(value.tools) ||
    !nonNegativeInteger(value.tokens) ||
    (value.milestones !== undefined &&
      (!Array.isArray(value.milestones) ||
        value.milestones.length > MAX_SUBAGENT_MILESTONES ||
        value.milestones.some(
          (milestone) =>
            typeof milestone !== "string" ||
            !V1_MILESTONE_KINDS.has(milestone as SubagentMilestoneKindV1),
        ))) ||
    (value.projectionNotices !== undefined &&
      (!Array.isArray(value.projectionNotices) ||
        value.projectionNotices.length > SUBAGENT_PROJECTION_NOTICE_KINDS.length ||
        new Set(value.projectionNotices).size !== value.projectionNotices.length ||
        value.projectionNotices.some(
          (notice) =>
            typeof notice !== "string" ||
            !PROJECTION_NOTICE_KINDS.has(notice as SubagentProjectionNoticeKind),
        ))) ||
    !Array.isArray(value.warnings) ||
    value.warnings.length > MAX_SUBAGENT_WARNINGS ||
    value.warnings.some((warning) => !safeText(warning, MAX_SUBAGENT_WARNING_CHARS))
  ) {
    return undefined;
  }

  const state = value.state as SubagentRunState;
  const activeHasTerminalFields =
    SUBAGENT_ACTIVE_STATES.has(state) &&
    (value.latestText !== undefined ||
      value.terminalMarkdown !== undefined ||
      value.error !== undefined ||
      value.warnings.length > 0);
  if (
    (value.activity !== undefined && !safeText(value.activity, MAX_SUBAGENT_ACTIVITY_CHARS)) ||
    (value.latestText !== undefined &&
      !safeText(value.latestText, MAX_SUBAGENT_LATEST_TEXT_CHARS, {
        allowNewlines: true,
      })) ||
    (value.terminalMarkdown !== undefined &&
      !safeText(value.terminalMarkdown, MAX_SUBAGENT_TERMINAL_MARKDOWN_CHARS, {
        allowNewlines: true,
      })) ||
    (value.error !== undefined && !safeText(value.error, MAX_SUBAGENT_ERROR_CHARS)) ||
    (value.finishedAt !== undefined &&
      (!finiteTimestamp(value.finishedAt) || value.finishedAt < value.updatedAt)) ||
    activeHasTerminalFields ||
    (SUBAGENT_ACTIVE_STATES.has(state) &&
      (value.projectionNotices as unknown[] | undefined)?.includes("report_truncated")) ||
    ((value.projectionNotices as unknown[] | undefined)?.includes("report_truncated") &&
      value.terminalMarkdown === undefined) ||
    (SUBAGENT_ACTIVE_STATES.has(state) && value.finishedAt !== undefined) ||
    (SUBAGENT_TERMINAL_STATES.has(state) && value.finishedAt === undefined)
  ) {
    return undefined;
  }

  return {
    version: SUBAGENT_RUN_SNAPSHOT_VERSION,
    runId: value.runId,
    groupId: value.groupId,
    generationId: value.generationId,
    childId: value.childId,
    chatId: value.chatId,
    workspaceId: value.workspaceId,
    revision: value.revision,
    role: value.role as SubagentSnapshotRole,
    label: value.label,
    taskPreview: value.taskPreview,
    state,
    ...(value.activity === undefined ? {} : { activity: value.activity as string }),
    startedAt: value.startedAt,
    updatedAt: value.updatedAt,
    ...(value.finishedAt === undefined ? {} : { finishedAt: value.finishedAt as number }),
    modelId: value.modelId,
    ...(value.providerId === undefined ? {} : { providerId: value.providerId as string }),
    ...(value.thinkingLevel === undefined
      ? {}
      : { thinkingLevel: value.thinkingLevel as GenerationThinkingLevel }),
    ...(value.modelSelection === undefined
      ? {}
      : { modelSelection: value.modelSelection as SubagentModelSelectionSource }),
    turns: value.turns,
    tools: value.tools,
    tokens: value.tokens,
    ...(value.milestones === undefined
      ? {}
      : { milestones: [...(value.milestones as SubagentMilestoneKind[])] }),
    ...(value.projectionNotices === undefined
      ? {}
      : {
          projectionNotices: [...(value.projectionNotices as SubagentProjectionNoticeKind[])],
        }),
    ...(value.latestText === undefined ? {} : { latestText: value.latestText as string }),
    ...(value.terminalMarkdown === undefined
      ? {}
      : { terminalMarkdown: value.terminalMarkdown as string }),
    ...(value.error === undefined ? {} : { error: value.error as string }),
    warnings: [...(value.warnings as string[])],
  };
}

export function subagentMessageReference(
  generationId: string,
  snapshots: readonly SubagentRunSnapshotV1[],
): SubagentMessageReferenceV1 | undefined {
  if (!isSafeSubagentIdentifier(generationId) || snapshots.length === 0) return undefined;
  const runs: SubagentRunSnapshotV1[] = [];
  const seen = new Set<string>();
  for (const snapshot of snapshots) {
    const parsed = parseSubagentRunSnapshotV1(snapshot);
    if (
      !parsed ||
      parsed.generationId !== generationId ||
      !SUBAGENT_TERMINAL_STATES.has(parsed.state) ||
      seen.has(parsed.runId)
    ) {
      continue;
    }
    seen.add(parsed.runId);
    runs.push(parsed);
    if (runs.length === MAX_SUBAGENT_RUNS_PER_GENERATION) break;
  }
  if (!runs.length) return undefined;
  return {
    version: SUBAGENT_RUN_SNAPSHOT_VERSION,
    generationId,
    runIds: runs.map(({ runId }) => runId),
    items: runs.map(({ runId, label, role, state }) => ({
      runId,
      label,
      role,
      state: state as SubagentMessageReferenceItemV1["state"],
    })),
    total: runs.length,
    completed: runs.filter(({ state }) => state === "completed").length,
    failed: runs.filter(({ state }) => state === "failed").length,
    timedOut: runs.filter(({ state }) => state === "timed_out").length,
    interrupted: runs.filter(({ state }) => state === "interrupted").length,
  };
}

export function parseSubagentMessageReferenceV1(
  value: unknown,
): SubagentMessageReferenceV1 | undefined {
  if (!isRecord(value)) return undefined;
  const keys = Object.keys(value);
  const legacyKeys = [
    "version",
    "generationId",
    "runIds",
    "total",
    "completed",
    "failed",
    "timedOut",
    "interrupted",
  ];
  const enriched = keys.length === legacyKeys.length + 1 && "items" in value;
  if (
    (keys.length !== legacyKeys.length && !enriched) ||
    !legacyKeys.every((key) => key in value) ||
    keys.some((key) => !legacyKeys.includes(key) && key !== "items") ||
    value.version !== SUBAGENT_RUN_SNAPSHOT_VERSION ||
    !isSafeSubagentIdentifier(value.generationId) ||
    !Array.isArray(value.runIds) ||
    value.runIds.length < 1 ||
    value.runIds.length > MAX_SUBAGENT_RUNS_PER_GENERATION ||
    value.runIds.some((runId) => !isSafeSubagentIdentifier(runId)) ||
    new Set(value.runIds).size !== value.runIds.length ||
    !nonNegativeInteger(value.total) ||
    !nonNegativeInteger(value.completed) ||
    !nonNegativeInteger(value.failed) ||
    !nonNegativeInteger(value.timedOut) ||
    !nonNegativeInteger(value.interrupted)
  ) {
    return undefined;
  }
  const total =
    (value.completed as number) +
    (value.failed as number) +
    (value.timedOut as number) +
    (value.interrupted as number);
  if (value.total !== value.runIds.length || total !== value.total) return undefined;

  let items: SubagentMessageReferenceItemV1[] | undefined;
  if (enriched) {
    if (!Array.isArray(value.items) || value.items.length !== value.runIds.length) return undefined;
    const parsedItems: SubagentMessageReferenceItemV1[] = [];
    for (let index = 0; index < value.items.length; index += 1) {
      const item = value.items[index];
      if (
        !isRecord(item) ||
        Object.keys(item).length !== 4 ||
        !["runId", "label", "role", "state"].every((key) => key in item) ||
        !isSafeSubagentIdentifier(item.runId) ||
        item.runId !== value.runIds[index] ||
        !safeText(item.label, MAX_SUBAGENT_LABEL_CHARS) ||
        typeof item.role !== "string" ||
        !ROLES.has(item.role as SubagentSnapshotRole) ||
        typeof item.state !== "string" ||
        !SUBAGENT_TERMINAL_STATES.has(item.state as SubagentRunState)
      ) {
        return undefined;
      }
      parsedItems.push({
        runId: item.runId,
        label: item.label,
        role: item.role as SubagentSnapshotRole,
        state: item.state as SubagentMessageReferenceItemV1["state"],
      });
    }
    const itemCounts = {
      completed: parsedItems.filter(({ state }) => state === "completed").length,
      failed: parsedItems.filter(({ state }) => state === "failed").length,
      timedOut: parsedItems.filter(({ state }) => state === "timed_out").length,
      interrupted: parsedItems.filter(({ state }) => state === "interrupted").length,
    };
    if (
      itemCounts.completed !== value.completed ||
      itemCounts.failed !== value.failed ||
      itemCounts.timedOut !== value.timedOut ||
      itemCounts.interrupted !== value.interrupted
    ) {
      return undefined;
    }
    items = parsedItems;
  }

  return {
    version: SUBAGENT_RUN_SNAPSHOT_VERSION,
    generationId: value.generationId,
    runIds: [...(value.runIds as string[])],
    ...(items ? { items } : {}),
    total: value.total,
    completed: value.completed,
    failed: value.failed,
    timedOut: value.timedOut,
    interrupted: value.interrupted,
  };
}

/**
 * Activity recorded for a `needs_attention` child when it produced no usable
 * pending question or approval text.
 */
export const SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY = "Needs attention.";

/**
 * Normalize a child's pending question or approval prompt into the single-line,
 * redacted, bounded activity string a `needs_attention` snapshot carries.
 * Whitespace and control characters collapse to single spaces, secrets are
 * redacted, and long text is cut at a word boundary with an ellipsis. Text that
 * cannot be represented safely falls back to
 * {@link SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY}.
 */
export function subagentPendingQuestionActivity(question: unknown): string {
  if (typeof question !== "string") return SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY;
  const singleLine = (value: string) =>
    Array.from(value)
      .map((character) => (hasControl(character, false) ? " " : character))
      .join("")
      .replace(/\s+/gu, " ")
      .trim();
  const sanitized = singleLine(sanitizeSubagentSnapshotText(question));
  if (!sanitized) return SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY;
  let bounded = sanitized;
  if (bounded.length > MAX_SUBAGENT_ACTIVITY_CHARS) {
    // Snapshot text is NFKC-stable, so the ellipsis is ASCII "...". Leave room
    // for it plus a surrogate pair the prefix may keep whole.
    const prefix = boundedUnicodePrefix(bounded, MAX_SUBAGENT_ACTIVITY_CHARS - 4);
    const wordBreak = prefix.lastIndexOf(" ");
    const cut =
      wordBreak >= Math.floor(MAX_SUBAGENT_ACTIVITY_CHARS / 2)
        ? prefix.slice(0, wordBreak)
        : prefix;
    bounded = `${cut.replace(/[\s.,;:!?-]+$/u, "")}...`;
  }
  return safeText(bounded, MAX_SUBAGENT_ACTIVITY_CHARS)
    ? bounded
    : SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY;
}

/**
 * The child's real pending question for a `needs_attention` run, or
 * `undefined` when the run is not waiting or only carries the generic fallback.
 */
export function subagentPendingQuestion(
  run: { state: string; activity?: string } | undefined,
): string | undefined {
  if (!run || run.state !== "needs_attention") return undefined;
  const activity = run.activity?.trim();
  return activity && activity !== SUBAGENT_NEEDS_ATTENTION_FALLBACK_ACTIVITY ? activity : undefined;
}

export const SUBAGENT_RUN_SNAPSHOT_VERSION_V2 = 2 as const;
export const MAX_SUBAGENT_WORKTREE_SUMMARY_FILES = 50;
export const MAX_SUBAGENT_WORKTREE_BRANCH_CHARS = 120;
export const MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS = 160;
export const MAX_SUBAGENT_WORKTREE_PATH_CHARS = 240;

export const SUBAGENT_WORKTREE_DISPOSITIONS = [
  "active",
  "cleaned",
  "retained_dirty",
  "retained_commits",
  "discarded",
] as const;
export type SubagentWorktreeDisposition = (typeof SUBAGENT_WORKTREE_DISPOSITIONS)[number];
const WORKTREE_DISPOSITIONS = new Set<string>(SUBAGENT_WORKTREE_DISPOSITIONS);

/**
 * Renderer- and Remote-safe summary of a subagent's managed Git worktree.
 * Never carries host filesystem paths (`worktreePath`, `worktreeGitDir`,
 * `repositoryPath`, `folderPath`), ownership tokens, or device/inode numbers.
 */
export interface SubagentWorktreeSummary {
  branch: string;
  disposition: SubagentWorktreeDisposition;
  changedFileCount: number;
  aheadCommitCount: number;
  changedFiles: string[];
  truncated?: true;
  statLine?: string;
}

const WORKTREE_SUMMARY_REQUIRED_KEYS = new Set([
  "branch",
  "disposition",
  "changedFileCount",
  "aheadCommitCount",
  "changedFiles",
]);
const WORKTREE_SUMMARY_OPTIONAL_KEYS = new Set(["truncated", "statLine"]);

function isSafeRelativeWorktreePath(value: unknown): value is string {
  if (!safeText(value, MAX_SUBAGENT_WORKTREE_PATH_CHARS)) return false;
  if (
    value.startsWith("/") ||
    value.startsWith("~") ||
    value.startsWith("\\") ||
    /^[A-Za-z]:/u.test(value) ||
    value.includes("\\")
  ) {
    return false;
  }
  const segments = value.split("/");
  return segments.every((segment) => segment.length > 0 && segment !== "." && segment !== "..");
}

export function parseSubagentWorktreeSummary(
  value: unknown,
): SubagentWorktreeSummary | undefined {
  const record = snapshotPlainDataRecord(value);
  if (
    !record ||
    !hasExactKeys(record, WORKTREE_SUMMARY_REQUIRED_KEYS, WORKTREE_SUMMARY_OPTIONAL_KEYS)
  ) {
    return undefined;
  }
  const {
    branch,
    disposition,
    changedFileCount,
    aheadCommitCount,
    changedFiles,
    truncated,
    statLine,
  } = record;
  if (
    !safeText(branch, MAX_SUBAGENT_WORKTREE_BRANCH_CHARS) ||
    branch.startsWith("-") ||
    branch.includes("..") ||
    branch.includes("@{") ||
    /\s/u.test(branch) ||
    typeof disposition !== "string" ||
    !WORKTREE_DISPOSITIONS.has(disposition) ||
    !nonNegativeInteger(changedFileCount) ||
    !nonNegativeInteger(aheadCommitCount) ||
    !Array.isArray(changedFiles) ||
    changedFiles.length > MAX_SUBAGENT_WORKTREE_SUMMARY_FILES ||
    changedFiles.length > changedFileCount ||
    changedFiles.some((entry) => !isSafeRelativeWorktreePath(entry)) ||
    new Set(changedFiles).size !== changedFiles.length ||
    (truncated !== undefined && truncated !== true) ||
    (changedFileCount > changedFiles.length && truncated !== true) ||
    (statLine !== undefined && !safeText(statLine, MAX_SUBAGENT_WORKTREE_STAT_LINE_CHARS))
  ) {
    return undefined;
  }
  return {
    branch,
    disposition: disposition as SubagentWorktreeDisposition,
    changedFileCount,
    aheadCommitCount,
    changedFiles: [...(changedFiles as string[])],
    ...(truncated === true ? { truncated: true as const } : {}),
    ...(statLine !== undefined ? { statLine } : {}),
  };
}

export type SubagentRunStateV2 = SubagentRunState | "needs_attention" | "stopped" | "unknown";
export type SubagentExecutionModeV2 = "foreground" | "background";
export type SubagentContextModeV2 = "fresh" | "fork";

export const MAX_CUSTOM_SUBAGENT_NAME_CHARS = 64;
const SAFE_CUSTOM_SUBAGENT_NAME = /^[a-z0-9][a-z0-9_-]{0,63}$/u;

export function isSafeCustomSubagentName(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= 1 &&
    value.length <= MAX_CUSTOM_SUBAGENT_NAME_CHARS &&
    SAFE_CUSTOM_SUBAGENT_NAME.test(value)
  );
}

export const MAX_SUBAGENT_USAGE_TOKEN_COUNT = 1_000_000_000_000;
export const MAX_SUBAGENT_USAGE_TURNS = 10_000;
export const MAX_SUBAGENT_USAGE_COST_USD = 100_000;

/** Bounded numeric-only per-run token, cache, turn, and cost breakdown (Slice C3). */
export interface SubagentRunUsageSummaryV2 {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  turns: number;
  estimatedCostUsd?: number;
}

const USAGE_REQUIRED_KEYS = [
  "inputTokens",
  "outputTokens",
  "cacheReadTokens",
  "cacheWriteTokens",
  "turns",
] as const;
const USAGE_OPTIONAL_KEYS = ["estimatedCostUsd"] as const;

export function parseSubagentRunUsageSummaryV2(
  value: unknown,
): SubagentRunUsageSummaryV2 | undefined {
  const record = snapshotPlainDataRecord(value);
  if (!record || !hasExactKeys(record, USAGE_REQUIRED_KEYS, USAGE_OPTIONAL_KEYS)) {
    return undefined;
  }
  const {
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
    turns,
    estimatedCostUsd,
  } = record;
  if (
    !nonNegativeInteger(inputTokens) ||
    inputTokens > MAX_SUBAGENT_USAGE_TOKEN_COUNT ||
    !nonNegativeInteger(outputTokens) ||
    outputTokens > MAX_SUBAGENT_USAGE_TOKEN_COUNT ||
    !nonNegativeInteger(cacheReadTokens) ||
    cacheReadTokens > MAX_SUBAGENT_USAGE_TOKEN_COUNT ||
    !nonNegativeInteger(cacheWriteTokens) ||
    cacheWriteTokens > MAX_SUBAGENT_USAGE_TOKEN_COUNT ||
    !nonNegativeInteger(turns) ||
    turns > MAX_SUBAGENT_USAGE_TURNS
  ) {
    return undefined;
  }
  let normalizedCost: number | undefined;
  if (estimatedCostUsd !== undefined) {
    if (
      typeof estimatedCostUsd !== "number" ||
      !Number.isFinite(estimatedCostUsd) ||
      estimatedCostUsd < 0 ||
      Object.is(estimatedCostUsd, -0) ||
      estimatedCostUsd > MAX_SUBAGENT_USAGE_COST_USD
    ) {
      return undefined;
    }
    normalizedCost = Math.round(estimatedCostUsd * 1_000_000) / 1_000_000;
  }
  return {
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
    turns,
    ...(normalizedCost !== undefined ? { estimatedCostUsd: normalizedCost } : {}),
  };
}

export function subagentRunUsageTotalTokens(usage: SubagentRunUsageSummaryV2): number {
  return (
    usage.inputTokens +
    usage.outputTokens +
    usage.cacheReadTokens +
    usage.cacheWriteTokens
  );
}

/**
 * Monotonically merge a newer usage reading over any prior persisted usage so
 * terminal snapshots never regress counters or drop an earlier cost estimate.
 */
export function mergeMonotonicSubagentRunUsage(
  current: SubagentRunUsageSummaryV2 | undefined,
  next: SubagentRunUsageSummaryV2,
): SubagentRunUsageSummaryV2 {
  if (!current) return { ...next };
  const mergedCost =
    current.estimatedCostUsd !== undefined || next.estimatedCostUsd !== undefined
      ? Math.max(current.estimatedCostUsd ?? 0, next.estimatedCostUsd ?? 0)
      : undefined;
  return {
    inputTokens: Math.max(current.inputTokens, next.inputTokens),
    outputTokens: Math.max(current.outputTokens, next.outputTokens),
    cacheReadTokens: Math.max(current.cacheReadTokens, next.cacheReadTokens),
    cacheWriteTokens: Math.max(current.cacheWriteTokens, next.cacheWriteTokens),
    turns: Math.max(current.turns, next.turns),
    ...(mergedCost !== undefined ? { estimatedCostUsd: mergedCost } : {}),
  };
}

/** Extract a numeric usage delta from a Pi `AssistantMessage`-shaped object. */
export function subagentRunUsageDeltaFromAssistantMessage(
  message: unknown,
): {
  readonly inputTokens?: number;
  readonly outputTokens?: number;
  readonly cacheReadTokens?: number;
  readonly cacheWriteTokens?: number;
  readonly turns?: number;
  readonly estimatedCostUsd?: number;
} | undefined {
  if (!message || typeof message !== "object") return undefined;
  const usage = (message as { usage?: unknown }).usage;
  if (!usage || typeof usage !== "object") return undefined;
  const u = usage as {
    input?: unknown;
    output?: unknown;
    cacheRead?: unknown;
    cacheWrite?: unknown;
    cost?: { total?: unknown } | unknown;
  };
  const costTotal =
    u.cost && typeof u.cost === "object"
      ? (u.cost as { total?: unknown }).total
      : undefined;
  return {
    inputTokens: typeof u.input === "number" ? u.input : undefined,
    outputTokens: typeof u.output === "number" ? u.output : undefined,
    cacheReadTokens: typeof u.cacheRead === "number" ? u.cacheRead : undefined,
    cacheWriteTokens: typeof u.cacheWrite === "number" ? u.cacheWrite : undefined,
    turns: 1,
    estimatedCostUsd: typeof costTotal === "number" ? costTotal : undefined,
  };
}

/**
 * Pure monotonic accumulator for per-run numeric usage from local Pi
 * `AssistantMessage.usage` blocks. Never contacts `models.dev`; strips
 * non-finite, negative, or out-of-bounds values cleanly.
 */
export function accumulateSubagentRunUsage(
  current: SubagentRunUsageSummaryV2 | undefined,
  delta: {
    readonly inputTokens?: number;
    readonly outputTokens?: number;
    readonly cacheReadTokens?: number;
    readonly cacheWriteTokens?: number;
    readonly turns?: number;
    readonly estimatedCostUsd?: number;
  },
): SubagentRunUsageSummaryV2 {
  const clampInt = (prev: number, add: number | undefined, max: number): number => {
    const inc =
      typeof add === "number" && Number.isFinite(add) && add > 0 ? Math.floor(add) : 0;
    return Math.min(max, prev + inc);
  };
  const inputTokens = clampInt(current?.inputTokens ?? 0, delta.inputTokens, MAX_SUBAGENT_USAGE_TOKEN_COUNT);
  const outputTokens = clampInt(current?.outputTokens ?? 0, delta.outputTokens, MAX_SUBAGENT_USAGE_TOKEN_COUNT);
  const cacheReadTokens = clampInt(current?.cacheReadTokens ?? 0, delta.cacheReadTokens, MAX_SUBAGENT_USAGE_TOKEN_COUNT);
  const cacheWriteTokens = clampInt(current?.cacheWriteTokens ?? 0, delta.cacheWriteTokens, MAX_SUBAGENT_USAGE_TOKEN_COUNT);
  const turns = clampInt(current?.turns ?? 0, delta.turns, MAX_SUBAGENT_USAGE_TURNS);
  const costAdd =
    typeof delta.estimatedCostUsd === "number" &&
    Number.isFinite(delta.estimatedCostUsd) &&
    delta.estimatedCostUsd > 0
      ? delta.estimatedCostUsd
      : undefined;
  const rawCost =
    current?.estimatedCostUsd !== undefined || costAdd !== undefined
      ? Math.min(MAX_SUBAGENT_USAGE_COST_USD, (current?.estimatedCostUsd ?? 0) + (costAdd ?? 0))
      : undefined;
  const estimatedCostUsd =
    rawCost !== undefined ? Math.round(rawCost * 1_000_000) / 1_000_000 : undefined;
  return {
    inputTokens,
    outputTokens,
    cacheReadTokens,
    cacheWriteTokens,
    turns,
    ...(estimatedCostUsd !== undefined ? { estimatedCostUsd } : {}),
  };
}

export function subagentRunUsageProgresses(
  current: SubagentRunUsageSummaryV2 | undefined,
  next: SubagentRunUsageSummaryV2 | undefined,
): boolean {
  if (!current) return true;
  if (!next) return false;
  return (
    next.inputTokens >= current.inputTokens &&
    next.outputTokens >= current.outputTokens &&
    next.cacheReadTokens >= current.cacheReadTokens &&
    next.cacheWriteTokens >= current.cacheWriteTokens &&
    next.turns >= current.turns &&
    (current.estimatedCostUsd === undefined ||
      (next.estimatedCostUsd !== undefined && next.estimatedCostUsd >= current.estimatedCostUsd))
  );
}

function sameParsedUsageSummary(
  left: SubagentRunUsageSummaryV2 | undefined,
  right: SubagentRunUsageSummaryV2 | undefined,
): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.inputTokens === right.inputTokens &&
    left.outputTokens === right.outputTokens &&
    left.cacheReadTokens === right.cacheReadTokens &&
    left.cacheWriteTokens === right.cacheWriteTokens &&
    left.turns === right.turns &&
    left.estimatedCostUsd === right.estimatedCostUsd
  );
}

const WORKFLOW_META_REQUIRED_KEYS = [
  "workflowId",
  "laneId",
  "laneIndex",
  "stageKey",
  "stageIndex",
  "stageCount",
  "laneStatus",
] as const;
const WORKFLOW_META_OPTIONAL_KEYS = [
  "workflowLabel",
  "laneLabel",
  "blockedByStageKey",
  "skipReason",
  "isolation",
] as const;

function isSafeWorkflowIdentifier(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= 1 &&
    value.length <= MAX_SUBAGENT_WORKFLOW_ID_CHARS &&
    isSafeSubagentIdentifier(value)
  );
}

function isSafeWorkflowSingleLineText(value: unknown, maxChars: number): value is string {
  return (
    typeof value === "string" &&
    value.length >= 1 &&
    value.length <= maxChars &&
    value.trim() === value &&
    !/[\r\n]/u.test(value) &&
    sanitizeSubagentSnapshotText(value) === value
  );
}

export function parseSubagentWorkflowMetaV1(
  value: unknown,
): SubagentWorkflowMetaV1 | undefined {
  const record = snapshotPlainDataRecord(value);
  if (
    !record ||
    !hasExactKeys(record, WORKFLOW_META_REQUIRED_KEYS, WORKFLOW_META_OPTIONAL_KEYS)
  ) {
    return undefined;
  }
  const {
    workflowId,
    workflowLabel,
    laneId,
    laneLabel,
    laneIndex,
    stageKey,
    stageIndex,
    stageCount,
    laneStatus,
    blockedByStageKey,
    skipReason,
    isolation,
  } = record;
  if (
    !isSafeWorkflowIdentifier(workflowId) ||
    !isSafeWorkflowIdentifier(laneId) ||
    !isSafeWorkflowIdentifier(stageKey) ||
    !nonNegativeInteger(laneIndex) ||
    laneIndex >= MAX_SUBAGENT_WORKFLOW_LANES ||
    !nonNegativeInteger(stageCount) ||
    stageCount < 1 ||
    stageCount > MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE ||
    !nonNegativeInteger(stageIndex) ||
    stageIndex >= stageCount ||
    !isSubagentWorkflowLaneStatus(laneStatus) ||
    (workflowLabel !== undefined &&
      !isSafeWorkflowSingleLineText(workflowLabel, MAX_SUBAGENT_WORKFLOW_LABEL_CHARS)) ||
    (laneLabel !== undefined &&
      !isSafeWorkflowSingleLineText(laneLabel, MAX_SUBAGENT_WORKFLOW_LABEL_CHARS)) ||
    (blockedByStageKey !== undefined && !isSafeWorkflowIdentifier(blockedByStageKey)) ||
    (skipReason !== undefined &&
      !isSafeWorkflowSingleLineText(skipReason, MAX_SUBAGENT_WORKFLOW_SKIP_REASON_CHARS)) ||
    (isolation !== undefined && !isSubagentWorkflowIsolation(isolation))
  ) {
    return undefined;
  }
  return {
    workflowId,
    ...(workflowLabel !== undefined ? { workflowLabel } : {}),
    laneId,
    ...(laneLabel !== undefined ? { laneLabel } : {}),
    laneIndex,
    stageKey,
    stageIndex,
    stageCount,
    laneStatus,
    ...(blockedByStageKey !== undefined ? { blockedByStageKey } : {}),
    ...(skipReason !== undefined ? { skipReason } : {}),
    ...(isolation !== undefined ? { isolation } : {}),
  };
}

export function sameSubagentWorkflowIdentity(
  left: SubagentWorkflowMetaV1 | undefined,
  right: SubagentWorkflowMetaV1 | undefined,
): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.workflowId === right.workflowId &&
    left.workflowLabel === right.workflowLabel &&
    left.laneId === right.laneId &&
    left.laneLabel === right.laneLabel &&
    left.laneIndex === right.laneIndex &&
    left.stageKey === right.stageKey &&
    left.stageIndex === right.stageIndex &&
    left.stageCount === right.stageCount &&
    left.isolation === right.isolation
  );
}

export function subagentWorkflowMetaProgresses(
  current: SubagentWorkflowMetaV1 | undefined,
  next: SubagentWorkflowMetaV1 | undefined,
): boolean {
  if (!current && !next) return true;
  if (!current || !next) return false;
  if (!sameSubagentWorkflowIdentity(current, next)) return false;
  if (current.laneStatus !== "running" && next.laneStatus !== current.laneStatus) {
    return false;
  }
  if (
    current.blockedByStageKey !== undefined &&
    next.blockedByStageKey !== current.blockedByStageKey
  ) {
    return false;
  }
  if (current.skipReason !== undefined && next.skipReason !== current.skipReason) {
    return false;
  }
  return true;
}

function sameParsedWorkflowMeta(
  left: SubagentWorkflowMetaV1 | undefined,
  right: SubagentWorkflowMetaV1 | undefined,
): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    sameSubagentWorkflowIdentity(left, right) &&
    left.laneStatus === right.laneStatus &&
    left.blockedByStageKey === right.blockedByStageKey &&
    left.skipReason === right.skipReason
  );
}

export interface SubagentRunSnapshotV2 extends Omit<SubagentRunSnapshotV1, "version" | "state"> {
  version: typeof SUBAGENT_RUN_SNAPSHOT_VERSION_V2;
  state: SubagentRunStateV2;
  parentRunId?: string;
  retryOfRunId?: string;
  depth: number;
  execution: SubagentExecutionModeV2;
  context: SubagentContextModeV2;
  authorityRevision: number;
  worktreeSummary?: SubagentWorktreeSummary;
  acceptanceStatus?: SubagentAcceptanceStatus;
  /** Closed opt-in second-model watchdog status (Slice B4); stripped on V1 rollback. */
  watchdogStatus?: SubagentWatchdogStatus;
  /** Sanitized custom Markdown agent slug when launched via an approved custom agent. */
  agentName?: string;
  /** Bounded numeric-only token, cache, turn, and cost breakdown (Slice C3). */
  usage?: SubagentRunUsageSummaryV2;
  /** Closed declarative workflow/lane stage metadata (Slice D1); stripped on V1 rollback. */
  workflow?: SubagentWorkflowMetaV1;
  /** True when the workflow owning this stage may be resumed explicitly (Slice D3); stripped on V1 rollback. */
  canResumeWorkflow?: boolean;
}

export type SubagentRunSnapshot = SubagentRunSnapshotV1 | SubagentRunSnapshotV2;

const V2_REQUIRED_SNAPSHOT_KEYS = new Set([
  ...REQUIRED_SNAPSHOT_KEYS,
  "depth",
  "execution",
  "context",
  "authorityRevision",
]);
const V2_OPTIONAL_SNAPSHOT_KEYS = new Set([
  ...OPTIONAL_SNAPSHOT_KEYS,
  "parentRunId",
  "retryOfRunId",
  "worktreeSummary",
  "acceptanceStatus",
  "watchdogStatus",
  "agentName",
  "usage",
  "workflow",
  "canResumeWorkflow",
]);
export const SUBAGENT_V2_ACTIVE_STATES: ReadonlySet<SubagentRunStateV2> = new Set([
  ...SUBAGENT_ACTIVE_STATES,
  "needs_attention",
]);
export const SUBAGENT_V2_TERMINAL_STATES: ReadonlySet<SubagentRunStateV2> = new Set([
  ...SUBAGENT_TERMINAL_STATES,
  "stopped",
  "unknown",
]);
const V2_STATES = new Set<SubagentRunStateV2>([
  ...SUBAGENT_V2_ACTIVE_STATES,
  ...SUBAGENT_V2_TERMINAL_STATES,
]);
const V2_EXECUTION_MODES = new Set<SubagentExecutionModeV2>(["foreground", "background"]);
const V2_CONTEXT_MODES = new Set<SubagentContextModeV2>(["fresh", "fork"]);

function v2StateAsV1(state: SubagentRunStateV2): SubagentRunState {
  return state === "needs_attention"
    ? "running"
    : state === "stopped"
      ? "interrupted"
      : state === "unknown"
        ? "failed"
        : state;
}

function v2BaseProjection(
  value: Record<string, unknown> | SubagentRunSnapshotV2,
  state: SubagentRunStateV2,
): Record<string, unknown> {
  return {
    version: SUBAGENT_RUN_SNAPSHOT_VERSION,
    runId: value.runId,
    groupId: value.groupId,
    generationId: value.generationId,
    childId: value.childId,
    chatId: value.chatId,
    workspaceId: value.workspaceId,
    revision: value.revision,
    role: value.role,
    label: value.label,
    taskPreview: value.taskPreview,
    state: v2StateAsV1(state),
    ...(value.activity === undefined ? {} : { activity: value.activity }),
    startedAt: value.startedAt,
    updatedAt: value.updatedAt,
    ...(value.finishedAt === undefined ? {} : { finishedAt: value.finishedAt }),
    modelId: value.modelId,
    ...(value.providerId === undefined ? {} : { providerId: value.providerId }),
    ...(value.thinkingLevel === undefined ? {} : { thinkingLevel: value.thinkingLevel }),
    ...(value.modelSelection === undefined ? {} : { modelSelection: value.modelSelection }),
    turns: value.turns,
    tools: value.tools,
    tokens: value.tokens,
    ...(value.milestones === undefined
      ? {}
      : {
          milestones: Array.isArray(value.milestones)
            ? value.milestones.filter(
                (milestone) =>
                  typeof milestone === "string" &&
                  V1_MILESTONE_KINDS.has(milestone as SubagentMilestoneKindV1),
              )
            : value.milestones,
        }),
    ...(value.projectionNotices === undefined
      ? {}
      : { projectionNotices: value.projectionNotices }),
    ...(value.latestText === undefined ? {} : { latestText: value.latestText }),
    ...(value.terminalMarkdown === undefined ? {} : { terminalMarkdown: value.terminalMarkdown }),
    ...(value.error === undefined ? {} : { error: value.error }),
    warnings: value.warnings,
  };
}

function parseSubagentRunSnapshotV2Parts(
  value: unknown,
): { v1: SubagentRunSnapshotV1; v2: SubagentRunSnapshotV2 } | undefined {
  if (
    !isRecord(value) ||
    !hasExactKeys(value, V2_REQUIRED_SNAPSHOT_KEYS, V2_OPTIONAL_SNAPSHOT_KEYS)
  ) {
    return undefined;
  }
  const {
    version,
    state: rawState,
    depth,
    execution,
    context,
    authorityRevision,
    parentRunId,
    retryOfRunId,
    worktreeSummary: rawWorktreeSummary,
    acceptanceStatus: rawAcceptanceStatus,
    watchdogStatus: rawWatchdogStatus,
    agentName: rawAgentName,
    usage: rawUsage,
    workflow: rawWorkflow,
    canResumeWorkflow: rawCanResumeWorkflow,
    milestones: rawMilestones,
  } = value;
  const worktreeSummary =
    rawWorktreeSummary === undefined
      ? undefined
      : parseSubagentWorktreeSummary(rawWorktreeSummary);
  const usageSummary =
    rawUsage === undefined ? undefined : parseSubagentRunUsageSummaryV2(rawUsage);
  const workflowMeta =
    rawWorkflow === undefined ? undefined : parseSubagentWorkflowMetaV1(rawWorkflow);
  if (
    (rawWorktreeSummary !== undefined && !worktreeSummary) ||
    (rawUsage !== undefined && !usageSummary) ||
    (rawWorkflow !== undefined && !workflowMeta) ||
    (rawCanResumeWorkflow !== undefined && typeof rawCanResumeWorkflow !== "boolean") ||
    (rawAcceptanceStatus !== undefined && !isSubagentAcceptanceStatus(rawAcceptanceStatus)) ||
    (rawWatchdogStatus !== undefined && !isSubagentWatchdogStatus(rawWatchdogStatus)) ||
    (rawAgentName !== undefined && !isSafeCustomSubagentName(rawAgentName)) ||
    (rawMilestones !== undefined &&
      (!Array.isArray(rawMilestones) ||
        rawMilestones.length > MAX_SUBAGENT_MILESTONES ||
        rawMilestones.some(
          (milestone) =>
            typeof milestone !== "string" ||
            !MILESTONE_KINDS.has(milestone as SubagentMilestoneKind),
        ))) ||
    version !== SUBAGENT_RUN_SNAPSHOT_VERSION_V2 ||
    typeof rawState !== "string" ||
    !V2_STATES.has(rawState as SubagentRunStateV2) ||
    !nonNegativeInteger(depth) ||
    depth < 1 ||
    depth > 2 ||
    typeof execution !== "string" ||
    !V2_EXECUTION_MODES.has(execution as SubagentExecutionModeV2) ||
    typeof context !== "string" ||
    !V2_CONTEXT_MODES.has(context as SubagentContextModeV2) ||
    !nonNegativeInteger(authorityRevision) ||
    (parentRunId !== undefined && !isSafeSubagentIdentifier(parentRunId)) ||
    (retryOfRunId !== undefined && !isSafeSubagentIdentifier(retryOfRunId)) ||
    (depth === 1 && parentRunId !== undefined) ||
    (depth > 1 && parentRunId === undefined)
  ) {
    return undefined;
  }
  const state = rawState as SubagentRunStateV2;
  const projection = v2BaseProjection(value, state);
  if (
    parentRunId === projection.runId ||
    retryOfRunId === projection.runId ||
    // A waiting child always says what it waits on: its pending question, or
    // the generic fallback. The V1 parser below bounds and redaction-checks it.
    (state === "needs_attention" &&
      (projection.activity === undefined || projection.finishedAt !== undefined)) ||
    ((state === "stopped" || state === "unknown") && projection.finishedAt === undefined)
  ) {
    return undefined;
  }
  const v1 = parseSubagentRunSnapshotV1(projection);
  if (!v1) return undefined;
  const v2Milestones =
    rawMilestones === undefined ? undefined : [...(rawMilestones as SubagentMilestoneKind[])];
  return {
    v1,
    v2: {
      ...v1,
      ...(v2Milestones === undefined ? {} : { milestones: v2Milestones }),
      version: SUBAGENT_RUN_SNAPSHOT_VERSION_V2,
      state,
      ...(parentRunId === undefined ? {} : { parentRunId }),
      ...(retryOfRunId === undefined ? {} : { retryOfRunId }),
      depth,
      execution: execution as SubagentExecutionModeV2,
      context: context as SubagentContextModeV2,
      authorityRevision,
      ...(worktreeSummary === undefined ? {} : { worktreeSummary }),
      ...(rawAcceptanceStatus === undefined
        ? {}
        : { acceptanceStatus: rawAcceptanceStatus as SubagentAcceptanceStatus }),
      ...(rawWatchdogStatus === undefined
        ? {}
        : { watchdogStatus: rawWatchdogStatus as SubagentWatchdogStatus }),
      ...(rawAgentName === undefined ? {} : { agentName: rawAgentName as string }),
      ...(usageSummary === undefined ? {} : { usage: usageSummary }),
      ...(workflowMeta === undefined ? {} : { workflow: workflowMeta }),
      ...(rawCanResumeWorkflow === undefined
        ? {}
        : { canResumeWorkflow: rawCanResumeWorkflow as boolean }),
    },
  };
}

export function parseSubagentRunSnapshotV2(value: unknown): SubagentRunSnapshotV2 | undefined {
  return parseSubagentRunSnapshotV2Parts(value)?.v2;
}

export function parseSubagentRunSnapshot(value: unknown): SubagentRunSnapshot | undefined {
  if (!isRecord(value)) return undefined;
  return value.version === SUBAGENT_RUN_SNAPSHOT_VERSION
    ? parseSubagentRunSnapshotV1(value)
    : value.version === SUBAGENT_RUN_SNAPSHOT_VERSION_V2
      ? parseSubagentRunSnapshotV2(value)
      : undefined;
}

export function isSubagentRunStateTerminal(
  state: SubagentRunState | SubagentRunStateV2,
): boolean {
  return SUBAGENT_V2_TERMINAL_STATES.has(state);
}

function sameOptionalIdentifier(left: string | undefined, right: string | undefined): boolean {
  return left === right;
}

export function sameSubagentRunSnapshotIdentity(
  current: SubagentRunSnapshot,
  next: SubagentRunSnapshot,
): boolean {
  return (
    current.version === next.version &&
    current.runId === next.runId &&
    current.groupId === next.groupId &&
    current.generationId === next.generationId &&
    current.childId === next.childId &&
    current.chatId === next.chatId &&
    current.workspaceId === next.workspaceId &&
    current.role === next.role &&
    current.label === next.label &&
    current.taskPreview === next.taskPreview &&
    current.startedAt === next.startedAt &&
    current.modelId === next.modelId &&
    current.providerId === next.providerId &&
    current.thinkingLevel === next.thinkingLevel &&
    current.modelSelection === next.modelSelection &&
    (current.version !== 2 ||
      (next.version === 2 &&
        current.authorityRevision === next.authorityRevision &&
        current.depth === next.depth &&
        current.execution === next.execution &&
        current.context === next.context &&
        current.agentName === next.agentName &&
        sameSubagentWorkflowIdentity(current.workflow, next.workflow) &&
        sameOptionalIdentifier(current.parentRunId, next.parentRunId) &&
        sameOptionalIdentifier(current.retryOfRunId, next.retryOfRunId)))
  );
}

export interface SubagentRunStateProgressionOptions {
  /**
   * Whether transitioning into `"stopped"` is accepted on this path.
   * Defaults to `true`. `SubagentControlRegistryV2.update` passes `false`
   * because stops must go through `SubagentControlRegistryV2.stop` so the
   * control plane synchronously revokes approvals and emits its own stopped snapshot.
   */
  allowStopped?: boolean;
}

/**
 * Shared pure lifecycle progression fence for V1 and V2 subagent run states.
 * Terminal runs never transition again; active runs progress monotonically
 * (`queued` -> `starting` -> `running` / `needs_attention` -> terminal).
 */
export function subagentRunStateProgresses(
  current: SubagentRunState | SubagentRunStateV2,
  next: SubagentRunState | SubagentRunStateV2,
  options: SubagentRunStateProgressionOptions = {},
): boolean {
  if (!SUBAGENT_V2_ACTIVE_STATES.has(current) || !V2_STATES.has(next)) return false;
  if (options.allowStopped === false && next === "stopped") return false;
  if (current === "queued") return true;
  if (current === "starting") return next !== "queued";
  return next !== "queued" && next !== "starting";
}

function subagentWorktreeDispositionAdvances(
  current: SubagentWorktreeDisposition,
  next: SubagentWorktreeDisposition,
): boolean {
  if (current === "active") {
    return (
      next === "cleaned" ||
      next === "retained_dirty" ||
      next === "retained_commits" ||
      next === "discarded"
    );
  }
  if (current === "retained_dirty" || current === "retained_commits") {
    return next === "discarded";
  }
  return false;
}

function subagentTerminalWorktreeSummaryAdvances(
  current: SubagentRunSnapshotV2,
  next: SubagentRunSnapshotV2,
): boolean {
  if (
    SUBAGENT_V2_ACTIVE_STATES.has(current.state) ||
    current.state !== next.state ||
    !current.worktreeSummary ||
    !next.worktreeSummary ||
    current.worktreeSummary.branch !== next.worktreeSummary.branch ||
    !subagentWorktreeDispositionAdvances(
      current.worktreeSummary.disposition,
      next.worktreeSummary.disposition,
    )
  ) {
    return false;
  }
  return (
    next.updatedAt === current.updatedAt &&
    current.activity === next.activity &&
    current.finishedAt === next.finishedAt &&
    current.turns === next.turns &&
    current.tools === next.tools &&
    current.tokens === next.tokens &&
    current.latestText === next.latestText &&
    current.terminalMarkdown === next.terminalMarkdown &&
    current.error === next.error &&
    sameParsedSnapshotArrays(current.milestones, next.milestones) &&
    sameParsedSnapshotArrays(current.projectionNotices, next.projectionNotices) &&
    sameParsedSnapshotArrays(current.warnings, next.warnings) &&
    current.acceptanceStatus === next.acceptanceStatus &&
    current.watchdogStatus === next.watchdogStatus &&
    current.canResumeWorkflow === next.canResumeWorkflow &&
    sameParsedUsageSummary(current.usage, next.usage) &&
    sameParsedWorkflowMeta(current.workflow, next.workflow)
  );
}

/**
 * Shared monotonic field and state progression check for parsed snapshots of
 * the same version. Callers that distinguish revision regressions from
 * lifecycle regressions check `next.revision > current.revision` separately.
 */
export function subagentRunSnapshotProgresses(
  current: SubagentRunSnapshot,
  next: SubagentRunSnapshot,
  options: SubagentRunStateProgressionOptions = {},
): boolean {
  if (current.version !== next.version) return false;
  if (
    current.version === 2 &&
    next.version === 2 &&
    !SUBAGENT_V2_ACTIVE_STATES.has(current.state)
  ) {
    return subagentTerminalWorktreeSummaryAdvances(current, next);
  }
  const currentMilestones = current.milestones ?? [];
  const nextMilestones = next.milestones ?? [];
  return (
    next.updatedAt >= current.updatedAt &&
    next.turns >= current.turns &&
    next.tools >= current.tools &&
    next.tokens >= current.tokens &&
    nextMilestones.length >= currentMilestones.length &&
    currentMilestones.every((milestone, index) => nextMilestones[index] === milestone) &&
    subagentProjectionNoticesAreMonotonic(
      current.projectionNotices,
      next.projectionNotices,
      isSubagentRunStateTerminal(next.state),
    ) &&
    (current.version !== 2 ||
      (next.version === 2 &&
        subagentAcceptanceStatusProgresses(current.acceptanceStatus, next.acceptanceStatus) &&
        subagentWatchdogStatusProgresses(current.watchdogStatus, next.watchdogStatus) &&
        subagentRunUsageProgresses(current.usage, next.usage) &&
        subagentWorkflowMetaProgresses(current.workflow, next.workflow))) &&
    subagentRunStateProgresses(current.state, next.state, options)
  );
}

function sameParsedSnapshotArrays<T>(
  left: readonly T[] | undefined,
  right: readonly T[] | undefined,
): boolean {
  if (left === right) return true;
  if (!left || !right || left.length !== right.length) return false;
  return left.every((item, index) => item === right[index]);
}

function sameParsedWorktreeSummary(
  left: SubagentWorktreeSummary | undefined,
  right: SubagentWorktreeSummary | undefined,
): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  return (
    left.branch === right.branch &&
    left.disposition === right.disposition &&
    left.changedFileCount === right.changedFileCount &&
    left.aheadCommitCount === right.aheadCommitCount &&
    left.truncated === right.truncated &&
    left.statLine === right.statLine &&
    sameParsedSnapshotArrays(left.changedFiles, right.changedFiles)
  );
}

function sameParsedSubagentRunSnapshot(
  current: SubagentRunSnapshot,
  next: SubagentRunSnapshot,
): boolean {
  return (
    sameSubagentRunSnapshotIdentity(current, next) &&
    current.revision === next.revision &&
    current.state === next.state &&
    current.activity === next.activity &&
    current.updatedAt === next.updatedAt &&
    current.finishedAt === next.finishedAt &&
    current.turns === next.turns &&
    current.tools === next.tools &&
    current.tokens === next.tokens &&
    current.latestText === next.latestText &&
    current.terminalMarkdown === next.terminalMarkdown &&
    current.error === next.error &&
    sameParsedSnapshotArrays(current.milestones, next.milestones) &&
    sameParsedSnapshotArrays(current.projectionNotices, next.projectionNotices) &&
    sameParsedSnapshotArrays(current.warnings, next.warnings) &&
    (current.version !== 2 ||
      (next.version === 2 &&
        current.acceptanceStatus === next.acceptanceStatus &&
        current.watchdogStatus === next.watchdogStatus &&
        current.canResumeWorkflow === next.canResumeWorkflow &&
        sameParsedUsageSummary(current.usage, next.usage) &&
        sameParsedWorkflowMeta(current.workflow, next.workflow) &&
        sameParsedWorktreeSummary(current.worktreeSummary, next.worktreeSummary)))
  );
}

/**
 * Monotonicity check for snapshots that have already crossed `parseSubagentRunSnapshot`.
 * Avoids re-validating identifiers and text fields on every merge comparison.
 */
export function parsedSubagentRunSnapshotUpdateIsMonotonic(
  current: SubagentRunSnapshot,
  next: SubagentRunSnapshot,
  options: { allowExactReplay?: boolean } = {},
): boolean {
  if (!sameSubagentRunSnapshotIdentity(current, next)) return false;
  if (next.revision === current.revision) {
    return options.allowExactReplay === true && sameParsedSubagentRunSnapshot(current, next);
  }
  return next.revision > current.revision && subagentRunSnapshotProgresses(current, next);
}

/**
 * The shared renderer-facing lifecycle fence. A newer revision may enrich an
 * active run, but it cannot rewrite authority/display identity, revive a
 * terminal run, or move timestamps, counters, milestones, or projection facts
 * backward. Exact same-revision replays are opt-in for idempotent history reads.
 */
export function subagentRunSnapshotUpdateIsMonotonic(
  currentValue: unknown,
  nextValue: unknown,
  options: { allowExactReplay?: boolean } = {},
): boolean {
  const current = parseSubagentRunSnapshot(currentValue);
  const next = parseSubagentRunSnapshot(nextValue);
  if (!current || !next) return false;
  return parsedSubagentRunSnapshotUpdateIsMonotonic(current, next, options);
}

export const MAX_SUBAGENT_EFFECT_ACTIVITY = 512;
export type SubagentEffectActivityKindV1 = "mcp_mutation" | "shell";
export type SubagentEffectActivityStateV1 =
  | "prepared"
  | "authorized"
  | "dispatch_started"
  | "completed"
  | "remote_error"
  | "cancelled_before_dispatch"
  | "unknown";

export interface SubagentEffectActivityV1 {
  version: 1;
  kind: SubagentEffectActivityKindV1;
  state: SubagentEffectActivityStateV1;
  label: string;
  updatedAt: number;
}

export interface SubagentHistoryDetailV1 {
  version: 1;
  snapshot: SubagentRunSnapshot;
  effects: SubagentEffectActivityV1[];
}

const EFFECT_KINDS = new Set<SubagentEffectActivityKindV1>(["mcp_mutation", "shell"]);
const EFFECT_STATES = new Set<SubagentEffectActivityStateV1>([
  "prepared",
  "authorized",
  "dispatch_started",
  "completed",
  "remote_error",
  "cancelled_before_dispatch",
  "unknown",
]);

export function parseSubagentEffectActivityV1(
  value: unknown,
): SubagentEffectActivityV1 | undefined {
  const record = snapshotPlainDataRecord(value);
  if (!record || !hasExactKeys(record, ["version", "kind", "state", "label", "updatedAt"])) {
    return undefined;
  }
  if (
    record.version !== 1 ||
    typeof record.kind !== "string" ||
    !EFFECT_KINDS.has(record.kind as SubagentEffectActivityKindV1) ||
    typeof record.state !== "string" ||
    !EFFECT_STATES.has(record.state as SubagentEffectActivityStateV1) ||
    typeof record.label !== "string" ||
    record.label.length === 0 ||
    record.label.length > MAX_SUBAGENT_ACTIVITY_CHARS ||
    sanitizeSubagentSnapshotText(record.label) !== record.label ||
    !finiteTimestamp(record.updatedAt)
  )
    return undefined;
  return {
    version: 1,
    kind: record.kind as SubagentEffectActivityKindV1,
    state: record.state as SubagentEffectActivityStateV1,
    label: record.label,
    updatedAt: record.updatedAt,
  };
}

export function parseSubagentHistoryDetailV1(value: unknown): SubagentHistoryDetailV1 | undefined {
  const record = snapshotPlainDataRecord(value);
  if (
    !record ||
    !hasExactKeys(record, ["version", "snapshot", "effects"]) ||
    record.version !== 1 ||
    !Array.isArray(record.effects) ||
    record.effects.length > MAX_SUBAGENT_EFFECT_ACTIVITY
  )
    return undefined;
  const snapshot = parseSubagentRunSnapshot(record.snapshot);
  const effects = record.effects.map(parseSubagentEffectActivityV1);
  if (!snapshot || effects.some((effect) => effect === undefined)) return undefined;
  return {
    version: 1,
    snapshot,
    effects: effects as SubagentEffectActivityV1[],
  };
}

export function adaptSubagentRunSnapshotV1ToV2(
  snapshot: SubagentRunSnapshotV1,
): SubagentRunSnapshotV2 | undefined {
  const parsed = parseSubagentRunSnapshotV1(snapshot);
  if (!parsed) return undefined;
  const active = SUBAGENT_ACTIVE_STATES.has(parsed.state);
  return parseSubagentRunSnapshotV2({
    ...parsed,
    version: SUBAGENT_RUN_SNAPSHOT_VERSION_V2,
    state: active ? "interrupted" : parsed.state,
    ...(active ? { finishedAt: parsed.updatedAt } : {}),
    depth: 1,
    execution: "foreground",
    context: "fresh",
    authorityRevision: 0,
  });
}

const TRUSTED_SUBAGENT_RUN_SNAPSHOT_LISTS = new WeakSet<readonly SubagentRunSnapshot[]>();

/**
 * Mark a freshly cloned array of validated snapshots returned by a trusted
 * store read so immediate consumers can skip redundant schema re-parsing.
 */
export function markTrustedSubagentRunSnapshotList<T extends SubagentRunSnapshot>(
  snapshots: T[],
): T[] {
  TRUSTED_SUBAGENT_RUN_SNAPSHOT_LISTS.add(snapshots);
  return snapshots;
}

/**
 * Consume a single-use trust token for a freshly cloned store projection list.
 * Re-reads or caller-constructed arrays are never trusted without validation.
 */
export function consumeTrustedSubagentRunSnapshotList(
  snapshots: readonly unknown[],
): boolean {
  return TRUSTED_SUBAGENT_RUN_SNAPSHOT_LISTS.delete(
    snapshots as readonly SubagentRunSnapshot[],
  );
}

export function adaptSubagentRunSnapshotV2ToV1(
  snapshot: SubagentRunSnapshotV2,
): SubagentRunSnapshotV1 | undefined {
  return parseSubagentRunSnapshotV2Parts(snapshot)?.v1;
}
