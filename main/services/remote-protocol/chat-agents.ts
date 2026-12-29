import { isRecord } from "../../shared/guards.js";
import { sanitizeSubagentSnapshotText } from "../../../renderer/shared/subagent-safe-text.js";
import {
  type GenerationThinkingLevel,
  isGenerationThinkingLevel,
} from "../../../renderer/shared/generation-thinking.js";
import {
  type SubagentRunUsageSummaryV2,
  parseSubagentRunUsageSummaryV2,
  type SubagentWatchdogStatus,
  isSubagentWatchdogStatus,
  MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  isSafeSubagentIdentifier,
  MAX_SUBAGENT_WORKFLOW_LANES,
  MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE,
  isSubagentWorkflowLaneStatus,
  MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  type SubagentWorkflowIsolation,
  isSubagentWorkflowIsolation,
} from "../../../renderer/shared/subagent-runs.js";
import { AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS } from "../../shared/private-wire-keys.js";
import { normalizeSubagentModelText } from "../subagents/model-text.js";
import {
  hasOwn,
  boundedText,
  assertBoundedString,
  requiredInteger,
  requiredString,
  parseStrictRfc3339,
  assertExactKeys,
  enumMember,
  assertNoPrivateChildProjectionFields,
  compareStrictRfc3339,
} from "./primitives.js";
import {
  AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS,
  AIDEN_REMOTE_CHAT_TASK_STATUSES,
  AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS,
  AIDEN_REMOTE_CHAT_MAX_TASKS,
  AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION,
  AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES,
  AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS,
  AIDEN_REMOTE_AGENT_QUESTION_SUMMARY_MAX_CHARS,
  AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS,
  AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS,
  AIDEN_REMOTE_AGENT_QUESTION_OPTION_MAX_CHARS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH,
  AIDEN_REMOTE_CHAT_AGENT_ROLES,
  AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_STATES,
  AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_MILESTONES,
  AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES,
  AIDEN_REMOTE_CHAT_AGENT_NOTICES,
  AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES,
  AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS,
  AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS,
  AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES,
  AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS,
  AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES,
  AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS,
  AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION,
  AIDEN_REMOTE_CHAT_MAX_AGENTS,
  AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS,
  AIDEN_REMOTE_AGENT_STEER_MAX_CHARS,
  AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS,
} from "./revisions.js";
import {
  type AidenRemoteChatTask,
  type AidenRemoteChatTaskProgress,
  type AidenRemoteChatAgentWorktree,
  type AidenRemoteChatAgentQuestion,
  type AidenRemoteChatAgent,
  type AidenRemoteChatAgentWorkflow,
  type AidenRemoteChatPreviousTurn,
  type AidenRemoteChatAgentRoster,
  type AidenRemoteAgentSteerRequest,
  type AidenRemoteAgentDiscardWorktreeRequest,
  type AidenRemoteAgentQuestionAnswerRequest,
} from "./types.js";

function optionalBoundedText(
  record: Record<string, unknown>,
  key: string,
  label: string,
  maximum: number,
  allowEmpty = false,
): string | undefined {
  if (!hasOwn(record, key)) return undefined;
  return boundedText(record[key], label, maximum, allowEmpty);
}

const AIDEN_REMOTE_PROGRESS_IDENTIFIER = /^[A-Za-z0-9._:-]+$/u;

function progressIdentifier(
  record: Record<string, unknown>,
  key: string,
  label: string,
  maximum = AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
): string {
  const value = assertBoundedString(record, key, maximum);
  if (!AIDEN_REMOTE_PROGRESS_IDENTIFIER.test(value)) {
    throw new Error(`${label} ${key} must use the safe identifier grammar.`);
  }
  return value;
}

function nonNegativeIntegerField(
  record: Record<string, unknown>,
  key: string,
  label: string,
): number {
  const value = requiredInteger(record, key);
  if (value < 0) throw new Error(`${label} ${key} must be a non-negative integer.`);
  return value;
}

function progressTimestamp(record: Record<string, unknown>, key: string, label: string): string {
  const value = requiredString(record, key);
  parseStrictRfc3339(value, `${label} ${key}`);
  return value;
}

