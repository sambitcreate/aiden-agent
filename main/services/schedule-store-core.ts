import { randomUUID } from "node:crypto";
import path from "node:path";
import { Cron } from "croner";
import { migrateLegacyPiProviderId } from "../../renderer/shared/google-provider.js";
import {
  normalizeScheduledScriptBinding,
  scheduledTaskScriptName,
  SCRIPT_REVIEW_REQUIRED,
} from "./schedule-script-policy.js";
import {
  ASSISTANT_SCHEDULE_EXECUTION_PROFILE,
  assertAssistantScheduleExecutionBoundary,
  assertSafeScheduledPrompt,
  validateScheduledMcpServerIds,
} from "./schedule-guard.js";
import type {
  ScheduledCodemodeBinding,
  ScheduledRun,
  ScheduledRunResult,
  ScheduledRunSkipReason,
  ScheduledTask,
  ScheduledTaskInput,
} from "./types.js";
import type { ScheduledTask as RendererScheduledTask } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import { validateScheduledMcpServerBindings } from "./schedule-mcp-binding.js";
import { acpHarnessUnavailableReason } from "../../renderer/shared/acp-harness.js";
import { parseBotRoutineFailure } from "../../renderer/shared/bot-routine-failure.js";
import { parseBotRoutineApprovedReadActions } from "../../renderer/shared/bot-routine-read-scope.js";
import { parseBotRoutineTiming } from "./bot-routines-port.js";
import {
  botRoutineCron,
  parseBotRoutineDate,
  parseBotRoutineSchedule,
  type BotRoutineSchedule,
} from "../../renderer/shared/bot-routine-schedule.js";
import { isPathSafeBotCapabilityId } from "../../renderer/shared/bot-capabilities.js";
import { BOT_LIMITS } from "../../renderer/shared/bots.js";
import {
  SCHEDULED_TASK_TIME_LIMITS,
  TASK_CONNECTOR_NEEDS_SOURCE,
  parseScheduledTaskPrecheck,
  parseScheduledTaskTrigger,
  type ScheduledTaskCodemodePrecheck,
  type ScheduledTaskTrigger,
} from "../../renderer/shared/scheduled-task-trigger.js";
import type { ListRunsFinishedSinceOptions, ScheduleRunLedger } from "./schedule-run-ledger.js";

export const RUNS_PER_TASK = 50;
const STORED_OUTPUT_LIMIT = 64 * 1024;
const STORED_ERROR_LIMIT = 4 * 1024;

interface Persistence<T> {
  load(): Promise<T>;
  update<R>(mutation: (draft: T) => R | Promise<R>, isCurrent?: () => boolean): Promise<R>;
}

function isScheduleRunLedger(
  runs: Persistence<unknown[]> | ScheduleRunLedger,
): runs is ScheduleRunLedger {
  return typeof (runs as ScheduleRunLedger).recordRun === "function";
}

function finiteTimestamp(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

function parseFiniteTimestamp(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new Error(`${label} must be a valid timestamp.`);
  }
  return value;
}

function triggerCodemodeCode(trigger: ScheduledTaskTrigger | undefined): string | undefined {
  if (trigger?.kind === "watch" && trigger.source.type === "codemode") {
    return trigger.source.code;
  }
  if (trigger?.kind === "mcp_event" && trigger.code !== undefined) {
    return trigger.code;
  }
  return undefined;
}

function assertSubMinuteCodemodeWatchExpiry(
  trigger: ScheduledTaskTrigger | undefined,
  expiresAt: number | undefined,
): void {
  if (
    trigger?.kind === "watch" &&
    trigger.source.type === "codemode" &&
    trigger.everySeconds !== undefined &&
    trigger.everySeconds < 60 &&
    expiresAt === undefined
  ) {
    throw new Error("A sub-minute codemode watch requires an expiresAt deadline.");
  }
}

export function normalizeScheduledCodemodeBinding(
  value: unknown,
): ScheduledCodemodeBinding | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (
    !Object.keys(record).every(
      (key) => key === "digest" || key === "approvedTools" || key === "approvedAt",
    ) ||
    typeof record.digest !== "string" ||
    !record.digest.trim() ||
    record.digest.length > 128 ||
    record.digest.includes("\0") ||
    !Array.isArray(record.approvedTools) ||
    record.approvedTools.length > 64 ||
    !record.approvedTools.every(
      (tool) => typeof tool === "string" && tool.trim().length > 0 && tool.length <= 200,
    ) ||
    typeof record.approvedAt !== "number" ||
    !Number.isSafeInteger(record.approvedAt) ||
    record.approvedAt < 0
  ) {
    return undefined;
  }
  return {
    digest: record.digest.trim(),
    approvedTools: [...new Set(record.approvedTools.map((tool) => tool.trim()))],
    approvedAt: record.approvedAt,
  };
}

/** Strip main-only bindings, fingerprints, and Bot routine state before projecting a task to renderer surfaces. */
export function projectScheduledTaskForRenderer(task: ScheduledTask): RendererScheduledTask {
  const {
    pendingRoutineFires: _pendingRoutineFires,
    enabledAt: _enabledAt,
    providerFingerprint: _providerFingerprint,
    scriptBinding: _scriptBinding,
    codemodeBinding: _codemodeBinding,
    precheckBinding: _precheckBinding,
    mcpServerBindings: _mcpServerBindings,
    botId: _botId,
    routineSchedule: _routineSchedule,
    sourceProposalId: _sourceProposalId,
    wakeUp: _wakeUp,
    approvedReadActions: _approvedReadActions,
    modelAuthoredPrompt: _modelAuthoredPrompt,
    failurePausedAt: _failurePausedAt,
    ...projected
  } = task;
  return projected;
}

function isWakeUpMarker(value: unknown): value is NonNullable<ScheduledTask["wakeUp"]> {
  return (
    !!value &&
    typeof value === "object" &&
    !Array.isArray(value) &&
    finiteTimestamp((value as { setAt?: unknown }).setAt) !== undefined
  );
}

function nextTaskRevision(timestamp: number, previous?: number): number {
  return previous === undefined ? timestamp : Math.max(timestamp, previous + 1);
}

export function systemTimezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

const VALIDATED_TIMEZONE_CACHE_LIMIT = 256;
const validatedTimezones = new Set<string>();
const VALIDATED_CRON_CACHE_LIMIT = 512;
const validatedStoredCrons = new Set<string>();

export function validateTimezone(value: string): string {
  const trimmed = value.trim();
  if (trimmed && validatedTimezones.has(trimmed)) return trimmed;
  const timezone = trimmed || systemTimezone();
  try {
    Intl.DateTimeFormat("en-US", { timeZone: timezone }).format(0);
  } catch {
    throw new Error(`Unknown timezone "${timezone}".`);
  }
  if (trimmed) {
    if (validatedTimezones.size >= VALIDATED_TIMEZONE_CACHE_LIMIT) validatedTimezones.clear();
    validatedTimezones.add(trimmed);
  }
  return timezone;
}

export function nextScheduledRun(cron: string, timezone: string, from = new Date()): number {
  const expression = cron.trim();
  if (!expression) throw new Error("A cron schedule is required.");
  let job: Cron;
  try {
    job = new Cron(expression, {
      paused: true,
      timezone: validateTimezone(timezone),
      mode: "5-or-6-parts",
    });
  } catch (error) {
    throw new Error(error instanceof Error ? error.message : "Invalid cron schedule.");
  }
  try {
    const next = job.nextRun(from);
    if (!next) throw new Error("This schedule has no future run.");
    return next.getTime();
  } finally {
    job.stop();
  }
}

function validateStoredCronSchedule(cron: string, timezone: string): void {
  const trimmedTimezone = timezone.trim();
  const cacheKey = trimmedTimezone ? `${cron}\0${trimmedTimezone}` : "";
  if (cacheKey && validatedStoredCrons.has(cacheKey)) return;
  nextScheduledRun(cron, timezone);
  if (cacheKey) {
    if (validatedStoredCrons.size >= VALIDATED_CRON_CACHE_LIMIT) validatedStoredCrons.clear();
    validatedStoredCrons.add(cacheKey);
  }
}

export function nextScheduledRuns(
  cron: string,
  timezone: string,
  count: number,
  from = new Date(),
): number[] {
  const requested = Math.max(0, Math.min(10, Math.floor(count)));
  const job = new Cron(cron.trim(), {
    paused: true,
    timezone: validateTimezone(timezone),
    mode: "5-or-6-parts",
  });
  try {
    return job.nextRuns(requested, from).map((date) => date.getTime());
  } finally {
    job.stop();
  }
}

/**
 * The trigger a task carries: watches only start "Ask Aiden" tasks of the
 * person's own, never a Bot routine, and a script watch runs a script
 * unattended, so it needs Full access like a script task.
 */
function assertTriggerShape(
  trigger: ScheduledTaskTrigger,
  task: { botId?: string; mode: string; permission: string },
): void {
  if (task.botId !== undefined) throw new Error("A Bot routine can't have a task trigger.");
  if (task.mode !== "llm")
    throw new Error(
      "A task that runs when something changes asks Aiden. Use a script watch to check with a script.",
    );
  if (trigger.kind === "watch" && trigger.source.type === "script" && task.permission !== "full") {
    throw new Error("A script watch runs a script unattended, so the task needs Full permission.");
  }
}

