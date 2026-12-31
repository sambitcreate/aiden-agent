import type { ScheduledTaskQuietHours } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type { AppSettings } from "./types.js";

const HH_MM_24H = /^(?:[01]\d|2[0-3]):[0-5]\d$/u;
export const SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX = 50;

export interface ScheduledNotificationAppSettings {
  scheduledQuietHours?: ScheduledTaskQuietHours;
  scheduledDailyNotificationLimit?: number;
}

export type ScheduledSettingsPatch = Partial<AppSettings> & ScheduledNotificationAppSettings;

function requiredString(value: unknown, name: string): string {
  if (typeof value !== "string" || !value.trim()) {
    throw new Error(`Expected a non-empty string for "${name}".`);
  }
  return value;
}

export function parseScheduledQuietHours(value: unknown): ScheduledTaskQuietHours {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(
      'Invalid "quietHours": expected { enabled: boolean, start: "HH:MM", end: "HH:MM" }.',
    );
  }
  const record = value as Record<string, unknown>;
  const keys = Object.keys(record);
  if (
    keys.length !== 3 ||
    !keys.every((key) => key === "enabled" || key === "start" || key === "end") ||
    typeof record.enabled !== "boolean" ||
    typeof record.start !== "string" ||
    !HH_MM_24H.test(record.start) ||
    typeof record.end !== "string" ||
    !HH_MM_24H.test(record.end)
  ) {
    throw new Error(
      'Invalid "quietHours": expected { enabled: boolean, start: "HH:MM", end: "HH:MM" } in 24-hour format.',
    );
  }
  return {
    enabled: record.enabled,
    start: record.start,
    end: record.end,
  };
}

export function parseScheduledDailyNotificationLimit(value: unknown): number {
  if (
    typeof value !== "number" ||
    !Number.isInteger(value) ||
    value < 0 ||
    value > SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX
  ) {
    throw new Error(
      `Invalid "dailyNotificationLimit": expected an integer between 0 and ${SCHEDULED_DAILY_NOTIFICATION_LIMIT_MAX}.`,
    );
  }
  return value;
}

export function scheduledSettingsPatch(
  input: Record<string, unknown>,
  validateTimezone: (value: string) => string,
): ScheduledSettingsPatch {
  const patch: ScheduledSettingsPatch = {};
  if (typeof input.enabled === "boolean") patch.scheduledTasksEnabled = input.enabled;
  if (input.defaultMode === "llm" || input.defaultMode === "script") {
    patch.scheduledDefaultMode = input.defaultMode;
  }
  if (input.defaultPermission === "read-only" || input.defaultPermission === "full") {
    patch.scheduledDefaultPermission = input.defaultPermission;
  }
  if (typeof input.defaultMcpEnabled === "boolean") {
    patch.scheduledDefaultMcpEnabled = input.defaultMcpEnabled;
  }
  if (typeof input.defaultNotify === "boolean") patch.scheduledDefaultNotify = input.defaultNotify;
  // On is the default, so only `false` is stored; turning one back on clears it.
  if (typeof input.chatCheckBacks === "boolean")
    patch.chatCheckBacks = input.chatCheckBacks ? undefined : false;
  if (typeof input.keepAwakeWhileWorking === "boolean") {
    patch.keepAwakeWhileWorking = input.keepAwakeWhileWorking ? undefined : false;
  }
  if (typeof input.keepAwakeForBotRoutines === "boolean") {
    patch.keepAwakeForBotRoutines = input.keepAwakeForBotRoutines ? true : undefined;
  }
  if (input.defaultTimezone !== undefined) {
    patch.scheduledDefaultTimezone = validateTimezone(
      requiredString(input.defaultTimezone, "defaultTimezone"),
    );
  }
  if (input.quietHours !== undefined) {
    patch.scheduledQuietHours = parseScheduledQuietHours(input.quietHours);
  }
  if (input.dailyNotificationLimit !== undefined) {
    patch.scheduledDailyNotificationLimit = parseScheduledDailyNotificationLimit(
      input.dailyNotificationLimit,
    );
  }
  return patch;
}