function uniqueBoundedStrings<Kind extends string>(
  record: Record<string, unknown>,
  key: string,
  values: readonly Kind[],
  maximum: number,
  label: string,
): Kind[] | undefined {
  if (!hasOwn(record, key)) return undefined;
  const entries = record[key];
  if (
    !Array.isArray(entries) ||
    entries.length > maximum ||
    new Set(entries).size !== entries.length ||
    entries.some(
      (entry) => typeof entry !== "string" || !(values as readonly string[]).includes(entry),
    )
  ) {
    throw new Error(`${label} ${key} must be a bounded list of unique known values.`);
  }
  return entries as Kind[];
}

function parseAidenRemoteChatTask(value: unknown, label: string): AidenRemoteChatTask {
  if (!isRecord(value)) throw new Error(`${label} task must be an object.`);
  assertExactKeys(value, ["id", "subject", "status", "activeForm", "blockedBy"], `${label} task`);
  const id = requiredInteger(value, "id");
  if (id < 1) throw new Error(`${label} task id must be a positive integer.`);
  const subject = boundedText(
    value.subject,
    `${label} task subject`,
    AIDEN_REMOTE_CHAT_TASK_MAX_SUBJECT_CHARACTERS,
  );
  const status = enumMember(value.status, AIDEN_REMOTE_CHAT_TASK_STATUSES, `${label} task status`);
  const activeForm = optionalBoundedText(
    value,
    "activeForm",
    `${label} task activeForm`,
    AIDEN_REMOTE_CHAT_TASK_MAX_ACTIVE_FORM_CHARACTERS,
  );
  let blockedBy: number[] | undefined;
  if (hasOwn(value, "blockedBy")) {
    const entries = value.blockedBy;
    if (
      !Array.isArray(entries) ||
      entries.length > AIDEN_REMOTE_CHAT_MAX_TASKS ||
      new Set(entries).size !== entries.length ||
      entries.some((entry) => !Number.isSafeInteger(entry) || (entry as number) < 1)
    ) {
      throw new Error(`${label} task blockedBy must be unique positive integers.`);
    }
    blockedBy = entries as number[];
  }
  return {
    id,
    subject,
    status,
    ...(activeForm === undefined ? {} : { activeForm }),
    ...(blockedBy === undefined ? {} : { blockedBy }),
  };
}

/**
 * Strict parser for the public chat task-progress projection. Unavailable
 * projections carry a closed reason and an empty task list; every field is
 * bounded and private child/transcript fields are rejected before decoding.
 */