/** A Find sources choice is only ever swapped for a binding in main; it is never stored. */
function storedTrigger(trigger: ScheduledTaskTrigger): ScheduledTaskTrigger {
  if (trigger.kind !== "connector" || trigger.sourceChoiceId === undefined) return trigger;
  const { sourceChoiceId: _choice, ...rest } = trigger;
  return rest;
}

/** A task that posts into a chat runs at most this often. */
export const MIN_CHAT_TASK_INTERVAL_MS = 15 * 60 * 1000;
/** How many upcoming runs the chat cadence floor checks. */
const CHAT_TASK_CADENCE_RUNS = 5;

/**
 * Refuse a schedule that would post into a chat more often than every 15
 * minutes, measured over the gaps before each of the next 5 runs.
 */
export function assertChatTaskCadence(cron: string, timezone: string, from = new Date()): void {
  const runs = nextScheduledRuns(cron, timezone, CHAT_TASK_CADENCE_RUNS + 1, from);
  for (let index = 1; index < runs.length; index += 1) {
    if (runs[index]! - runs[index - 1]! < MIN_CHAT_TASK_INTERVAL_MS) {
      throw new Error(
        "A task that posts into a chat can run at most every 15 minutes. Choose a slower schedule, or let it run in its own chat.",
      );
    }
  }
}

export function validateScriptName(value: string): string {
  const script = value;
  if (
    !script ||
    script !== script.trim() ||
    [...script].some(
      (character) => character.charCodeAt(0) < 32 || character.charCodeAt(0) === 127,
    ) ||
    script.startsWith(".") ||
    /\.(?:pem|key|p12|pfx|jks|keystore)$/iu.test(script) ||
    script.length > 255 ||
    script === "." ||
    script === ".." ||
    script.includes("/") ||
    script.includes("\\") ||
    script.includes("\0")
  ) {
    throw new Error("Script must be a single file name from an allowed .aiden/scripts folder.");
  }
  return script;
}

function assertScriptBindingPresent(task: ScheduledTask): void {
  const scriptName = scheduledTaskScriptName(task);
  if (
    scriptName !== undefined &&
    (!task.scriptBinding || path.basename(task.scriptBinding.selection) !== scriptName)
  ) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
}

function cleanOptional(value: string | undefined, limit = 512): string | undefined {
  const trimmed = value?.trim();
  return trimmed ? trimmed.slice(0, limit) : undefined;
}

function yearIn(timestamp: number, timezone: string): number {
  const year = new Intl.DateTimeFormat("en-US", { timeZone: timezone, year: "numeric" })
    .formatToParts(new Date(timestamp))
    .find((part) => part.type === "year")?.value;
  return Number(year);
}

/**
 * Bot routines run inside their Bot's own conversation with the Bot's model,
 * access, and tools; the generic workspace, script, MCP, provider, and
 * Assistant fields would grant a second authority, so they are refused.
 */
function assertBotRoutineShape(task: {
  botId: string;
  mode: string;
  workspaceId?: string;
  script?: string;
  mcpServerIds?: readonly string[];
  mcpServerBindings?: readonly unknown[];
  executionProfile?: string;
  providerId?: string;
  model?: string;
  providerFingerprint?: string;
  cron: string;
  routineSchedule: BotRoutineSchedule;
}): void {
  if (!isPathSafeBotCapabilityId(task.botId, BOT_LIMITS.idChars)) {
    throw new Error("Invalid routine Bot.");
  }
  if (
    task.mode !== "llm" ||
    task.workspaceId !== undefined ||
    task.script !== undefined ||
    (task.mcpServerIds?.length ?? 0) > 0 ||
    (task.mcpServerBindings?.length ?? 0) > 0 ||
    task.executionProfile !== undefined ||
    task.providerId !== undefined ||
    task.model !== undefined ||
    task.providerFingerprint !== undefined
  ) {
    throw new Error("A Bot routine only carries a message for its Bot.");
  }
  if (task.cron !== botRoutineCron(task.routineSchedule)) {
    throw new Error("The routine schedule does not match its timing.");
  }
}

function observeQueuedRetries(fires: ScheduledTask["pendingRoutineFires"]) {
  return fires?.map((fire) => (fire.retry ? { ...fire, observeOnly: true as const } : fire));
}

