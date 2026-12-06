// Quiet hours and daily notification cap for scheduled-task OS notifications.
//
// - Reuses the Bot delivery gate's wall-clock quiet-hours and local-day math
//   (handles midnight-crossing windows and DST transitions).
// - During quiet hours, notifications are queued (up to 50 newest items) and
//   flushed as a single morning digest via one timer once quiet hours end.
// - Outside quiet hours, notifications count toward the local-day cap (default
//   20; 0 disables the cap). Day rollover resets the daily counter.

import type { BotInterruptions } from "../../renderer/shared/bots.js";
import type { ScheduledTaskQuietHours } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import { inQuietHours, localDay, quietHoursEnd } from "./bot-delivery/gate.js";

/** Default daily cap on unprompted scheduled-task OS notifications (0 = unlimited). */
export const DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT = 20;

/** Maximum deferred notifications retained during quiet hours before oldest are dropped. */
export const MAX_DEFERRED_SCHEDULED_NOTIFICATIONS = 50;

const DEFAULT_QUIET_HOURS: ScheduledTaskQuietHours = {
  enabled: false,
  start: "22:00",
  end: "07:00",
};

export type ScheduledNotificationDecision =
  | { kind: "now" }
  | { kind: "defer"; until: number }
  | { kind: "suppress"; reason: "daily_limit" };

export interface ScheduledNotificationPolicy {
  quietHours?: ScheduledTaskQuietHours;
  /** Daily cap on unprompted scheduled-task OS notifications; `0` means unlimited. Defaults to 20. */
  dailyNotificationLimit?: number;
}

export interface DeferredScheduledNotification {
  taskId: string;
  taskName: string;
  body: string;
  chatId?: string;
  queuedAt: number;
  deliverAfter: number;
}

export interface ScheduledNotificationGateDependencies {
  getPolicy(): ScheduledNotificationPolicy | Promise<ScheduledNotificationPolicy>;
  timeZone?(): string;
  now?(): number;
  onDigest(items: readonly DeferredScheduledNotification[]): void | Promise<void>;
  onError?(error: unknown): void;
}

export interface ScheduledNotificationGate {
  /**
   * Evaluate a scheduled task's notification against quiet hours and today's cap.
   * - `"now"`: caller may show the OS notification immediately (counts toward today's cap).
   * - `"defer"`: queued for the single morning digest when quiet hours end.
   * - `"suppress"`: daily notification cap reached for the current local day.
   */
  submit(item: {
    taskId: string;
    taskName: string;
    body: string;
    chatId?: string;
  }): Promise<ScheduledNotificationDecision>;
  /** Flush any deferred items whose quiet-hours window has ended. */
  flushIfDue(at?: number): Promise<DeferredScheduledNotification[]>;
  /** Count of notifications sent on the current local day. */
  sentToday(at?: number): number;
  /** Snapshot of deferred items waiting for the morning digest. */
  pending(): readonly DeferredScheduledNotification[];
  /** Clear the pending digest timer and halt future automatic flushes. */
  stop(): void;
}

function defaultTimeZone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

const HH_MM_PATTERN = /^(?:[01]\d|2[0-3]):[0-5]\d$/u;
const DIGEST_TIMER_SLICE_MS = 30_000;

function toGateSettings(policy: ScheduledNotificationPolicy): BotInterruptions {
  const qh = policy.quietHours;
  const quietHours =
    qh &&
    typeof qh.enabled === "boolean" &&
    typeof qh.start === "string" &&
    typeof qh.end === "string" &&
    HH_MM_PATTERN.test(qh.start) &&
    HH_MM_PATTERN.test(qh.end)
      ? qh
      : DEFAULT_QUIET_HOURS;
  const rawLimit = policy.dailyNotificationLimit;
  const dailyLimit =
    typeof rawLimit === "number" && Number.isInteger(rawLimit) && rawLimit >= 0 && rawLimit <= 50
      ? rawLimit
      : DEFAULT_SCHEDULED_DAILY_NOTIFICATION_LIMIT;
  return { quietHours, dailyLimit };
}

/** Pure policy evaluation for one scheduled-task notification at `now`. */
export function decideScheduledNotification(input: {
  policy: ScheduledNotificationPolicy;
  now: number;
  timeZone: string;
  sentToday: number;
}): ScheduledNotificationDecision {
  const settings = toGateSettings(input.policy);
  if (inQuietHours(settings, input.now, input.timeZone)) {
    return {
      kind: "defer",
      until: quietHoursEnd(settings, input.now, input.timeZone),
    };
  }
  const limit = settings.dailyLimit;
  if (limit > 0 && input.sentToday >= limit) {
    return { kind: "suppress", reason: "daily_limit" };
  }
  return { kind: "now" };
}

/** Concise digest body summarizing notifications held during quiet hours. */
export function formatScheduledDigestBody(items: readonly DeferredScheduledNotification[]): string {
  if (items.length === 0) return "";
  if (items.length === 1) {
    const only = items[0]!;
    const summary = only.body.replace(/\s+/gu, " ").trim();
    return summary ? `${only.taskName}: ${summary}`.slice(0, 120) : only.taskName.slice(0, 120);
  }
  const uniqueNames = [...new Set(items.map((item) => item.taskName))].slice(0, 3);
  const preview = uniqueNames.join(", ");
  return `${items.length} task updates while you were away (${preview})`.slice(0, 120);
}

