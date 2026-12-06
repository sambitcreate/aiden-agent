import { isUsable } from "./model-picker-data";
import {
  firstVisibleModelForProvider,
  isModelHidden,
  type HiddenModelsByProvider,
} from "../shared/model-visibility";
import type { Provider, ScheduledTask, ScheduledTaskMode } from "./types";
import { formatScheduledTaskCadence } from "../shared/scheduled-task-presentation";
import { formatScheduledTaskTriggerLabel } from "../shared/scheduled-task-trigger";
import { isAcpHarnessProvider } from "../shared/acp-harness";
import { fenceAsData } from "../shared/agent-notices";
import { formatRelativeTime } from "./relative-time";

export type ScheduledTaskTab = "all" | "active" | "paused";

export type ScheduledTaskCadence =
  | "once"
  | "minutes"
  | "hourly"
  | "daily"
  | "weekdays"
  | "weekly"
  | "monthly"
  | "custom";

export interface ScheduledTaskScheduleDraft {
  cadence: ScheduledTaskCadence;
  time: string;
  weekday: number;
  monthDay: number;
  minuteInterval: number;
  customCron: string;
}

function numberField(value: string, minimum: number, maximum: number): number | undefined {
  if (!/^\d+$/u.test(value)) return undefined;
  const number = Number(value);
  return Number.isInteger(number) && number >= minimum && number <= maximum ? number : undefined;
}