export function parseAidenRemoteChatTaskProgress(
  value: unknown,
  label = "Chat task progress",
): AidenRemoteChatTaskProgress {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoPrivateChildProjectionFields(value, label);
  assertExactKeys(
    value,
    [
      "version",
      "chatId",
      "availability",
      "unavailableReason",
      "epoch",
      "revision",
      "updatedAt",
      "tasks",
    ],
    label,
  );
  if (value.version !== AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION) {
    throw new Error(`${label} has an unsupported version.`);
  }
  const chatId = assertBoundedString(value, "chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const availability = enumMember(
    value.availability,
    ["ready", "unavailable"] as const,
    `${label} availability`,
  );
  const epoch = progressIdentifier(
    value,
    "epoch",
    label,
    AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  );
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} revision must be a positive integer.`);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (!Array.isArray(value.tasks) || value.tasks.length > AIDEN_REMOTE_CHAT_MAX_TASKS) {
    throw new Error(`${label} tasks must be a bounded array.`);
  }
  const tasks = value.tasks.map((task) => parseAidenRemoteChatTask(task, label));
  const taskIds = new Set(tasks.map((task) => task.id));
  if (taskIds.size !== tasks.length) {
    throw new Error(`${label} task ids must be unique.`);
  }
  if (tasks.filter((task) => task.status === "in_progress").length > 1) {
    throw new Error(`${label} may contain at most one in_progress task.`);
  }
  for (const task of tasks) {
    for (const dependency of task.blockedBy ?? []) {
      if (dependency === task.id || !taskIds.has(dependency)) {
        throw new Error(`${label} task blockedBy must reference a distinct listed task.`);
      }
    }
  }
  const visiting = new Set<number>();
  const visited = new Set<number>();
  const dependenciesByTask = new Map(tasks.map((task) => [task.id, task.blockedBy ?? []] as const));
  const visit = (id: number): void => {
    if (visiting.has(id)) {
      throw new Error(`${label} task blockedBy relationships must be acyclic.`);
    }
    if (visited.has(id)) return;
    visiting.add(id);
    for (const dependency of dependenciesByTask.get(id) ?? []) visit(dependency);
    visiting.delete(id);
    visited.add(id);
  };
  for (const task of tasks) visit(task.id);
  const base = {
    version: AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION,
    chatId,
    epoch,
    revision,
    updatedAt,
  };
  if (availability === "ready") {
    if (hasOwn(value, "unavailableReason")) {
      throw new Error(`${label} unavailableReason is only valid when unavailable.`);
    }
    return { ...base, availability, tasks };
  }
  const unavailableReason = enumMember(
    value.unavailableReason,
    AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS,
    `${label} unavailableReason`,
  );
  if (tasks.length !== 0) {
    throw new Error(`${label} tasks must be empty when unavailable.`);
  }
  return { ...base, availability, unavailableReason, tasks: [] };
}

function parseAidenRemoteChatAgentWorktreePath(value: unknown, label: string): string {
  const path = boundedText(
    value,
    `${label} changedFile`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_FILE_PATH_CHARACTERS,
  );
  if (
    path.startsWith("/") ||
    path.startsWith("~") ||
    path.includes("\\") ||
    /^[A-Za-z]:/u.test(path) ||
    path.split("/").some((segment) => segment === "" || segment === "." || segment === "..")
  ) {
    throw new Error(`${label} changedFiles entries must be safe relative paths.`);
  }
  return path;
}

export function parseAidenRemoteChatAgentWorktree(
  value: unknown,
  label = "Chat agent worktree",
): AidenRemoteChatAgentWorktree {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    [
      "branch",
      "disposition",
      "changedFileCount",
      "aheadCommitCount",
      "changedFiles",
      "truncated",
      "statLine",
    ],
    label,
  );
  const branch = boundedText(
    value.branch,
    `${label} branch`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_BRANCH_CHARACTERS,
  );
  if (
    branch.startsWith("-") ||
    branch.includes("..") ||
    branch.includes("@{") ||
    /\s/u.test(branch)
  ) {
    throw new Error(`${label} branch is invalid.`);
  }
  const disposition = enumMember(
    value.disposition,
    AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS,
    `${label} disposition`,
  );
  const changedFileCount = nonNegativeIntegerField(value, "changedFileCount", label);
  const aheadCommitCount = nonNegativeIntegerField(value, "aheadCommitCount", label);
  if (
    !Array.isArray(value.changedFiles) ||
    value.changedFiles.length > AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_CHANGED_FILES
  ) {
    throw new Error(`${label} changedFiles must be a bounded array.`);
  }
  const changedFiles = value.changedFiles.map((entry) =>
    parseAidenRemoteChatAgentWorktreePath(entry, label),
  );
  if (new Set(changedFiles).size !== changedFiles.length) {
    throw new Error(`${label} changedFiles entries must be unique.`);
  }
  if (typeof value.truncated !== "boolean") {
    throw new Error(`${label} truncated must be a boolean.`);
  }
  const truncated = value.truncated;
  if (changedFiles.length > changedFileCount) {
    throw new Error(`${label} changedFiles must not exceed changedFileCount.`);
  }
  if (changedFileCount > changedFiles.length && !truncated) {
    throw new Error(`${label} truncated must be true when changedFileCount exceeds changedFiles.`);
  }
  const statLine = optionalBoundedText(
    value,
    "statLine",
    `${label} statLine`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_WORKTREE_STAT_LINE_CHARACTERS,
  );
  return {
    branch,
    disposition,
    changedFileCount,
    aheadCommitCount,
    changedFiles,
    truncated,
    ...(statLine === undefined ? {} : { statLine }),
  };
}

export function parseAidenRemoteChatAgentQuestion(
  value: unknown,
  label = "Agent pending question",
): AidenRemoteChatAgentQuestion {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(
    value,
    ["questionId", "kind", "summary", "options", "askedAt", "expiresAt"],
    label,
  );
  const questionId = progressIdentifier(value, "questionId", label);
  const kind = enumMember(value.kind, AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS, `${label} kind`);
  const summary = boundedText(
    value.summary,
    `${label} summary`,
    AIDEN_REMOTE_AGENT_QUESTION_SUMMARY_MAX_CHARS,
  );
  if (sanitizeSubagentSnapshotText(summary).trim().length === 0) {
    throw new Error(`${label} summary must contain visible text.`);
  }
  let options: string[] | undefined;
  if (hasOwn(value, "options")) {
    const rawOptions = value.options;
    if (
      !Array.isArray(rawOptions) ||
      rawOptions.length < AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS ||
      rawOptions.length > AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS
    ) {
      throw new Error(
        `${label} options must contain ${AIDEN_REMOTE_AGENT_QUESTION_MIN_OPTIONS}..${AIDEN_REMOTE_AGENT_QUESTION_MAX_OPTIONS} items.`,
      );
    }
    const seen = new Set<string>();
    options = rawOptions.map((entry, index) => {
      const text = boundedText(
        entry,
        `${label} options[${index}]`,
        AIDEN_REMOTE_AGENT_QUESTION_OPTION_MAX_CHARS,
      );
      if (sanitizeSubagentSnapshotText(text).trim().length === 0) {
        throw new Error(`${label} options[${index}] must contain visible text.`);
      }
      if (seen.has(text)) {
        throw new Error(`${label} options must be unique.`);
      }
      seen.add(text);
      return text;
    });
  }
  const askedAt = progressTimestamp(value, "askedAt", label);
  const expiresAt = progressTimestamp(value, "expiresAt", label);
  if (Date.parse(expiresAt) < Date.parse(askedAt)) {
    throw new Error(`${label} expiresAt must not precede askedAt.`);
  }
  return {
    questionId,
    kind,
    summary,
    ...(options ? { options } : {}),
    askedAt,
    expiresAt,
  };
}

function parseAidenRemoteChatAgent(value: unknown, label: string): AidenRemoteChatAgent {
  if (!isRecord(value)) throw new Error(`${label} agent must be an object.`);
  assertExactKeys(
    value,
    [
      "agentId",
      "parentAgentId",
      "depth",
      "revision",
      "role",
      "label",
      "taskPreview",
      "state",
      "activity",
      "startedAt",
      "updatedAt",
      "finishedAt",
      "modelId",
      "turns",
      "tools",
      "tokens",
      "milestones",
      "notices",
      "error",
      "warnings",
      "worktree",
      "execution",
      "pendingQuestion",
      "acceptanceStatus",
      "agentName",
      "modelLabel",
      "effort",
      "usage",
      "watchdogStatus",
      "workflow",
      "canResumeWorkflow",
    ],
    `${label} agent`,
  );
  const agentId = progressIdentifier(value, "agentId", label);
  const parentAgentId = hasOwn(value, "parentAgentId")
    ? progressIdentifier(value, "parentAgentId", label)
    : undefined;
  const depth = requiredInteger(value, "depth");
  if (depth < 1 || depth > AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH) {
    throw new Error(`${label} agent depth must be 1–${AIDEN_REMOTE_CHAT_AGENT_MAX_DEPTH}.`);
  }
  if (depth >= 2 !== (parentAgentId !== undefined)) {
    throw new Error(`${label} agent parentAgentId is required exactly when depth is at least 2.`);
  }
  if (parentAgentId !== undefined && parentAgentId === agentId) {
    throw new Error(`${label} agent must not be its own parent.`);
  }
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} agent revision must be a positive integer.`);
  const role = enumMember(value.role, AIDEN_REMOTE_CHAT_AGENT_ROLES, `${label} agent role`);
  const agentLabel = boundedText(
    value.label,
    `${label} agent label`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_LABEL_CHARACTERS,
  );
  const taskPreview = boundedText(
    value.taskPreview,
    `${label} agent taskPreview`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_TASK_PREVIEW_CHARACTERS,
  );
  const state = enumMember(value.state, AIDEN_REMOTE_CHAT_AGENT_STATES, `${label} agent state`);
  const activity = optionalBoundedText(
    value,
    "activity",
    `${label} agent activity`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_ACTIVITY_CHARACTERS,
  );
  const startedAt = progressTimestamp(value, "startedAt", label);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (compareStrictRfc3339(updatedAt, `${label} updatedAt`, startedAt, `${label} startedAt`) < 0) {
    throw new Error(`${label} agent updatedAt must not precede startedAt.`);
  }
  let finishedAt: string | undefined;
  if (hasOwn(value, "finishedAt")) {
    finishedAt = progressTimestamp(value, "finishedAt", label);
    if (
      compareStrictRfc3339(finishedAt, `${label} finishedAt`, startedAt, `${label} startedAt`) < 0
    ) {
      throw new Error(`${label} agent finishedAt must not precede startedAt.`);
    }
  }
  const modelId = boundedText(
    value.modelId,
    `${label} agent modelId`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_MODEL_ID_CHARACTERS,
  );
  const turns = nonNegativeIntegerField(value, "turns", `${label} agent`);
  const tools = nonNegativeIntegerField(value, "tools", `${label} agent`);
  const tokens = nonNegativeIntegerField(value, "tokens", `${label} agent`);
  const milestones = uniqueBoundedStrings(
    value,
    "milestones",
    AIDEN_REMOTE_CHAT_AGENT_MILESTONES,
    AIDEN_REMOTE_CHAT_AGENT_MAX_MILESTONES,
    `${label} agent`,
  );
  const notices = uniqueBoundedStrings(
    value,
    "notices",
    AIDEN_REMOTE_CHAT_AGENT_NOTICES,
    AIDEN_REMOTE_CHAT_AGENT_MAX_NOTICES,
    `${label} agent`,
  );
  const error = optionalBoundedText(
    value,
    "error",
    `${label} agent error`,
    AIDEN_REMOTE_CHAT_AGENT_MAX_ERROR_CHARACTERS,
  );
  let warnings: string[] | undefined;
  if (hasOwn(value, "warnings")) {
    const entries = value.warnings;
    if (!Array.isArray(entries) || entries.length > AIDEN_REMOTE_CHAT_AGENT_MAX_WARNINGS) {
      throw new Error(`${label} agent warnings must be a bounded array.`);
    }
    warnings = entries.map((warning) =>
      boundedText(
        warning,
        `${label} agent warning`,
        AIDEN_REMOTE_CHAT_AGENT_MAX_WARNING_CHARACTERS,
      ),
    );
  }
  const terminal = AIDEN_REMOTE_CHAT_AGENT_TERMINAL_STATES.has(state);
  if (terminal !== (finishedAt !== undefined)) {
    throw new Error(`${label} agent finishedAt is required exactly for terminal states.`);
  }
  if (!terminal && (error !== undefined || (warnings !== undefined && warnings.length > 0))) {
    throw new Error(`${label} agent terminal fields are invalid on an active state.`);
  }
  if (!terminal && notices?.includes("report_truncated")) {
    throw new Error(`${label} agent report notices are terminal facts.`);
  }
  const worktree = hasOwn(value, "worktree")
    ? parseAidenRemoteChatAgentWorktree(value.worktree, `${label} agent worktree`)
    : undefined;
  const execution = hasOwn(value, "execution")
    ? enumMember(value.execution, AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS, `${label} agent execution`)
    : undefined;
  const pendingQuestion = hasOwn(value, "pendingQuestion")
    ? parseAidenRemoteChatAgentQuestion(value.pendingQuestion, `${label} agent pendingQuestion`)
    : undefined;
  if (terminal && pendingQuestion !== undefined) {
    throw new Error(`${label} agent pendingQuestion is invalid on a terminal state.`);
  }
  const acceptanceStatus = hasOwn(value, "acceptanceStatus")
    ? enumMember(
        value.acceptanceStatus,
        AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES,
        `${label} agent acceptanceStatus`,
      )
    : undefined;
  let agentName: string | undefined;
  if (hasOwn(value, "agentName")) {
    if (
      typeof value.agentName !== "string" ||
      !/^[a-z0-9][a-z0-9_-]{0,63}$/u.test(value.agentName)
    ) {
      throw new Error(`${label} agent agentName must be a safe slug (1-64 chars).`);
    }
    agentName = value.agentName;
  }
  let modelLabel: string | undefined;
  if (hasOwn(value, "modelLabel")) {
    if (
      typeof value.modelLabel !== "string" ||
      value.modelLabel.length === 0 ||
      value.modelLabel.length > 120 ||
      /[\r\n]/u.test(value.modelLabel) ||
      sanitizeSubagentSnapshotText(value.modelLabel) !== value.modelLabel
    ) {
      throw new Error(`${label} agent modelLabel must be a safe single-line string (1-120 chars).`);
    }
    modelLabel = value.modelLabel;
  }
  let effort: GenerationThinkingLevel | undefined;
  if (hasOwn(value, "effort")) {
    if (!isGenerationThinkingLevel(value.effort)) {
      throw new Error(`${label} agent effort must be a valid thinking level.`);
    }
    effort = value.effort;
  }
  let usage: SubagentRunUsageSummaryV2 | undefined;
  if (hasOwn(value, "usage")) {
    const parsedUsage = parseSubagentRunUsageSummaryV2(value.usage);
    if (!parsedUsage) {
      throw new Error(`${label} agent usage must be a valid numeric usage summary.`);
    }
    usage = parsedUsage;
  }
  let watchdogStatus: SubagentWatchdogStatus | undefined;
  if (hasOwn(value, "watchdogStatus")) {
    if (!isSubagentWatchdogStatus(value.watchdogStatus)) {
      throw new Error(`${label} agent watchdogStatus must be a valid watchdog status.`);
    }
    watchdogStatus = value.watchdogStatus;
  }
  let workflow: AidenRemoteChatAgentWorkflow | undefined;
  if (hasOwn(value, "workflow")) {
    workflow = parseAidenRemoteChatAgentWorkflow(value.workflow, `${label} agent workflow`);
  }
  let canResumeWorkflow: boolean | undefined;
  if (hasOwn(value, "canResumeWorkflow")) {
    if (typeof value.canResumeWorkflow !== "boolean") {
      throw new Error(`${label} agent canResumeWorkflow must be a boolean.`);
    }
    canResumeWorkflow = value.canResumeWorkflow;
  }
  return {
    agentId,
    ...(parentAgentId === undefined ? {} : { parentAgentId }),
    depth,
    revision,
    role,
    label: agentLabel,
    taskPreview,
    state,
    ...(activity === undefined ? {} : { activity }),
    startedAt,
    updatedAt,
    ...(finishedAt === undefined ? {} : { finishedAt }),
    modelId,
    turns,
    tools,
    tokens,
    ...(milestones === undefined ? {} : { milestones }),
    ...(notices === undefined ? {} : { notices }),
    ...(error === undefined ? {} : { error }),
    ...(warnings === undefined ? {} : { warnings }),
    ...(worktree === undefined ? {} : { worktree }),
    ...(execution === undefined ? {} : { execution }),
    ...(pendingQuestion === undefined ? {} : { pendingQuestion }),
    ...(acceptanceStatus === undefined ? {} : { acceptanceStatus }),
    ...(agentName === undefined ? {} : { agentName }),
    ...(modelLabel === undefined ? {} : { modelLabel }),
    ...(effort === undefined ? {} : { effort }),
    ...(usage === undefined ? {} : { usage }),
    ...(watchdogStatus === undefined ? {} : { watchdogStatus }),
    ...(workflow === undefined ? {} : { workflow }),
    ...(canResumeWorkflow === undefined ? {} : { canResumeWorkflow }),
  };
}