function normalizeInput(
  input: ScheduledTaskInput,
  existing: ScheduledTask | undefined,
  now: number,
): ScheduledTask {
  const name = input.name.trim().slice(0, 120);
  if (!name) throw new Error("Task name is required.");
  if (input.mode !== "llm" && input.mode !== "script") throw new Error("Invalid task mode.");
  const timezone = validateTimezone(input.timezone ?? existing?.timezone ?? systemTimezone());
  if (input.botId !== undefined && existing && existing.botId !== input.botId) {
    throw new Error("A routine cannot move to another Bot.");
  }
  const botId = existing?.botId ?? input.botId;
  if (botId === undefined && input.routineSchedule !== undefined) {
    throw new Error("Only Bot routines use a routine schedule.");
  }
  const routineSchedule =
    botId === undefined
      ? undefined
      : parseBotRoutineSchedule(input.routineSchedule ?? existing?.routineSchedule);
  // Undefined keeps the saved trigger (callers that don't know triggers never
  // drop one); null removes it, so the task runs on its cron again.
  const trigger =
    input.trigger === null
      ? undefined
      : input.trigger !== undefined
        ? storedTrigger(parseScheduledTaskTrigger(input.trigger))
        : existing?.trigger;
  const runAt =
    input.runAt === null
      ? undefined
      : input.runAt !== undefined
        ? parseFiniteTimestamp(input.runAt, "One-shot run time")
        : existing?.runAt;
  if (trigger && runAt !== undefined) {
    throw new Error("A scheduled task cannot have both a trigger and a one-shot run time.");
  }
  if (botId !== undefined && runAt !== undefined) {
    throw new Error("A Bot routine uses routineSchedule instead of a one-shot run time.");
  }
  const expiresAt =
    input.expiresAt === null
      ? undefined
      : input.expiresAt !== undefined
        ? parseFiniteTimestamp(input.expiresAt, "Expiry time")
        : existing?.expiresAt;
  const cron =
    trigger || runAt !== undefined
      ? ""
      : routineSchedule
        ? botRoutineCron(routineSchedule)
        : input.cron.trim();
  const enabled = input.enabled ?? existing?.enabled ?? true;
  if (runAt !== undefined) {
    if (runAt > now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
      throw new Error("One-shot run time cannot be more than one year ahead.");
    }
    const mustBeFuture = existing === undefined || enabled || runAt !== existing.runAt;
    if (mustBeFuture && runAt <= now) {
      throw new Error("One-shot run time must be in the future.");
    }
  }
  if (expiresAt !== undefined) {
    if (expiresAt > now + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
      throw new Error("Expiry time cannot be more than one year ahead.");
    }
    if (enabled && expiresAt <= now) {
      throw new Error("Expiry time must be in the future.");
    }
    if (runAt !== undefined && expiresAt < runAt) {
      throw new Error("Expiry time must be at or after the one-shot run time.");
    }
  }
  assertSubMinuteCodemodeWatchExpiry(trigger, expiresAt);
  if (
    trigger?.kind === "watch" &&
    trigger.source.type === "codemode" &&
    trigger.everySeconds !== undefined &&
    trigger.everySeconds < 60 &&
    expiresAt !== undefined &&
    expiresAt > now + 24 * 60 * 60_000
  ) {
    throw new Error("Sub-minute codemode watches must stop automatically within 24 hours.");
  }
  const precheck: ScheduledTaskCodemodePrecheck | undefined =
    input.precheck === null
      ? undefined
      : input.precheck !== undefined
        ? parseScheduledTaskPrecheck(input.precheck)
        : existing?.precheck;
  if (precheck !== undefined) {
    if (input.mode !== "llm") {
      throw new Error("Only Ask Aiden tasks can use a codemode pre-check.");
    }
    if (trigger !== undefined) {
      throw new Error("A trigger task cannot use a codemode pre-check.");
    }
  }
  const prompt = input.mode === "llm" ? cleanOptional(input.prompt, 32 * 1024) : undefined;
  const script = input.mode === "script" ? validateScriptName(input.script ?? "") : undefined;
  if (input.mode === "llm" && !prompt) throw new Error("LLM tasks require a prompt.");
  const harnessReason =
    input.mode === "llm" ? acpHarnessUnavailableReason(input.providerId) : undefined;
  if (harnessReason) throw new Error(harnessReason);
  if (prompt) assertSafeScheduledPrompt(prompt);
  if (
    input.permission !== undefined &&
    input.permission !== "read-only" &&
    input.permission !== "full"
  ) {
    throw new Error("Invalid scheduled task permission.");
  }
  if (input.mode === "script" && input.permission !== "full") {
    throw new Error("Script tasks require Full permission because scripts can change the system.");
  }
  if (
    input.executionProfile !== undefined &&
    input.executionProfile !== ASSISTANT_SCHEDULE_EXECUTION_PROFILE
  ) {
    throw new Error("Invalid scheduled task execution profile.");
  }
  const workspaceId = cleanOptional(input.workspaceId);
  const permission = input.permission ?? existing?.permission ?? "read-only";
  const mcpServerIds =
    input.mcpServerIds === undefined
      ? existing?.mcpServerIds
      : validateScheduledMcpServerIds(input.mcpServerIds);
  const mcpServerBindings =
    input.mcpServerBindings === undefined
      ? existing?.mcpServerBindings
      : validateScheduledMcpServerBindings(input.mcpServerBindings);
  if ((mcpServerIds?.length ?? 0) > 0 && input.mode !== "llm") {
    throw new Error("Only Ask Aiden tasks can use MCP servers.");
  }
  if ((mcpServerIds?.length ?? 0) > 0 && permission !== "full") {
    throw new Error("MCP-enabled scheduled tasks require Full permission.");
  }
  const executionProfile = input.executionProfile ?? existing?.executionProfile;
  if (input.webSearchEnabled !== undefined && typeof input.webSearchEnabled !== "boolean") {
    throw new Error("Invalid scheduled task Web Search authority.");
  }
  const webSearchEnabled =
    input.mode === "llm" && executionProfile === undefined
      ? (input.webSearchEnabled ?? existing?.webSearchEnabled ?? false)
      : false;
  const mainOwnedAssistantUpdate = input.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE;
  const providerId =
    existing?.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE && !mainOwnedAssistantUpdate
      ? existing.providerId
      : cleanOptional(input.providerId);
  const model =
    existing?.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE && !mainOwnedAssistantUpdate
      ? existing.model
      : cleanOptional(input.model);
  const providerFingerprint =
    existing?.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE && !mainOwnedAssistantUpdate
      ? existing.providerFingerprint
      : cleanOptional(input.providerFingerprint, 64);
  assertAssistantScheduleExecutionBoundary({
    executionProfile,
    mode: input.mode,
    permission,
    script,
    workspaceId,
    mcpServerIds,
    mcpServerBindings,
    providerId,
    model,
    providerFingerprint,
    webSearchEnabled,
  });
  if (botId !== undefined && routineSchedule) {
    assertBotRoutineShape({
      botId,
      mode: input.mode,
      workspaceId,
      script,
      mcpServerIds,
      mcpServerBindings,
      executionProfile,
      providerId,
      model,
      providerFingerprint,
      cron,
      routineSchedule,
    });
  }
  const permissionForTrigger = input.mode === "script" ? "full" : permission;
  if (trigger)
    assertTriggerShape(trigger, { botId, mode: input.mode, permission: permissionForTrigger });
  const triggerScript =
    trigger?.kind === "watch" && trigger.source.type === "script"
      ? validateScriptName(trigger.source.script)
      : undefined;
  const boundScriptName = script ?? triggerScript;
  const scriptBinding =
    boundScriptName !== undefined
      ? normalizeScheduledScriptBinding(input.scriptBinding)
      : undefined;
  if (
    boundScriptName !== undefined &&
    (!scriptBinding || path.basename(scriptBinding.selection) !== boundScriptName)
  ) {
    throw new Error(SCRIPT_REVIEW_REQUIRED);
  }
  const currentTriggerCodemode = triggerCodemodeCode(trigger);
  const existingTriggerCodemode = triggerCodemodeCode(existing?.trigger);
  let codemodeBinding: ScheduledCodemodeBinding | undefined;
  if (currentTriggerCodemode !== undefined) {
    if (input.codemodeBinding !== undefined) {
      codemodeBinding = normalizeScheduledCodemodeBinding(input.codemodeBinding);
      if (!codemodeBinding) throw new Error("Invalid codemode binding.");
    } else if (existingTriggerCodemode === currentTriggerCodemode) {
      codemodeBinding = existing?.codemodeBinding;
    }
  }
  let precheckBinding: ScheduledCodemodeBinding | undefined;
  if (precheck !== undefined) {
    if (input.precheckBinding !== undefined) {
      precheckBinding = normalizeScheduledCodemodeBinding(input.precheckBinding);
      if (!precheckBinding) throw new Error("Invalid pre-check binding.");
    } else if (existing?.precheck?.code === precheck.code) {
      precheckBinding = existing?.precheckBinding;
    }
  }
  // A trigger task has no cron: it runs when its trigger sees a change.
  let nextRunAt: number | undefined;
  if (enabled && !trigger) {
    if (expiresAt !== undefined && now >= expiresAt) {
      nextRunAt = undefined;
    } else if (runAt !== undefined) {
      nextRunAt = runAt > now ? runAt : undefined;
    } else {
      const next = nextScheduledRun(cron, timezone, new Date(now));
      nextRunAt = expiresAt !== undefined && next > expiresAt ? undefined : next;
    }
  }
  if (
    routineSchedule?.kind === "once" &&
    nextRunAt !== undefined &&
    yearIn(nextRunAt, timezone) !== parseBotRoutineDate(routineSchedule.date).year
  ) {
    throw new Error("Pick a time in the future for this routine.");
  }
  // Set once, when the schedule tool creates a task from a chat; every later
  // save (desktop editor, phone, tool update) keeps it. Bot routines never post into a chat.
  // A task moved to another project no longer belongs in its old chat.
  const originChatId =
    botId !== undefined
      ? undefined
      : existing
        ? workspaceId === existing.workspaceId
          ? existing.originChatId
          : undefined
        : cleanOptional(input.originChatId, 200);
  // Triggers and one-shot tasks don't use the cron floor: the chat's hourly task-run share and
  // the trigger's own gap bound how often they post.
  if (originChatId && !trigger && runAt === undefined) {
    assertChatTaskCadence(cron, timezone, new Date(now));
  }
  const completedAt = !enabled ? existing?.completedAt : undefined;
  const retiredRetries =
    existing &&
    (!enabled ||
      !existing.enabled ||
      existing.prompt !== prompt ||
      existing.cron !== cron ||
      existing.timezone !== timezone);
  const pending = retiredRetries
    ? observeQueuedRetries(existing.pendingRoutineFires)
    : existing?.pendingRoutineFires;
  return {
    id: existing?.id ?? cleanOptional(input.id, 160) ?? randomUUID(),
    name,
    enabled,
    mode: input.mode,
    cron,
    timezone,
    nextRunAt,
    ...(botId !== undefined && pending?.length ? { pendingRoutineFires: pending } : {}),
    lastRunAt: existing?.lastRunAt,
    workspaceId,
    providerId,
    model,
    providerFingerprint,
    prompt,
    script,
    ...(scriptBinding ? { scriptBinding } : {}),
    ...(codemodeBinding ? { codemodeBinding } : {}),
    ...(precheckBinding ? { precheckBinding } : {}),
    permission,
    mcpServerIds,
    mcpServerBindings,
    executionProfile,
    webSearchEnabled,
    chatId: workspaceId === existing?.workspaceId ? existing?.chatId : undefined,
    ...(originChatId ? { originChatId } : {}),
    ...(trigger ? { trigger } : {}),
    ...(runAt !== undefined ? { runAt } : {}),
    ...(expiresAt !== undefined ? { expiresAt } : {}),
    ...(completedAt !== undefined ? { completedAt } : {}),
    ...(precheck ? { precheck } : {}),
    ...(botId !== undefined ? { botId, routineSchedule } : {}),
    ...(botId !== undefined &&
    (existing && !existing.enabled && enabled ? now : existing?.enabledAt) !== undefined
      ? { enabledAt: existing && !existing.enabled && enabled ? now : existing!.enabledAt }
      : {}),
    // Set once, when a Bot proposal is accepted; never changed by an edit.
    ...(botId !== undefined && (existing?.sourceProposalId ?? input.sourceProposalId) !== undefined
      ? { sourceProposalId: existing?.sourceProposalId ?? input.sourceProposalId }
      : {}),
    // Set once, when the Bot sets a wake-up; an edit never adds or removes it.
    ...(botId !== undefined && isWakeUpMarker(existing ? existing.wakeUp : input.wakeUp)
      ? { wakeUp: existing ? existing.wakeUp : input.wakeUp }
      : {}),
    ...(botId !== undefined && !isWakeUpMarker(existing ? existing.wakeUp : input.wakeUp)
      ? (() => {
          const promptChanged = existing !== undefined && existing.prompt !== prompt;
          const nextReads =
            input.approvedReadActions !== undefined
              ? input.approvedReadActions
              : promptChanged
                ? undefined
                : existing?.approvedReadActions;
          const parsedReads = parseBotRoutineApprovedReadActions(nextReads);
          const modelAuthoredPrompt =
            input.modelAuthoredPrompt !== undefined
              ? input.modelAuthoredPrompt === true
              : existing?.modelAuthoredPrompt === true;
          return {
            ...(parsedReads ? { approvedReadActions: parsedReads } : {}),
            ...(modelAuthoredPrompt ? { modelAuthoredPrompt: true } : {}),
          };
        })()
      : {}),
    notify: input.notify ?? existing?.notify ?? true,
    lastResult: existing?.lastResult,
    // "Needs its source" belongs to a connected-app task; saving it as anything else clears it.
    lastError:
      (existing?.lastError === TASK_CONNECTOR_NEEDS_SOURCE && trigger?.kind !== "connector") ||
      (boundScriptName !== undefined && scriptBinding)
        ? undefined
        : existing?.lastError,
    // Turning a chat task back on starts a new count of failed runs.
    ...(botId === undefined &&
    (existing && !existing.enabled && enabled ? now : existing?.failurePausedAt) !== undefined
      ? {
          failurePausedAt:
            existing && !existing.enabled && enabled ? now : existing!.failurePausedAt,
        }
      : {}),
    createdAt: existing?.createdAt ?? now,
    updatedAt: nextTaskRevision(now, existing?.updatedAt),
  };
}