/**
 * Stateful notification gate for chat/workspace scheduled tasks.
 * Tracks per-local-day notification counts, holds quiet-hours notifications in a
 * bounded queue (max 50), and arms a single timer to flush a morning digest.
 */
export function createScheduledNotificationGate(
  dependencies: ScheduledNotificationGateDependencies,
): ScheduledNotificationGate {
  const getNow = dependencies.now ?? Date.now;
  const getTimeZone = dependencies.timeZone ?? defaultTimeZone;
  const deferredQueue: DeferredScheduledNotification[] = [];
  let currentDayKey: string | undefined;
  let sentCount = 0;
  let digestTimer: ReturnType<typeof setTimeout> | undefined;
  let digestTargetAt: number | undefined;
  let stopped = false;

  function syncDay(now: number, timeZone: string): void {
    const dayKey = localDay(now, timeZone).key;
    if (currentDayKey !== dayKey) {
      currentDayKey = dayKey;
      sentCount = 0;
    }
  }

  function clearDigestTimer(): void {
    if (digestTimer !== undefined) {
      clearTimeout(digestTimer);
      digestTimer = undefined;
    }
    digestTargetAt = undefined;
  }

  function armDigestTimer(now: number, explicitTarget?: number): void {
    if (stopped || deferredQueue.length === 0) {
      clearDigestTimer();
      return;
    }
    const targetAt =
      explicitTarget ?? Math.min(...deferredQueue.map((entry) => entry.deliverAfter));
    if (digestTimer !== undefined && digestTargetAt === targetAt) return;
    clearDigestTimer();
    const remaining = Math.max(0, targetAt - now);
    const delay = Math.min(remaining, DIGEST_TIMER_SLICE_MS);
    digestTargetAt = targetAt;
    digestTimer = setTimeout(() => {
      digestTimer = undefined;
      digestTargetAt = undefined;
      void flushIfDue();
    }, delay);
    digestTimer.unref?.();
  }

  async function flushIfDue(at?: number): Promise<DeferredScheduledNotification[]> {
    if (stopped || deferredQueue.length === 0) {
      clearDigestTimer();
      return [];
    }
    const now = at ?? getNow();
    const timeZone = getTimeZone();
    syncDay(now, timeZone);
    const policy = await dependencies.getPolicy();
    if (stopped || deferredQueue.length === 0) {
      clearDigestTimer();
      return [];
    }
    const settings = toGateSettings(policy);
    if (inQuietHours(settings, now, timeZone)) {
      const nextEnd = quietHoursEnd(settings, now, timeZone);
      armDigestTimer(now, nextEnd);
      return [];
    }
    const quietDisabled =
      !settings.quietHours.enabled || settings.quietHours.start === settings.quietHours.end;
    const due: DeferredScheduledNotification[] = [];
    const remaining: DeferredScheduledNotification[] = [];
    for (const entry of deferredQueue) {
      if (quietDisabled || entry.deliverAfter <= now) due.push(entry);
      else remaining.push(entry);
    }
    if (due.length === 0) {
      armDigestTimer(now);
      return [];
    }
    deferredQueue.splice(0, deferredQueue.length, ...remaining);
    sentCount += 1;
    if (deferredQueue.length > 0) armDigestTimer(now);
    else clearDigestTimer();
    try {
      await dependencies.onDigest(due);
    } catch (error) {
      try {
        dependencies.onError?.(error);
      } catch {
        // Best-effort diagnostics only.
      }
    }
    return due;
  }

  return {
    async submit(item) {
      const now = getNow();
      const timeZone = getTimeZone();
      syncDay(now, timeZone);
      const policy = await dependencies.getPolicy();
      const decision = decideScheduledNotification({
        policy,
        now,
        timeZone,
        sentToday: sentCount,
      });
      if (decision.kind === "now") {
        sentCount += 1;
        return decision;
      }
      if (decision.kind === "defer") {
        if (deferredQueue.length >= MAX_DEFERRED_SCHEDULED_NOTIFICATIONS) {
          deferredQueue.splice(0, deferredQueue.length - MAX_DEFERRED_SCHEDULED_NOTIFICATIONS + 1);
        }
        deferredQueue.push({
          taskId: item.taskId,
          taskName: item.taskName,
          body: item.body,
          ...(item.chatId !== undefined ? { chatId: item.chatId } : {}),
          queuedAt: now,
          deliverAfter: decision.until,
        });
        armDigestTimer(now);
        return decision;
      }
      return decision;
    },

    flushIfDue,

    sentToday(at?: number): number {
      syncDay(at ?? getNow(), getTimeZone());
      return sentCount;
    },

    pending(): readonly DeferredScheduledNotification[] {
      return deferredQueue.map((entry) => ({ ...entry }));
    },

    stop(): void {
      stopped = true;
      clearDigestTimer();
    },
  };
}