function parseAidenRemoteChatAgentWorkflow(
  value: unknown,
  label: string,
): AidenRemoteChatAgentWorkflow {
  if (!isRecord(value)) {
    throw new Error(`${label} must be an object.`);
  }
  assertExactKeys(
    value,
    [
      "workflowId",
      "workflowLabel",
      "laneId",
      "laneLabel",
      "laneIndex",
      "stageKey",
      "stageIndex",
      "stageCount",
      "laneStatus",
      "blockedByStageKey",
      "isolation",
    ],
    label,
  );
  const workflowId = boundedText(
    value.workflowId,
    `${label} workflowId`,
    MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  );
  if (!isSafeSubagentIdentifier(workflowId)) {
    throw new Error(`${label} workflowId must be a safe identifier.`);
  }
  const laneId = boundedText(value.laneId, `${label} laneId`, MAX_SUBAGENT_WORKFLOW_ID_CHARS);
  if (!isSafeSubagentIdentifier(laneId)) {
    throw new Error(`${label} laneId must be a safe identifier.`);
  }
  const stageKey = boundedText(value.stageKey, `${label} stageKey`, MAX_SUBAGENT_WORKFLOW_ID_CHARS);
  if (!isSafeSubagentIdentifier(stageKey)) {
    throw new Error(`${label} stageKey must be a safe identifier.`);
  }
  const laneIndex = nonNegativeIntegerField(value, "laneIndex", label);
  if (laneIndex >= MAX_SUBAGENT_WORKFLOW_LANES) {
    throw new Error(`${label} laneIndex out of range.`);
  }
  const stageCount = nonNegativeIntegerField(value, "stageCount", label);
  if (stageCount < 1 || stageCount > MAX_SUBAGENT_WORKFLOW_STAGES_PER_LANE) {
    throw new Error(`${label} stageCount out of range.`);
  }
  const stageIndex = nonNegativeIntegerField(value, "stageIndex", label);
  if (stageIndex >= stageCount) {
    throw new Error(`${label} stageIndex must be less than stageCount.`);
  }
  if (!isSubagentWorkflowLaneStatus(value.laneStatus)) {
    throw new Error(`${label} laneStatus must be a valid workflow lane status.`);
  }
  const workflowLabel = optionalBoundedText(
    value,
    "workflowLabel",
    `${label} workflowLabel`,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  );
  const laneLabel = optionalBoundedText(
    value,
    "laneLabel",
    `${label} laneLabel`,
    MAX_SUBAGENT_WORKFLOW_LABEL_CHARS,
  );
  const blockedByStageKey = optionalBoundedText(
    value,
    "blockedByStageKey",
    `${label} blockedByStageKey`,
    MAX_SUBAGENT_WORKFLOW_ID_CHARS,
  );
  if (blockedByStageKey !== undefined && !isSafeSubagentIdentifier(blockedByStageKey)) {
    throw new Error(`${label} blockedByStageKey must be a safe identifier.`);
  }
  let isolation: SubagentWorkflowIsolation | undefined;
  if (hasOwn(value, "isolation")) {
    if (!isSubagentWorkflowIsolation(value.isolation)) {
      throw new Error(`${label} isolation must be "shared" or "lane-worktree".`);
    }
    isolation = value.isolation;
  }
  return {
    workflowId,
    ...(workflowLabel === undefined ? {} : { workflowLabel }),
    laneId,
    ...(laneLabel === undefined ? {} : { laneLabel }),
    laneIndex,
    stageKey,
    stageIndex,
    stageCount,
    laneStatus: value.laneStatus,
    ...(blockedByStageKey === undefined ? {} : { blockedByStageKey }),
    ...(isolation === undefined ? {} : { isolation }),
  };
}