function isRunResult(value: unknown): value is ScheduledRunResult {
  return (
    value === "success" ||
    value === "error" ||
    value === "silent" ||
    value === "blocked" ||
    value === "skipped"
  );
}

function isSkipReason(value: unknown): value is ScheduledRunSkipReason {
  return (
    value === "bot_paused" ||
    value === "duplicate" ||
    value === "paused_by_person" ||
    value === "chat_busy" ||
    value === "chat_budget" ||
    value === "too_late" ||
    value === "precheck_silent" ||
    value === "expired"
  );
}

/** The request id of a failed fire's delayed retry. */
export function botRoutineRetryRequestId(failedRunId: string, attempt: 1 | 2): string {
  return `${failedRunId.replace(/:retry-[12]$/u, "")}:retry-${attempt}`;
}

function storedRoutineRetry(value: unknown, requestId: unknown, taskId: string): boolean {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const retry = value as Record<string, unknown>;
  return (
    Object.keys(retry).length === (retry.verifiedToolFree === true ? 3 : 2) &&
    (retry.attempt === 1 || retry.attempt === 2) &&
    typeof retry.failedRunId === "string" &&
    retry.failedRunId.length <= 200 &&
    retry.failedRunId.startsWith(`routine:${taskId}:`) &&
    requestId === botRoutineRetryRequestId(retry.failedRunId, retry.attempt)
  );
}

function storedRoutineFires(value: unknown, taskId: string): ScheduledTask["pendingRoutineFires"] {
  if (!Array.isArray(value)) return undefined;
  const fires = value.filter(
    (item): item is NonNullable<ScheduledTask["pendingRoutineFires"]>[number] => {
      if (!item || typeof item !== "object" || Array.isArray(item)) return false;
      const fire = item as Record<string, unknown>;
      return (
        Number.isSafeInteger(fire.fireTime) &&
        (fire.fireTime as number) >= 0 &&
        (fire.retry === undefined
          ? fire.requestId === `routine:${taskId}:${fire.fireTime}`
          : storedRoutineRetry(fire.retry, fire.requestId, taskId)) &&
        typeof fire.prompt === "string" &&
        fire.prompt.length <= 32 * 1024 &&
        typeof fire.name === "string" &&
        fire.name.length <= 120 &&
        (fire.routineTiming === undefined || parseRoutineTiming(fire.routineTiming) !== undefined)
      );
    },
  );
  return fires.length ? fires.slice(0, RUNS_PER_TASK) : undefined;
}

function parseRoutineTiming(value: unknown): ScheduledRun["routineTiming"] {
  try {
    return parseBotRoutineTiming(value);
  } catch {
    return undefined;
  }
}

function normalizeStoredTask(value: unknown): ScheduledTask | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const task = value as Record<string, unknown>;
  if (
    typeof task.id !== "string" ||
    !task.id ||
    typeof task.name !== "string" ||
    !task.name ||
    (task.mode !== "llm" && task.mode !== "script") ||
    typeof task.cron !== "string" ||
    typeof task.timezone !== "string" ||
    (task.permission !== "read-only" && task.permission !== "full") ||
    (task.executionProfile !== undefined &&
      task.executionProfile !== ASSISTANT_SCHEDULE_EXECUTION_PROFILE) ||
    (task.webSearchEnabled !== undefined && typeof task.webSearchEnabled !== "boolean") ||
    typeof task.createdAt !== "number" ||
    typeof task.updatedAt !== "number"
  ) {
    return null;
  }
  const workspaceId = typeof task.workspaceId === "string" ? task.workspaceId : undefined;
  const prompt = typeof task.prompt === "string" ? task.prompt : undefined;
  const script = typeof task.script === "string" ? task.script : undefined;
  const executionProfile =
    task.executionProfile === ASSISTANT_SCHEDULE_EXECUTION_PROFILE
      ? ASSISTANT_SCHEDULE_EXECUTION_PROFILE
      : undefined;
  const webSearchEnabled =
    task.mode === "llm" && executionProfile === undefined && task.webSearchEnabled === true;
  const providerId = typeof task.providerId === "string" ? task.providerId : undefined;
  const model = typeof task.model === "string" ? task.model : undefined;
  const providerFingerprint =
    typeof task.providerFingerprint === "string" ? task.providerFingerprint : undefined;
  let mcpServerIds: string[] | undefined;
  let mcpServerBindings: ScheduledTask["mcpServerBindings"];
  let scheduleError: string | undefined;
  // A routine whose Bot identity is unreadable can never be attributed to a
  // Bot or a workspace again; dropping it is safer than reviving it as a
  // generic workspace task.
  if (task.botId !== undefined && !isPathSafeBotCapabilityId(task.botId, BOT_LIMITS.idChars)) {
    return null;
  }
  const botId = typeof task.botId === "string" ? task.botId : undefined;
  let routineSchedule: BotRoutineSchedule | undefined;
  let trigger: ScheduledTaskTrigger | undefined;
  let scriptBinding: ScheduledTask["scriptBinding"];
  let codemodeBinding: ScheduledTask["codemodeBinding"];
  let precheckBinding: ScheduledTask["precheckBinding"];
  let runAt: number | undefined;
  let expiresAt: number | undefined;
  let precheck: ScheduledTaskCodemodePrecheck | undefined;
  const completedAt = finiteTimestamp(task.completedAt);
  try {
    if (task.trigger !== undefined) {
      trigger = storedTrigger(parseScheduledTaskTrigger(task.trigger));
      assertTriggerShape(trigger, { botId, mode: task.mode, permission: task.permission });
    }
    if (task.runAt !== undefined) {
      runAt = parseFiniteTimestamp(task.runAt, "One-shot run time");
      if (trigger) {
        throw new Error("A scheduled task cannot have both a trigger and a one-shot run time.");
      }
      if (botId !== undefined) {
        throw new Error("A Bot routine uses routineSchedule instead of a one-shot run time.");
      }
    }
    if (task.expiresAt !== undefined) {
      expiresAt = parseFiniteTimestamp(task.expiresAt, "Expiry time");
      if (runAt !== undefined && expiresAt < runAt) {
        throw new Error("Expiry time must be at or after the one-shot run time.");
      }
    }
    assertSubMinuteCodemodeWatchExpiry(trigger, expiresAt);
    if (task.precheck !== undefined) {
      precheck = parseScheduledTaskPrecheck(task.precheck);
      if (task.mode !== "llm") {
        throw new Error("Only Ask Aiden tasks can use a codemode pre-check.");
      }
      if (trigger !== undefined) {
        throw new Error("A trigger task cannot use a codemode pre-check.");
      }
    }
    const triggerScript =
      trigger?.kind === "watch" && trigger.source.type === "script"
        ? trigger.source.script
        : undefined;
    const boundScriptName = task.mode === "script" ? script : triggerScript;
    scriptBinding =
      boundScriptName !== undefined
        ? normalizeScheduledScriptBinding(task.scriptBinding)
        : undefined;
    codemodeBinding =
      triggerCodemodeCode(trigger) !== undefined
        ? normalizeScheduledCodemodeBinding(task.codemodeBinding)
        : undefined;
    precheckBinding =
      precheck !== undefined ? normalizeScheduledCodemodeBinding(task.precheckBinding) : undefined;
    if (botId !== undefined) {
      routineSchedule = parseBotRoutineSchedule(task.routineSchedule);
      assertBotRoutineShape({
        botId,
        mode: task.mode,
        workspaceId,
        script,
        mcpServerIds: Array.isArray(task.mcpServerIds) ? task.mcpServerIds : undefined,
        mcpServerBindings: Array.isArray(task.mcpServerBindings)
          ? task.mcpServerBindings
          : undefined,
        executionProfile,
        providerId,
        model,
        providerFingerprint,
        cron: task.cron,
        routineSchedule,
      });
    } else if (task.routineSchedule !== undefined) {
      throw new Error("Only Bot routines use a routine schedule.");
    }
    mcpServerIds = validateScheduledMcpServerIds(task.mcpServerIds);
    mcpServerBindings = validateScheduledMcpServerBindings(task.mcpServerBindings);
    // A trigger or one-shot runAt task has no cron to check.
    if (!trigger && runAt === undefined) validateStoredCronSchedule(task.cron, task.timezone);
    if (task.mode === "llm") {
      if (!prompt?.trim()) {
        throw new Error("LLM tasks require a prompt.");
      }
      assertSafeScheduledPrompt(prompt);
      if ((mcpServerIds?.length ?? 0) > 0 && task.permission !== "full") {
        throw new Error("MCP-enabled scheduled tasks require Full permission.");
      }
      if (triggerScript !== undefined) {
        validateScriptName(triggerScript);
        if (!scriptBinding || path.basename(scriptBinding.selection) !== triggerScript) {
          throw new Error(SCRIPT_REVIEW_REQUIRED);
        }
      }
    } else {
      const validatedScript = validateScriptName(script ?? "");
      if (!scriptBinding || path.basename(scriptBinding.selection) !== validatedScript) {
        throw new Error(SCRIPT_REVIEW_REQUIRED);
      }
      if (task.permission !== "full") {
        throw new Error("Script tasks require Full permission.");
      }
      if ((mcpServerIds?.length ?? 0) > 0) {
        throw new Error("Only Ask Aiden tasks can use MCP servers.");
      }
    }
    assertAssistantScheduleExecutionBoundary({
      executionProfile,
      mode: task.mode,
      permission: task.permission,
      script,
      workspaceId,
      mcpServerIds,
      mcpServerBindings,
      providerId,
      model,
      providerFingerprint,
      webSearchEnabled,
    });
  } catch (error) {
    scheduleError = error instanceof Error ? error.message : "Invalid stored schedule.";
  }
  return {
    id: task.id,
    name: task.name,
    enabled: scheduleError ? false : task.enabled !== false,
    mode: task.mode,
    cron: task.cron,
    timezone: task.timezone,
    nextRunAt: scheduleError || trigger ? undefined : finiteTimestamp(task.nextRunAt),
    ...(botId !== undefined
      ? { pendingRoutineFires: storedRoutineFires(task.pendingRoutineFires, task.id) }
      : {}),
    lastRunAt: finiteTimestamp(task.lastRunAt),
    workspaceId,
    // Resolve aliases only after config has had a chance to protect an edited
    // legacy preset (for example, a custom `gemini` endpoint). The default
    // resolver below still upgrades untouched legacy IDs for standalone tests.
    providerId,
    model,
    providerFingerprint,
    prompt,
    script,
    ...(scriptBinding ? { scriptBinding } : {}),
    ...(codemodeBinding ? { codemodeBinding } : {}),
    ...(precheckBinding ? { precheckBinding } : {}),
    permission: task.permission,
    mcpServerIds,
    mcpServerBindings,
    executionProfile,
    webSearchEnabled,
    chatId: typeof task.chatId === "string" ? task.chatId : undefined,
    ...(botId === undefined && typeof task.originChatId === "string" && task.originChatId
      ? { originChatId: task.originChatId }
      : {}),
    // An unreadable trigger is dropped: the task stays off ("Needs attention")
    // until the person picks a schedule or a new trigger in the editor.
    ...(trigger ? { trigger } : {}),
    ...(runAt !== undefined ? { runAt } : {}),
    ...(expiresAt !== undefined ? { expiresAt } : {}),
    ...(completedAt !== undefined ? { completedAt } : {}),
    ...(precheck ? { precheck } : {}),
    ...(botId !== undefined ? { botId, ...(routineSchedule ? { routineSchedule } : {}) } : {}),
    ...(botId !== undefined && typeof task.enabledAt === "number" && Number.isFinite(task.enabledAt)
      ? { enabledAt: task.enabledAt }
      : {}),
    ...(botId !== undefined &&
    typeof task.sourceProposalId === "string" &&
    /^[0-9a-f-]{36}$/u.test(task.sourceProposalId)
      ? { sourceProposalId: task.sourceProposalId }
      : {}),
    ...(botId !== undefined && isWakeUpMarker(task.wakeUp) ? { wakeUp: task.wakeUp } : {}),
    ...(botId !== undefined && !isWakeUpMarker(task.wakeUp)
      ? (() => {
          let approvedReadActions: string[] | undefined;
          try {
            approvedReadActions = parseBotRoutineApprovedReadActions(task.approvedReadActions);
          } catch {
            approvedReadActions = undefined;
          }
          return {
            ...(approvedReadActions ? { approvedReadActions } : {}),
            ...(task.modelAuthoredPrompt === true ? { modelAuthoredPrompt: true } : {}),
          };
        })()
      : {}),
    notify: task.notify !== false,
    lastResult: scheduleError
      ? "error"
      : isRunResult(task.lastResult)
        ? task.lastResult
        : undefined,
    lastError: scheduleError
      ? `Needs attention: ${scheduleError}`
      : typeof task.lastError === "string"
        ? task.lastError
        : undefined,
    ...(botId === undefined &&
    typeof task.failurePausedAt === "number" &&
    Number.isFinite(task.failurePausedAt)
      ? { failurePausedAt: task.failurePausedAt }
      : {}),
    createdAt: task.createdAt,
    updatedAt: task.updatedAt,
  };
}