function timeValue(hour: number, minute: number): string {
  return `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;
}

function timeFields(value: string): { hour: number; minute: number } | undefined {
  const match = /^(\d{2}):(\d{2})$/u.exec(value);
  if (!match) return undefined;
  const hour = numberField(match[1] ?? "", 0, 23);
  const minute = numberField(match[2] ?? "", 0, 59);
  return hour === undefined || minute === undefined ? undefined : { hour, minute };
}

/**
 * Projects the common schedules Aiden stores into the human controls used by
 * the desktop editor. Expressions outside this lossless subset stay custom so
 * an older or externally-created schedule is never rewritten on open.
 */
export function scheduleDraftFromCron(cron: string): ScheduledTaskScheduleDraft {
  const fallback: ScheduledTaskScheduleDraft = {
    cadence: "custom",
    time: "09:00",
    weekday: 1,
    monthDay: 1,
    minuteInterval: 15,
    customCron: cron,
  };
  const fields = cron.trim().split(/\s+/u);
  if (fields.length !== 5) return fallback;
  const [minuteField, hourField, dayOfMonth, month, dayOfWeek] = fields;
  if (
    minuteField === undefined ||
    hourField === undefined ||
    dayOfMonth === undefined ||
    month === undefined ||
    dayOfWeek === undefined ||
    month !== "*"
  ) {
    return fallback;
  }

  const intervalMatch = /^\*\/(\d+)$/u.exec(minuteField);
  if (intervalMatch && hourField === "*" && dayOfMonth === "*" && dayOfWeek === "*") {
    const minuteInterval = numberField(intervalMatch[1] ?? "", 2, 59);
    if (minuteInterval !== undefined) {
      return { ...fallback, cadence: "minutes", minuteInterval };
    }
  }

  const minute = numberField(minuteField, 0, 59);
  if (minute === undefined) return fallback;
  if (hourField === "*" && dayOfMonth === "*" && dayOfWeek === "*") {
    return { ...fallback, cadence: "hourly", time: timeValue(0, minute) };
  }

  const hour = numberField(hourField, 0, 23);
  if (hour === undefined) return fallback;
  const time = timeValue(hour, minute);
  if (dayOfMonth === "*" && dayOfWeek === "*") {
    return { ...fallback, cadence: "daily", time };
  }
  if (dayOfMonth === "*" && dayOfWeek === "1-5") {
    return { ...fallback, cadence: "weekdays", time };
  }
  if (dayOfMonth === "*") {
    const weekday = numberField(dayOfWeek, 0, 7);
    if (weekday !== undefined) {
      return { ...fallback, cadence: "weekly", time, weekday: weekday === 7 ? 0 : weekday };
    }
  }
  if (dayOfWeek === "*") {
    const monthDay = numberField(dayOfMonth, 1, 31);
    if (monthDay !== undefined) {
      return { ...fallback, cadence: "monthly", time, monthDay };
    }
  }
  return fallback;
}

/** Converts a human schedule draft back to the existing persisted cron contract. */
export function cronFromScheduleDraft(draft: ScheduledTaskScheduleDraft): string {
  if (draft.cadence === "once") return "";
  if (draft.cadence === "custom") return draft.customCron.trim();
  if (draft.cadence === "minutes") {
    const interval = Number.isFinite(draft.minuteInterval)
      ? Math.min(59, Math.max(2, Math.round(draft.minuteInterval)))
      : 15;
    return `*/${interval} * * * *`;
  }
  const parsedTime = timeFields(draft.time) ?? { hour: 9, minute: 0 };
  const prefix = `${parsedTime.minute} ${parsedTime.hour}`;
  switch (draft.cadence) {
    case "hourly":
      return `${parsedTime.minute} * * * *`;
    case "daily":
      return `${prefix} * * *`;
    case "weekdays":
      return `${prefix} * * 1-5`;
    case "weekly":
      return `${prefix} * * ${Math.min(6, Math.max(0, Math.round(draft.weekday)))}`;
    case "monthly":
      return `${prefix} ${Math.min(31, Math.max(1, Math.round(draft.monthDay)))} * *`;
    default:
      return draft.customCron.trim();
  }
}

export const formatSchedule = formatScheduledTaskCadence;

const MAX_FIX_ERROR_CHARS = 2_000;

function normalizeIntlSpaces(text: string): string {
  return text.replace(/[\u202f\u00a0]/gu, " ");
}

function formatDateTime(timestamp: number, timezone?: string): string {
  const options: Intl.DateTimeFormatOptions = {
    month: "short",
    day: "numeric",
    year: "numeric",
    hour: "numeric",
    minute: "2-digit",
    ...(timezone ? { timeZone: timezone } : {}),
  };
  try {
    return normalizeIntlSpaces(
      new Intl.DateTimeFormat(undefined, options).format(new Date(timestamp)),
    );
  } catch {
    const { timeZone: _, ...fallback } = options;
    return normalizeIntlSpaces(
      new Intl.DateTimeFormat(undefined, fallback).format(new Date(timestamp)),
    );
  }
}

/** Human-readable label for a one-shot scheduled task timestamp. */
export function formatOneShotSchedule(runAt: number, timezone?: string): string {
  return `Once on ${formatDateTime(runAt, timezone)}`;
}

/** Human-readable label for an automatic stop timestamp (`expiresAt`). */
export function formatExpiryLabel(expiresAt: number, timezone?: string): string {
  return `Stops ${formatDateTime(expiresAt, timezone)}`;
}

function trimErrorTail(error: string | undefined): string | undefined {
  const trimmed = error?.trim();
  if (!trimmed) return undefined;
  return trimmed.length > MAX_FIX_ERROR_CHARS ? trimmed.slice(-MAX_FIX_ERROR_CHARS) : trimmed;
}

/** When a task runs: its trigger ("Every 15 min, when … changes"), one-shot date, or cron schedule. */
export function formatTaskWhen(
  task: Pick<ScheduledTask, "cron" | "timezone" | "trigger"> &
    Partial<Pick<ScheduledTask, "runAt" | "expiresAt" | "completedAt" | "precheck">>,
): string {
  const base = task.trigger
    ? formatScheduledTaskTriggerLabel(task.trigger)
    : typeof task.runAt === "number"
      ? formatOneShotSchedule(task.runAt, task.timezone)
      : formatScheduledTaskCadence(task.cron, task.timezone);
  const parts = [base];
  if (!task.trigger && task.precheck) {
    parts.push("JS pre-check");
  }
  if (typeof task.completedAt === "number") {
    parts.push(`Completed ${formatDateTime(task.completedAt, task.timezone)}`);
  } else if (typeof task.expiresAt === "number") {
    parts.push(formatExpiryLabel(task.expiresAt, task.timezone));
  }
  return parts.join(" · ");
}

/** Concise repair prompt for one-click "Fix with Aiden" on a failing scheduled task. */
export function buildFixScheduledTaskPrompt(
  task: Pick<
    ScheduledTask,
    "id" | "name" | "cron" | "timezone" | "trigger" | "lastError" | "lastResult"
  > &
    Partial<Pick<ScheduledTask, "runAt" | "expiresAt" | "completedAt" | "precheck" | "mode">>,
): string {
  const when = formatTaskWhen(task);
  const errorTail = trimErrorTail(task.lastError);
  return [
    `Fix the failing scheduled task (ID: ${task.id}).`,
    fenceAsData("Task name", task.name),
    `Trigger / schedule: ${when}.`,
    errorTail
      ? fenceAsData("Last error", errorTail)
      : `Last run result: ${task.lastResult ?? "error"}.`,
    "Inspect this task and its failure, diagnose the cause, and repair it using schedule_task or edit_automation.",
  ].join("\n\n");
}

/** Concise repair prompt for one-click "Fix with Aiden" on a failing Bot routine. */
export function buildFixBotRoutinePrompt(routine: {
  id: string;
  name: string;
  lastError?: string;
}): string {
  const errorTail = trimErrorTail(routine.lastError);
  return [
    `Fix the failing routine (ID: ${routine.id}).`,
    fenceAsData("Routine name", routine.name),
    errorTail ? fenceAsData("Last error", errorTail) : "The last run failed.",
    "Inspect why this routine failed and repair or update it.",
  ].join("\n\n");
}

export function filterScheduledTasks(
  tasks: ScheduledTask[],
  query: string,
  tab: ScheduledTaskTab,
): ScheduledTask[] {
  const normalized = query.trim().toLocaleLowerCase();
  return tasks.filter((task) => {
    if (tab === "active" && !task.enabled) return false;
    if (tab === "paused" && task.enabled) return false;
    if (!normalized) return true;
    return `${task.name} ${task.trigger || task.runAt !== undefined ? formatTaskWhen(task) : task.cron} ${task.prompt ?? ""} ${task.script ?? ""}`
      .toLocaleLowerCase()
      .includes(normalized);
  });
}

export function formatNextRun(timestamp: number | undefined, now = Date.now()): string {
  if (timestamp === undefined) return "No next run";
  return formatRelativeTime(timestamp, now);
}

export function scheduledTaskStatus(task: ScheduledTask): "active" | "paused" | "error" {
  if (task.lastResult === "error" || task.lastResult === "blocked") return "error";
  return task.enabled ? "active" : "paused";
}

export interface ScheduledTaskModelSelection {
  providerId: string;
  model: string;
}

/**
 * Pin a provider only when the stored pair still names a usable, visible model
 * in the live list, so a new-task prefill never starts from a hidden model.
 */
export function scheduledTaskProviderPin(
  providers: Provider[] | undefined,
  selection: ScheduledTaskModelSelection | undefined,
  hidden: HiddenModelsByProvider | undefined,
): { providerId: string; model: string } | undefined {
  if (!selection?.providerId || !selection.model) return undefined;
  const provider = providers?.find((candidate) => candidate.id === selection.providerId);
  if (
    !provider ||
    !isUsable(provider) ||
    isAcpHarnessProvider(provider.id) ||
    !provider.models.includes(selection.model) ||
    isModelHidden(hidden, provider.id, selection.model)
  ) {
    return undefined;
  }
  return { providerId: provider.id, model: selection.model };
}

export interface ScheduledTaskProviderModelOptions {
  models: string[];
  model?: string;
}

/**
 * The editor model list for a concrete provider. When a pinned model exists it
 * always stays selected and, if hidden or no longer listed, is prepended to the
 * visible options so the pinned-but-invisible model remains selectable and
 * honestly displayed until the person replaces it (mirroring the unavailable
 * MCP treatment). Only when no model is pinned do the live app-selection model
 * and then the provider default apply, mirroring how schedule execution
 * resolves an unpinned model.
 */
export function scheduledTaskProviderModelOptions(
  provider: Provider,
  hidden: HiddenModelsByProvider | undefined,
  pinnedModel: string | undefined,
  liveModel: string | undefined,
): ScheduledTaskProviderModelOptions {
  const visibleModels = provider.models.filter(
    (candidate) => !isModelHidden(hidden, provider.id, candidate),
  );
  if (pinnedModel !== undefined) {
    return {
      models: visibleModels.includes(pinnedModel) ? visibleModels : [pinnedModel, ...visibleModels],
      model: pinnedModel,
    };
  }
  const model =
    liveModel !== undefined && visibleModels.includes(liveModel)
      ? liveModel
      : firstVisibleModelForProvider(hidden, provider.id, provider.models, [provider.defaultModel]);
  return { models: visibleModels, model };
}

/**
 * The warning for an LLM task that pins no provider when no usable app default
 * provider exists, or undefined when the task can run.
 */
export function scheduledTaskProviderGuardrail(
  mode: ScheduledTaskMode,
  providerId: string | undefined,
  appDefaultProviderId: string | undefined,
  providers: Provider[] | undefined,
): string | undefined {
  if (mode !== "llm" || providerId) return undefined;
  if (appDefaultProviderId && isAcpHarnessProvider(appDefaultProviderId)) {
    // The default exists and works in chats, so "no app default" would be wrong; say why it can't run here.
    const label =
      providers?.find((provider) => provider.id === appDefaultProviderId)?.label ??
      "an agent-backed model";
    return `No provider pinned, and the app default (${label}) runs only in chats you have open. Pin a provider so this task can run.`;
  }
  const usableDefault =
    appDefaultProviderId !== undefined &&
    providers?.some((provider) => provider.id === appDefaultProviderId && isUsable(provider));
  return usableDefault
    ? undefined
    : "No provider pinned. If no app default is available, this task cannot run.";
}