function parseAidenRemoteChatPreviousTurns(
  value: Record<string, unknown>,
  label: string,
  currentTurnId: string | undefined,
): AidenRemoteChatPreviousTurn[] | undefined {
  if (!hasOwn(value, "previousTurns")) return undefined;
  if (
    !Array.isArray(value.previousTurns) ||
    value.previousTurns.length > AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS
  ) {
    throw new Error(
      `${label} previousTurns must be a bounded array of at most ${AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS} entries.`,
    );
  }
  const previousTurns = value.previousTurns.map((entry, index) => {
    const entryLabel = `${label} previousTurns[${index}]`;
    if (!isRecord(entry)) throw new Error(`${entryLabel} must be an object.`);
    assertExactKeys(entry, ["turnId", "startedAt"], entryLabel);
    return {
      turnId: progressIdentifier(entry, "turnId", entryLabel),
      startedAt: progressTimestamp(entry, "startedAt", entryLabel),
    };
  });
  if (new Set(previousTurns.map((turn) => turn.turnId)).size !== previousTurns.length) {
    throw new Error(`${label} previousTurns turnIds must be unique.`);
  }
  if (currentTurnId !== undefined && previousTurns.some((turn) => turn.turnId === currentTurnId)) {
    throw new Error(`${label} previousTurns must exclude the current turn.`);
  }
  for (let index = 1; index < previousTurns.length; index += 1) {
    const prior = previousTurns[index - 1]!;
    const current = previousTurns[index]!;
    if (
      compareStrictRfc3339(
        prior.startedAt,
        `${label} previousTurns[${index - 1}] startedAt`,
        current.startedAt,
        `${label} previousTurns[${index}] startedAt`,
      ) < 0
    ) {
      throw new Error(`${label} previousTurns must be ordered newest-first.`);
    }
  }
  return previousTurns;
}