export function normalizeStoredRun(value: unknown): ScheduledRun | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) return null;
  const run = value as Record<string, unknown>;
  if (
    typeof run.id !== "string" ||
    typeof run.taskId !== "string" ||
    typeof run.startedAt !== "number" ||
    typeof run.finishedAt !== "number" ||
    !isRunResult(run.result) ||
    typeof run.output !== "string"
  ) {
    return null;
  }
  const failure = parseBotRoutineFailure(run.failure);
  const claimCheck = parseRunClaimCheck(run.claimCheck);
  const routineTiming = parseRoutineTiming(run.routineTiming);
  return {
    id: run.id,
    taskId: run.taskId,
    startedAt: run.startedAt,
    finishedAt: run.finishedAt,
    ...(routineTiming ? { routineTiming } : {}),
    result: run.result,
    ...(run.result === "skipped" && isSkipReason(run.reason) ? { reason: run.reason } : {}),
    output: run.output.slice(0, STORED_OUTPUT_LIMIT),
    error: typeof run.error === "string" ? run.error.slice(0, STORED_ERROR_LIMIT) : undefined,
    ...(failure ? { failure } : {}),
    ...(claimCheck ? { claimCheck } : {}),
    ...(typeof run.fingerprint === "string" && /^[a-f0-9]{64}$/u.test(run.fingerprint)
      ? { fingerprint: run.fingerprint }
      : {}),
    ...(run.byHand === true ? { byHand: true as const } : {}),
    ...(run.cancelled === true && run.result === "blocked" ? { cancelled: true as const } : {}),
    chatId: typeof run.chatId === "string" ? run.chatId : undefined,
  };
}

/** A run's claim-check summary, bounded; anything malformed is dropped. */
function parseRunClaimCheck(value: unknown): ScheduledRun["claimCheck"] {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const check = value as Record<string, unknown>;
  const strings = (list: unknown) =>
    Array.isArray(list) && list.every((item) => typeof item === "string" && item.length <= 200)
      ? (list as string[]).slice(0, 20)
      : undefined;
  const stepIds = strings(check.stepIds);
  const toolNames = strings(check.toolNames);
  return stepIds?.length && toolNames ? { stepIds, toolNames } : undefined;
}

type ScheduledTaskRuntimePatch = Partial<
  Pick<
    ScheduledTask,
    | "nextRunAt"
    | "lastRunAt"
    | "lastResult"
    | "lastError"
    | "chatId"
    | "enabled"
    | "failurePausedAt"
    | "completedAt"
  >
>;

export interface ScheduledTaskRuntimeBatchEntry {
  id: string;
  patch: ScheduledTaskRuntimePatch;
  /** When set, skip this entry if the stored task's revision changed concurrently. */
  expectedUpdatedAt?: number;
  /** When set, skip this entry if its per-task predicate is no longer current at commit time. */
  isCurrent?: () => boolean;
}

function rawRecordId(value: unknown): string | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
  const id = (value as Record<string, unknown>).id;
  return typeof id === "string" && id ? id : undefined;
}

function findNormalizedTaskInDraft(
  draft: readonly unknown[],
  id: string,
): { index: number; task: ScheduledTask } | undefined {
  for (let index = 0; index < draft.length; index += 1) {
    if (rawRecordId(draft[index]) !== id) continue;
    const task = normalizeStoredTask(draft[index]);
    if (task) return { index, task };
  }
  return undefined;
}

function applyRuntimePatchToTask(
  existing: ScheduledTask,
  patch: ScheduledTaskRuntimePatch,
  timestamp: number,
): ScheduledTask {
  if (patch.enabled === true) {
    assertAssistantScheduleExecutionBoundary(existing);
    assertScriptBindingPresent(existing);
  }
  const task: ScheduledTask = {
    ...existing,
    ...patch,
    updatedAt: nextTaskRevision(timestamp, existing.updatedAt),
  };
  if (patch.completedAt === undefined && "completedAt" in patch) {
    delete task.completedAt;
  }
  return task;
}