/**
 * Strict parser for the public delegated-agent roster. The roster is a
 * bounded projection of renderer-safe child-run state; private run/session/
 * group/generation/child/workspace identifiers and content fields never
 * cross this boundary.
 */
export function parseAidenRemoteChatAgentRoster(
  value: unknown,
  label = "Chat agent roster",
): AidenRemoteChatAgentRoster {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertNoPrivateChildProjectionFields(value, label);
  assertExactKeys(
    value,
    [
      "version",
      "chatId",
      "turnId",
      "previousTurns",
      "availability",
      "unavailableReason",
      "epoch",
      "revision",
      "updatedAt",
      "agents",
    ],
    label,
  );
  if (value.version !== AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION) {
    throw new Error(`${label} has an unsupported version.`);
  }
  const chatId = assertBoundedString(value, "chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  const availability = enumMember(
    value.availability,
    ["ready", "unavailable"] as const,
    `${label} availability`,
  );
  const turnId = hasOwn(value, "turnId") ? progressIdentifier(value, "turnId", label) : undefined;
  const previousTurns = parseAidenRemoteChatPreviousTurns(value, label, turnId);
  const epoch = progressIdentifier(
    value,
    "epoch",
    label,
    AIDEN_REMOTE_CHAT_PROGRESS_EPOCH_MAX_LENGTH,
  );
  const revision = requiredInteger(value, "revision");
  if (revision < 1) throw new Error(`${label} revision must be a positive integer.`);
  const updatedAt = progressTimestamp(value, "updatedAt", label);
  if (!Array.isArray(value.agents) || value.agents.length > AIDEN_REMOTE_CHAT_MAX_AGENTS) {
    throw new Error(`${label} agents must be a bounded array.`);
  }
  const agents = value.agents.map((agent) => parseAidenRemoteChatAgent(agent, label));
  const agentIds = new Set(agents.map((agent) => agent.agentId));
  if (agentIds.size !== agents.length) {
    throw new Error(`${label} agent ids must be unique.`);
  }
  for (const agent of agents) {
    if (agent.parentAgentId !== undefined && !agentIds.has(agent.parentAgentId)) {
      throw new Error(`${label} agent parent must appear in the same roster.`);
    }
  }
  const base = {
    version: AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION,
    chatId,
    ...(turnId === undefined ? {} : { turnId }),
    ...(previousTurns === undefined ? {} : { previousTurns }),
    epoch,
    revision,
    updatedAt,
  };
  if (availability === "ready") {
    if (hasOwn(value, "unavailableReason")) {
      throw new Error(`${label} unavailableReason is only valid when unavailable.`);
    }
    if (agents.length > 0 && turnId === undefined) {
      throw new Error(`${label} turnId is required while agents are listed.`);
    }
    return { ...base, availability, agents };
  }
  const unavailableReason = enumMember(
    value.unavailableReason,
    AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS,
    `${label} unavailableReason`,
  );
  if (agents.length !== 0) {
    throw new Error(`${label} agents must be empty when unavailable.`);
  }
  return { ...base, availability, unavailableReason, agents: [] };
}