export function createScheduleStore(
  tasks: Persistence<unknown[]>,
  runs: Persistence<unknown[]> | ScheduleRunLedger,
  now: () => number = Date.now,
  resolveProviderId: (providerId: string | undefined) => Promise<string | undefined> = async (
    providerId,
  ) => migrateLegacyPiProviderId(providerId),
  onLedgerError?: (message: string, error: unknown) => void,
) {
  const chatClaims = new Map<string, Promise<string>>();
  const pendingRoutineListeners = new Set<() => void>();
  const pendingOrphanRunDeletes = new Set<string>();

  async function drainPendingOrphanRunDeletes(): Promise<void> {
    if (pendingOrphanRunDeletes.size === 0) return;
    for (const orphanTaskId of [...pendingOrphanRunDeletes]) {
      try {
        if (isScheduleRunLedger(runs)) {
          await runs.removeRuns(orphanTaskId);
        } else {
          await runs.update((draft) => {
            const kept = draft.filter(
              (value) => normalizeStoredRun(value)?.taskId !== orphanTaskId,
            );
            draft.splice(0, draft.length, ...kept);
          });
        }
        pendingOrphanRunDeletes.delete(orphanTaskId);
      } catch (error) {
        onLedgerError?.(
          `Deferred cleanup of orphaned runs for task ${orphanTaskId} failed.`,
          error,
        );
        break;
      }
    }
  }

  function notifyPendingRoutineListeners(): void {
    for (const listener of [...pendingRoutineListeners]) listener();
  }

  async function list(): Promise<ScheduledTask[]> {
    const normalized = (await tasks.load())
      .map(normalizeStoredTask)
      .filter((task): task is ScheduledTask => task !== null);
    const resolved = await Promise.all(
      normalized.map(async (task) => {
        const providerId = await resolveProviderId(task.providerId);
        return providerId === task.providerId ? task : { ...task, providerId };
      }),
    );
    const migratedIds = new Map(
      resolved
        .filter((task, index) => task.providerId !== normalized[index]?.providerId)
        .map((task, index) => [
          task.id,
          { from: normalized[index]?.providerId, to: task.providerId },
        ]),
    );
    if (migratedIds.size > 0) {
      // Persist the safe alias on first read so a later Pi provider can never
      // inherit this schedule merely because it claims the historic ID. Treat
      // the migration as a real revision, and do not overwrite a concurrent
      // edit that already selected another provider.
      await tasks.update((draft) => {
        for (let index = 0; index < draft.length; index += 1) {
          const value = draft[index];
          if (!value || typeof value !== "object" || Array.isArray(value)) continue;
          const id = (value as Record<string, unknown>).id;
          const migration = typeof id === "string" ? migratedIds.get(id) : undefined;
          if (!migration) continue;
          const current = normalizeStoredTask(value);
          if (!current || current.providerId !== migration.from) continue;
          draft[index] = {
            ...value,
            providerId: migration.to,
            updatedAt: nextTaskRevision(now(), current.updatedAt),
          };
        }
      });
      return list();
    }
    return resolved.sort((a, b) => b.createdAt - a.createdAt);
  }

  async function get(id: string): Promise<ScheduledTask | undefined> {
    const found = findNormalizedTaskInDraft(await tasks.load(), id);
    if (!found) return undefined;
    const task = found.task;
    const providerId = await resolveProviderId(task.providerId);
    if (providerId === task.providerId) return task;
    await tasks.update((draft) => {
      const latest = findNormalizedTaskInDraft(draft, id);
      if (!latest || latest.task.providerId !== task.providerId) return;
      const value = draft[latest.index];
      if (!value || typeof value !== "object" || Array.isArray(value)) return;
      draft[latest.index] = {
        ...value,
        providerId,
        updatedAt: nextTaskRevision(now(), latest.task.updatedAt),
      };
    });
    return get(id);
  }

  async function restoreIfRevision(
    id: string,
    expectedUpdatedAt: number,
    previous: ScheduledTask | undefined,
  ): Promise<boolean> {
    return tasks.update((draft) => {
      const found = findNormalizedTaskInDraft(draft, id);
      if (!found || found.task.updatedAt !== expectedUpdatedAt) return false;
      if (previous) draft[found.index] = previous;
      else draft.splice(found.index, 1);
      return true;
    });
  }

  async function updateRuntime(
    id: string,
    patch: ScheduledTaskRuntimePatch,
    isCurrent: () => boolean = () => true,
  ): Promise<ScheduledTask> {
    return tasks.update((draft) => {
      const found = findNormalizedTaskInDraft(draft, id);
      if (!found) throw new Error(`Scheduled task ${id} not found.`);
      const task = applyRuntimePatchToTask(found.task, patch, now());
      draft[found.index] = task;
      return structuredClone(task);
    }, isCurrent);
  }

  async function updateRuntimeBatch(
    entries: readonly ScheduledTaskRuntimeBatchEntry[],
    isCurrent: () => boolean = () => true,
  ): Promise<ScheduledTask[]> {
    if (entries.length === 0) return [];
    return tasks.update((draft) => {
      const pendingById = new Map<string, ScheduledTaskRuntimeBatchEntry>();
      for (const entry of entries) {
        pendingById.set(entry.id, entry);
      }
      const timestamp = now();
      const updated: ScheduledTask[] = [];
      for (let index = 0; index < draft.length; index += 1) {
        if (pendingById.size === 0) break;
        const id = rawRecordId(draft[index]);
        if (!id) continue;
        const entry = pendingById.get(id);
        if (!entry) continue;
        const existing = normalizeStoredTask(draft[index]);
        if (!existing) continue;
        pendingById.delete(id);
        if (entry.isCurrent && !entry.isCurrent()) continue;
        if (
          entry.expectedUpdatedAt !== undefined &&
          existing.updatedAt !== entry.expectedUpdatedAt
        ) {
          continue;
        }
        const task = applyRuntimePatchToTask(existing, entry.patch, timestamp);
        draft[index] = task;
        updated.push(structuredClone(task));
      }
      return updated;
    }, isCurrent);
  }

  async function saveWithRollback(
    input: ScheduledTaskInput,
    isCurrent: () => boolean = () => true,
    expectedUpdatedAt?: number,
  ): Promise<{
    task: ScheduledTask;
    rollback(expectedUpdatedAt?: number): Promise<boolean>;
  }> {
    if (!isCurrent()) throw new Error("Scheduled task save was cancelled.");
    const providerId = await resolveProviderId(input.providerId);
    if (!isCurrent()) throw new Error("Scheduled task save was cancelled.");
    const resolvedInput = providerId === input.providerId ? input : { ...input, providerId };
    const saved = await tasks.update((draft) => {
      const found = resolvedInput.id
        ? findNormalizedTaskInDraft(draft, resolvedInput.id)
        : undefined;
      const index = found?.index ?? -1;
      const existing = found?.task;
      if (resolvedInput.id && !existing)
        throw new Error(`Scheduled task ${resolvedInput.id} not found.`);
      if (expectedUpdatedAt !== undefined && existing?.updatedAt !== expectedUpdatedAt) {
        throw new Error(
          "This automation changed before the edit was saved. List it again and retry.",
        );
      }
      const task = normalizeInput(resolvedInput, existing, now());
      if (index >= 0) draft[index] = task;
      else draft.push(task);
      return {
        task: structuredClone(task),
        previous: structuredClone(existing),
      };
    }, isCurrent);
    if (!isCurrent()) {
      await restoreIfRevision(saved.task.id, saved.task.updatedAt, saved.previous);
      throw new Error("Scheduled task save was cancelled.");
    }
    return {
      task: saved.task,
      rollback: (expectedRevision = saved.task.updatedAt) =>
        restoreIfRevision(saved.task.id, expectedRevision, saved.previous),
    };
  }

  async function changeEnabled(
    id: string,
    enabled: boolean,
    options?: { clearRoutineRetriesExcept: string },
  ) {
    return tasks.update((draft) => {
      const found = findNormalizedTaskInDraft(draft, id);
      if (!found) throw new Error(`Scheduled task ${id} not found.`);
      const { index, task: existing } = found;
      const timestamp = now();
      if (enabled) {
        assertAssistantScheduleExecutionBoundary(existing);
        assertScriptBindingPresent(existing);
        if (existing.expiresAt !== undefined && existing.expiresAt <= timestamp) {
          throw new Error("Expiry time must be in the future.");
        }
        if (existing.runAt !== undefined) {
          if (existing.runAt <= timestamp) {
            throw new Error("One-shot run time must be in the future.");
          }
          if (existing.runAt > timestamp + SCHEDULED_TASK_TIME_LIMITS.maxHorizonMs) {
            throw new Error("One-shot run time cannot be more than one year ahead.");
          }
        }
      }
      let nextRunAt: number | undefined;
      if (enabled && !existing.trigger) {
        if (existing.runAt !== undefined) {
          nextRunAt = existing.runAt;
        } else {
          const next = nextScheduledRun(existing.cron, existing.timezone, new Date(timestamp));
          nextRunAt =
            existing.expiresAt !== undefined && next > existing.expiresAt ? undefined : next;
        }
      }
      const { completedAt: existingCompletedAt, ...existingWithoutCompletedAt } = existing;
      const task: ScheduledTask = {
        ...existingWithoutCompletedAt,
        ...(!enabled && existingCompletedAt !== undefined
          ? { completedAt: existingCompletedAt }
          : {}),
        enabled,
        ...(!enabled &&
          !options &&
          existing.pendingRoutineFires?.length && {
            pendingRoutineFires: observeQueuedRetries(existing.pendingRoutineFires),
          }),
        ...(options && {
          pendingRoutineFires: existing.pendingRoutineFires?.filter(
            (fire) => !fire.retry || fire.requestId === options.clearRoutineRetriesExcept,
          ),
        }),
        nextRunAt,
        // Turning a chat task back on starts a new count of failed runs.
        ...(existing.botId === undefined && enabled && !existing.enabled
          ? { failurePausedAt: timestamp }
          : {}),
        updatedAt: nextTaskRevision(timestamp, existing.updatedAt),
      };
      draft[index] = task;
      return { task: structuredClone(task), previous: existing };
    });
  }

  return {
    list,
    get,

    saveWithRollback,

    async save(
      input: ScheduledTaskInput,
      isCurrent: () => boolean = () => true,
    ): Promise<ScheduledTask> {
      return (await saveWithRollback(input, isCurrent)).task;
    },

    async setEnabled(
      id: string,
      enabled: boolean,
      options?: { clearRoutineRetriesExcept: string },
    ): Promise<ScheduledTask> {
      return (await changeEnabled(id, enabled, options)).task;
    },

    async pauseWithRollback(id: string) {
      const { task, previous } = await changeEnabled(id, false);
      return { task, rollback: () => restoreIfRevision(id, task.updatedAt, previous) };
    },

    updateRuntime,
    updateRuntimeBatch,

    /** Claim and advance one Bot fire in the same durable task-file write. */
    async claimRoutineFire(
      id: string,
      fireTime: number,
      nextRunAt: number | undefined,
      isCurrent: () => boolean = () => true,
      occurrenceTime: number = fireTime,
      beforePublish?: (task: ScheduledTask) => Promise<void>,
    ): Promise<ScheduledTask> {
      const claimed = await tasks.update(async (draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        const existing = found?.task ?? null;
        if (!found || !existing?.botId || !existing.enabled || existing.nextRunAt !== fireTime)
          throw new Error("This routine fire is no longer due.");
        if (!Number.isSafeInteger(occurrenceTime) || occurrenceTime < fireTime)
          throw new Error("This routine occurrence is invalid.");
        const pending = existing.pendingRoutineFires ?? [];
        if (pending.length >= RUNS_PER_TASK)
          throw new Error("This routine has too many unsettled fires.");
        await beforePublish?.(structuredClone(existing));
        if (!isCurrent()) throw new Error("This routine fire is no longer current.");
        const claimedTask: ScheduledTask = {
          ...existing,
          enabled: existing.routineSchedule?.kind === "once" ? false : existing.enabled,
          nextRunAt: existing.routineSchedule?.kind === "once" ? undefined : nextRunAt,
          pendingRoutineFires: [
            ...pending,
            {
              fireTime: occurrenceTime,
              routineTiming: { scheduledFor: occurrenceTime, timezone: existing.timezone },
              requestId: `routine:${id}:${occurrenceTime}`,
              prompt: existing.prompt ?? "",
              name: existing.name,
            },
          ],
          updatedAt: nextTaskRevision(now(), existing.updatedAt),
        };
        draft[found.index] = claimedTask;
        return structuredClone(claimedTask);
      }, isCurrent);
      notifyPendingRoutineListeners();
      return claimed;
    },

    /**
     * Queue a delayed retry of a failed Bot routine fire as a pending fire due
     * at `at`. It survives restarts and is replayed like any claimed fire.
     * Returns false when the routine is gone or the retry is already queued.
     */
    async addRoutineRetry(
      id: string,
      retry: {
        failedRunId: string;
        attempt: 1 | 2;
        at: number;
        verifiedToolFree?: true;
        routineTiming?: ScheduledRun["routineTiming"];
      },
    ): Promise<boolean> {
      const added = await tasks.update((draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        const existing = found?.task ?? null;
        if (!found || !existing?.botId) return false;
        const requestId = botRoutineRetryRequestId(retry.failedRunId, retry.attempt);
        const pending = existing.pendingRoutineFires ?? [];
        const timing =
          parseRoutineTiming(retry.routineTiming) ??
          pending.find((fire) => fire.requestId === retry.failedRunId)?.routineTiming;
        if (pending.some((fire) => fire.requestId === requestId)) return false;
        if (pending.length >= RUNS_PER_TASK) return false;
        draft[found.index] = {
          ...existing,
          pendingRoutineFires: [
            ...pending,
            {
              fireTime: retry.at,
              ...(timing ? { routineTiming: timing } : {}),
              requestId,
              prompt: existing.prompt ?? "",
              name: existing.name,
              retry: {
                failedRunId: retry.failedRunId,
                attempt: retry.attempt,
                ...(retry.verifiedToolFree && { verifiedToolFree: true }),
              },
            },
          ],
          updatedAt: nextTaskRevision(now(), existing.updatedAt),
        };
        return true;
      });
      if (added) notifyPendingRoutineListeners();
      return added;
    },

    /** Drop every queued retry of a routine, for example when it is paused. */
    async clearRoutineRetries(id: string): Promise<void> {
      await tasks.update((draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        const existing = found?.task ?? null;
        if (!found || !existing?.pendingRoutineFires?.some((fire) => fire.retry)) return;
        const remaining = existing.pendingRoutineFires.filter((fire) => !fire.retry);
        draft[found.index] = {
          ...existing,
          pendingRoutineFires: remaining.length ? remaining : undefined,
          updatedAt: nextTaskRevision(now(), existing.updatedAt),
        };
      });
    },

    async settleRoutineFire(id: string, requestId: string): Promise<void> {
      await tasks.update((draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        const existing = found?.task ?? null;
        if (!found || !existing?.pendingRoutineFires?.some((fire) => fire.requestId === requestId))
          return;
        draft[found.index] = {
          ...existing,
          pendingRoutineFires: existing.pendingRoutineFires.filter(
            (fire) => fire.requestId !== requestId,
          ),
          updatedAt: nextTaskRevision(now(), existing.updatedAt),
        };
      });
    },

    async runById(taskId: string, runId: string): Promise<ScheduledRun | undefined> {
      if (isScheduleRunLedger(runs)) {
        if (runs.getRun) return await runs.getRun(taskId, runId);
        const list = await runs.listRuns(taskId, RUNS_PER_TASK);
        return list.find((run) => run.taskId === taskId && run.id === runId);
      }
      return (
        (await runs.load())
          .map(normalizeStoredRun)
          .find((run) => run?.taskId === taskId && run.id === runId) ?? undefined
      );
    },

    async ensureChatId(
      id: string,
      create: (claimedChatId: string) => Promise<{ id: string }>,
    ): Promise<string> {
      const existing = await get(id);
      if (!existing) throw new Error(`Scheduled task ${id} not found.`);
      if (existing.chatId) return existing.chatId;
      const pending = chatClaims.get(id);
      if (pending) return pending;
      const claim = (async () => {
        const latest = await get(id);
        if (!latest) throw new Error(`Scheduled task ${id} not found.`);
        if (latest.chatId) return latest.chatId;
        // Persist the exact main-minted identity before chat creation. A crash
        // or failed schedule-store commit can therefore never leave a durable
        // chat without its task claim; a pre-create claim with no payload is
        // safely cleared by ensureChat on the next run.
        const claimedChatId = `scheduled-${randomUUID()}`;
        const updated = await updateRuntime(id, { chatId: claimedChatId });
        if (updated.chatId !== claimedChatId) {
          throw new Error("Could not claim the scheduled task's chat identity.");
        }
        const chat = await create(claimedChatId);
        if (chat.id !== claimedChatId) {
          throw new Error("Scheduled chat creation returned the wrong identity.");
        }
        return claimedChatId;
      })().finally(() => chatClaims.delete(id));
      chatClaims.set(id, claim);
      return claim;
    },

    async clearChatId(id: string, expectedChatId: string): Promise<void> {
      await tasks.update((draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        if (!found) throw new Error(`Scheduled task ${id} not found.`);
        const existing = found.task;
        if (existing.chatId !== expectedChatId) return;
        draft[found.index] = {
          ...existing,
          chatId: undefined,
          updatedAt: nextTaskRevision(now(), existing.updatedAt),
        };
      });
    },

    /**
     * "Use its own chat": drop a task's chat binding so its runs go to the
     * task's own chat. With `expectedChatId`, only that binding is dropped.
     * Returns the task, or undefined when nothing changed.
     */
    async clearOriginChat(
      id: string,
      options: { expectedChatId?: string; expectedUpdatedAt?: number } = {},
    ): Promise<ScheduledTask | undefined> {
      const { expectedChatId, expectedUpdatedAt } = options;
      return tasks.update((draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        if (!found) throw new Error(`Scheduled task ${id} not found.`);
        const existing = found.task;
        if (expectedUpdatedAt !== undefined && existing.updatedAt !== expectedUpdatedAt) {
          throw new Error("This automation changed. Refresh it before trying again.");
        }
        if (!existing.originChatId) return undefined;
        if (expectedChatId !== undefined && existing.originChatId !== expectedChatId)
          return undefined;
        const { originChatId: _dropped, ...rest } = existing;
        const task: ScheduledTask = {
          ...rest,
          updatedAt: nextTaskRevision(now(), existing.updatedAt),
        };
        draft[found.index] = task;
        return structuredClone(task);
      });
    },

    /** A deleted chat: every task that posted into it goes back to its own chat. Returns their ids. */
    async releaseOriginChat(chatId: string): Promise<string[]> {
      return tasks.update((draft) => {
        const released: string[] = [];
        for (let index = 0; index < draft.length; index += 1) {
          const raw = draft[index];
          if (!raw || typeof raw !== "object" || Array.isArray(raw)) continue;
          if ((raw as Record<string, unknown>).originChatId !== chatId) continue;
          const existing = normalizeStoredTask(raw);
          if (!existing || existing.originChatId !== chatId) continue;
          const { originChatId: _dropped, ...rest } = existing;
          draft[index] = { ...rest, updatedAt: nextTaskRevision(now(), existing.updatedAt) };
          released.push(existing.id);
        }
        return released;
      });
    },

    /**
     * A chat moved to another workspace: a task runs in its own workspace, so
     * every task that posted into the chat, or whose own chat it was, lets go
     * of it. The next run posts into the task's own chat, made again in the
     * task's workspace. Returns their ids.
     */
    async releaseMovedChat(chatId: string): Promise<string[]> {
      return tasks.update((draft) => {
        const released: string[] = [];
        for (let index = 0; index < draft.length; index += 1) {
          const raw = draft[index];
          if (!raw || typeof raw !== "object" || Array.isArray(raw)) continue;
          const record = raw as Record<string, unknown>;
          if (record.originChatId !== chatId && record.chatId !== chatId) continue;
          const existing = normalizeStoredTask(raw);
          if (!existing || (existing.originChatId !== chatId && existing.chatId !== chatId))
            continue;
          const { originChatId, chatId: ownChatId, ...rest } = existing;
          draft[index] = {
            ...rest,
            ...(originChatId !== undefined && originChatId !== chatId ? { originChatId } : {}),
            ...(ownChatId !== undefined && ownChatId !== chatId ? { chatId: ownChatId } : {}),
            updatedAt: nextTaskRevision(now(), existing.updatedAt),
          };
          released.push(existing.id);
        }
        return released;
      });
    },

    /** Drop every run recorded under `taskId` (an event routine that is gone). */
    async removeRuns(taskId: string): Promise<void> {
      if (isScheduleRunLedger(runs)) {
        await runs.removeRuns(taskId);
        return;
      }
      await runs.update((draft) => {
        const kept = draft.filter((value) => normalizeStoredRun(value)?.taskId !== taskId);
        draft.splice(0, draft.length, ...kept);
      });
    },

    /** Sweep runs belonging to task IDs no longer present in `schedules.json` (or `extraKnownTaskIds`). */
    async pruneOrphanRuns(extraKnownTaskIds?: ReadonlySet<string>): Promise<number> {
      const known = new Set<string>((await list()).map((task) => task.id));
      if (extraKnownTaskIds) {
        for (const id of extraKnownTaskIds) known.add(id);
      }
      if (isScheduleRunLedger(runs)) {
        if (!runs.pruneOrphanRuns) return 0;
        const deleted = await runs.pruneOrphanRuns(known);
        for (const id of [...pendingOrphanRunDeletes]) {
          if (!known.has(id)) pendingOrphanRunDeletes.delete(id);
        }
        return deleted;
      }
      let deleted = 0;
      await runs.update((draft) => {
        const kept = draft.filter((value) => {
          const normalized = normalizeStoredRun(value);
          if (!normalized || !known.has(normalized.taskId)) {
            deleted += 1;
            return false;
          }
          return true;
        });
        draft.splice(0, draft.length, ...kept);
      });
      return deleted;
    },

    async remove(id: string): Promise<void> {
      await tasks.update((draft) => {
        const found = findNormalizedTaskInDraft(draft, id);
        if (!found) throw new Error(`Scheduled task ${id} not found.`);
        draft.splice(found.index, 1);
      });
      try {
        if (isScheduleRunLedger(runs)) {
          await runs.removeRuns(id);
        } else {
          await runs.update((draft) => {
            const kept = draft.filter((value) => normalizeStoredRun(value)?.taskId !== id);
            draft.splice(0, draft.length, ...kept);
          });
        }
        pendingOrphanRunDeletes.delete(id);
        await drainPendingOrphanRunDeletes();
      } catch (error) {
        // The task is already durably removed from schedules.json; do not fail removal
        // or strand retries on "not found" if the run ledger is temporarily unavailable.
        pendingOrphanRunDeletes.add(id);
        onLedgerError?.(`Could not remove runs for deleted task ${id}.`, error);
      }
    },

    async recordRun(
      run: Omit<ScheduledRun, "id"> & { id?: string },
      isCurrent: () => boolean = () => true,
    ): Promise<ScheduledRun> {
      const allTasks = await list();
      const targetTask = allTasks.find((task) => task.id === run.taskId);
      const pendingIds = new Set(
        targetTask?.pendingRoutineFires?.map((fire) => fire.requestId) ?? [],
      );
      const globalProtectedIds = new Set<string>();
      for (const task of allTasks) {
        if (!task.pendingRoutineFires) continue;
        for (const fire of task.pendingRoutineFires) {
          globalProtectedIds.add(fire.requestId);
        }
      }
      // Bounded and fail-closed here too: a run handed in by a caller is not
      // trusted to respect the failure contract's limits. The untrusted value is
      // dropped from the copy, so an invalid one cannot ride along in the spread.
      const {
        failure: untrustedFailure,
        claimCheck: untrustedClaimCheck,
        routineTiming: untrustedTiming,
        ...rest
      } = run;
      const failure = parseBotRoutineFailure(untrustedFailure);
      const claimCheck = parseRunClaimCheck(untrustedClaimCheck);
      const routineTiming = parseRoutineTiming(untrustedTiming);
      const stored: ScheduledRun = {
        ...rest,
        id: run.id ?? randomUUID(),
        output: run.output.slice(0, STORED_OUTPUT_LIMIT),
        error: run.error?.slice(0, STORED_ERROR_LIMIT),
        ...(failure ? { failure } : {}),
        ...(claimCheck ? { claimCheck } : {}),
        ...(routineTiming ? { routineTiming } : {}),
      };
      if (isScheduleRunLedger(runs)) {
        if (!isCurrent()) throw new Error("The renderer document is no longer active.");
        await runs.recordRun(stored, pendingIds, globalProtectedIds);
        await drainPendingOrphanRunDeletes();
      } else {
        await runs.update((draft) => {
          const normalized = draft
            .map(normalizeStoredRun)
            .filter((value): value is ScheduledRun => value !== null);
          const previous = normalized.findIndex(
            (value) => value.taskId === stored.taskId && value.id === stored.id,
          );
          if (previous >= 0) normalized.splice(previous, 1);
          normalized.push(stored);
          const sorted = normalized
            .filter((value) => value.taskId === stored.taskId)
            .sort((a, b) => b.startedAt - a.startedAt);
          const retained = sorted.filter(
            (value, index) => index < RUNS_PER_TASK || pendingIds.has(value.id),
          );
          const other = normalized.filter((value) => value.taskId !== stored.taskId);
          draft.splice(0, draft.length, ...other, ...retained);
        }, isCurrent);
      }
      await updateRuntime(
        stored.taskId,
        {
          lastRunAt: stored.finishedAt,
          lastResult: stored.result,
          lastError: stored.error,
        },
        isCurrent,
      );
      return stored;
    },

    async runs(taskId: string): Promise<ScheduledRun[]> {
      if (isScheduleRunLedger(runs)) {
        return runs.listRuns(taskId, RUNS_PER_TASK);
      }
      return (await runs.load())
        .map(normalizeStoredRun)
        .filter((run): run is ScheduledRun => run?.taskId === taskId)
        .sort((a, b) => b.startedAt - a.startedAt)
        .slice(0, RUNS_PER_TASK);
    },

    async runsFinishedSince(options: ListRunsFinishedSinceOptions): Promise<ScheduledRun[]> {
      const limit = Math.floor(options.limit);
      if (!Number.isFinite(limit) || limit <= 0) return [];
      if (options.taskIds !== undefined && options.taskIds.size === 0) return [];

      if (isScheduleRunLedger(runs)) {
        if (typeof runs.listRunsFinishedSince === "function") {
          return runs.listRunsFinishedSince({ ...options, limit });
        }
        const taskIds =
          options.taskIds !== undefined
            ? [...options.taskIds]
            : (await list()).map((task) => task.id);
        const excluded = options.excludeResults ? new Set(options.excludeResults) : undefined;
        const matched: ScheduledRun[] = [];
        for (const taskId of taskIds) {
          const taskRuns = await runs.listRuns(taskId, RUNS_PER_TASK);
          for (const run of taskRuns) {
            if (options.since !== undefined && run.finishedAt < options.since) continue;
            if (excluded?.has(run.result)) continue;
            matched.push(run);
          }
        }
        matched.sort(
          (a, b) =>
            a.finishedAt - b.finishedAt ||
            a.result.localeCompare(b.result) ||
            a.taskId.localeCompare(b.taskId) ||
            a.id.localeCompare(b.id),
        );
        return matched.slice(0, limit);
      }

      const excluded = options.excludeResults ? new Set(options.excludeResults) : undefined;
      return (await runs.load())
        .map(normalizeStoredRun)
        .filter((run): run is ScheduledRun => {
          if (run === null) return false;
          if (options.since !== undefined && run.finishedAt < options.since) return false;
          if (excluded?.has(run.result)) return false;
          if (options.taskIds !== undefined && !options.taskIds.has(run.taskId)) return false;
          return true;
        })
        .sort(
          (a, b) =>
            a.finishedAt - b.finishedAt ||
            a.result.localeCompare(b.result) ||
            a.taskId.localeCompare(b.taskId) ||
            a.id.localeCompare(b.id),
        )
        .slice(0, limit);
    },

    /** Subscribe to newly recorded pending Bot routine fires or delayed retries. */
    onPendingRoutineFire(listener: () => void): () => void {
      pendingRoutineListeners.add(listener);
      return () => {
        pendingRoutineListeners.delete(listener);
      };
    },
  };
}

export type ScheduleStore = ReturnType<typeof createScheduleStore>;