export function parseAidenRemoteAgentSteerRequest(
  value: unknown,
  label = "Agent steer request",
): AidenRemoteAgentSteerRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["instruction"], label);
  const instruction = value.instruction;
  if (
    typeof instruction !== "string" ||
    instruction.length > AIDEN_REMOTE_AGENT_STEER_MAX_CHARS ||
    instruction.includes("\0")
  ) {
    throw new Error(
      `${label} instruction must be 1..${AIDEN_REMOTE_AGENT_STEER_MAX_CHARS} non-empty characters.`,
    );
  }
  const normalized = normalizeSubagentModelText(instruction);
  if (
    normalized.trim().length === 0 ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0 ||
    normalized.length > AIDEN_REMOTE_AGENT_STEER_MAX_CHARS
  ) {
    throw new Error(
      `${label} instruction must be 1..${AIDEN_REMOTE_AGENT_STEER_MAX_CHARS} non-empty characters.`,
    );
  }
  return { instruction: normalized };
}

export function parseAidenRemoteAgentDiscardWorktreeRequest(
  value: unknown,
  label = "Agent discard worktree request",
): AidenRemoteAgentDiscardWorktreeRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["confirmed"], label);
  if (value.confirmed !== true) {
    throw new Error(`${label} requires confirmed: true.`);
  }
  return { confirmed: true };
}

export function parseAidenRemoteAgentQuestionAnswerRequest(
  value: unknown,
  label = "Agent question answer request",
): AidenRemoteAgentQuestionAnswerRequest {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  for (const key of Object.keys(value)) {
    if (AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key)) {
      throw new Error(`${label} contains a forbidden wire field.`);
    }
  }
  assertExactKeys(value, ["reply"], label);
  const reply = value.reply;
  if (
    typeof reply !== "string" ||
    reply.length > AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS ||
    reply.includes("\0")
  ) {
    throw new Error(
      `${label} reply must be 1..${AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters.`,
    );
  }
  const normalized = normalizeSubagentModelText(reply);
  if (
    normalized.trim().length === 0 ||
    sanitizeSubagentSnapshotText(normalized).trim().length === 0 ||
    normalized.length > AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS
  ) {
    throw new Error(
      `${label} reply must be 1..${AIDEN_REMOTE_AGENT_QUESTION_REPLY_MAX_CHARS} non-empty characters.`,
    );
  }
  return { reply: normalized };
}
