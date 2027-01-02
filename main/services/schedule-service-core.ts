import path from "node:path";
import { scheduledTaskScriptName, SCRIPT_REVIEW_REQUIRED } from "./schedule-script-policy.js";
import {
  nextScheduledRun,
  type ScheduledTaskRuntimeBatchEntry,
  type ScheduleStore,
} from "./schedule-store-core.js";
import type { ScheduledRun, ScheduledTask, ScheduledTaskInput } from "./types.js";

/**
 * What started a run. An automatic run carries the exact scheduled fire time it
 * claimed, so downstream submissions can derive a stable idempotency key
 * (`routine:<taskId>:<fireTime>`); a manual run carries its own unique key.
 * A catch-up re-runs one fire a paused Bot skipped: it names that skipped
 * run, so repeating the catch-up reuses the same idempotency key.
 */
export type ScheduledRunTrigger =
  | {
      kind: "automatic";
      fireTime: number;
      routineTiming?: import("./bot-routines-port.js").BotRoutineTiming;
    }
  | { kind: "manual"; key: string }
  | {
      kind: "catch_up";
      missedRunId: string;
      missedAt: number;
      routineTiming?: import("./bot-routines-port.js").BotRoutineTiming;
    }
  /** A delayed retry of a failed Bot routine fire, replayed from its pending entry. */
  | {
      kind: "retry";
      requestId: string;
      failedRunId: string;
      attempt: 1 | 2;
      verifiedToolFree?: true;
      observeOnly?: true;
      routineTiming?: import("./bot-routines-port.js").BotRoutineTiming;
    }
  /** An event routine's run: what happened, as untrusted data for the Bot. */
  | {
      kind: "event";
      eventId: string;
      source: "file_change" | "webhook" | "watch";
      payload: string;
    };

interface ScheduleExecutionLike {
  /** Protected choice is saved before the pending-fire receipt is published. */
  claimRoutineExecution?(task: ScheduledTask, trigger: ScheduledRunTrigger): Promise<unknown>;
  run(task: ScheduledTask, runId?: string, trigger?: ScheduledRunTrigger): Promise<ScheduledRun>;
  cancel(taskId: string): boolean;
  cancelAll(): void;
}

interface RunningTask {
  promise: Promise<ScheduledRun>;
  cancelRequested: boolean;
  automatic: boolean;
  executionStarted: boolean;
  isCurrent(): boolean;
  workspaceId?: string;
  workspaceReady: Promise<void>;
}

type DispatchOptions = { runId?: string; expectedUpdatedAt?: number } &
  (
  /** `missedAt`: the overdue fire a startup catch-up claims, captured when it was queued. */
  | { automatic: true; isCurrent: () => boolean; missedAt?: number; recovery?: boolean }
    | {
        automatic: false;
        catchUp?: Extract<ScheduledRunTrigger, { kind: "catch_up" }>;
        event?: Extract<ScheduledRunTrigger, { kind: "event" }>;
      }
  );

type DispatchResult =
  | { kind: "skipped"; reason: "already-running" }
  | { kind: "dispatched"; completion: Promise<ScheduledRun> };

/**
 * An automatic dispatch with no fire left to claim: its missed fire was
 * already claimed, or its fire time has not arrived yet. Running
 * it would execute early under a future fire's idempotency key.
 */
export class UnclaimableScheduledFire extends Error {}

/**
 * The task can no longer run at all: it was deleted, paused or turned off
 * (or scheduled tasks are), or it no longer has a trigger. An event for it is
 * dropped; any other failure leaves the event to be tried again.
 */
export class ScheduledTaskIneligible extends Error {
  constructor(
    readonly reason: "missing" | "paused" | "no_trigger",
    message: string,
  ) {
    super(message);
    this.name = "ScheduledTaskIneligible";
  }
}

/** Structured Bot recurrences coalesce sleep into their newest due occurrence. */
function latestBotOccurrence(task: ScheduledTask, due: number, now: number): number {
  if (!task.botId || !task.routineSchedule || task.routineSchedule.kind === "once" || due > now)
    return due;
  // Supported daily/weekday/weekly schedules have at most9 fires in8days,
  // including a DST fold. An arbitrary legacy cron is not reinterpreted here.
  let next = nextScheduledRun(
    task.cron,
    task.timezone,
    new Date(Math.max(due, now - 8 * 24 * 60 * 60_000) - 1),
  );
  let latest = due;
  for (let count = 0; next !== undefined && next <= now && count < 32; count++) {
    latest = next;
    const following = nextScheduledRun(task.cron, task.timezone, new Date(next + 1));
    if (following !== undefined && following <= next)
      throw new Error("This routine's occurrences could not be determined safely.");
    next = following;
  }
  if (next !== undefined && next <= now)
    throw new Error("This routine has too many due occurrences.");
  return latest;
}

/** A chat task's automatic fire this late is skipped. Bot routines keep their own catch-up rules. */
export const CHAT_TASK_LATE_LIMIT_MS = 12 * 60 * 60_000;
/** Failed runs in a row that pause a chat task. */
export const CHAT_TASK_FAILURES_TO_PAUSE = 3;

const TOO_LATE_OUTPUT =
  "Skipped: this run was more than 12 hours late (the computer was asleep or Aiden was closed). The task runs again at its next time.";
const EXPIRED_OUTPUT =
  "Skipped: this task passed its expiry deadline before running. It has been turned off.";

/**
 * Compute the next scheduled run timestamp for a task at `now`:
 * - trigger tasks have no clock schedule (`undefined`)
 * - expired tasks (`now >= expiresAt`) have no future run (`undefined`)
 * - one-shot `runAt` tasks run once at `runAt` if still in the future and not past `expiresAt`
 * - cron tasks return `undefined` if the next occurrence exceeds `expiresAt`
 */
export function computeNextRun(
  task: Pick<ScheduledTask, "trigger" | "expiresAt" | "runAt" | "cron" | "timezone">,
  now: number = Date.now(),
): number | undefined {
  if (task.trigger) return undefined;
  if (task.expiresAt !== undefined && now >= task.expiresAt) return undefined;
  if (task.runAt !== undefined) {
    if (task.expiresAt !== undefined && task.runAt > task.expiresAt) return undefined;
    return task.runAt > now ? task.runAt : undefined;
  }
  const next = nextScheduledRun(task.cron, task.timezone, new Date(now));
  if (task.expiresAt !== undefined && next > task.expiresAt) return undefined;
  return next;
}

/**
 * A chat task's missed fire runs once only when its most recent missed time
 * is under 12 hours ago; otherwise it is skipped and waits for its next time.
 */
function chatFireTooLate(task: ScheduledTask, fireTime: number, now: number): boolean {
  if (task.botId !== undefined || now - fireTime <= CHAT_TASK_LATE_LIMIT_MS) return false;
  try {
    return (
      nextScheduledRun(task.cron, task.timezone, new Date(now - CHAT_TASK_LATE_LIMIT_MS)) > now
    );
  } catch {
    return true;
  }
}

export interface CatchUpQueueOptions {
  /** Missed runs allowed to execute at once. */
  concurrency?: number;
  /** Minimum spacing between catch-up starts. */
  staggerMs?: number;
  /** True while catch-up should wait, for example while the screen is locked. */
  shouldDefer?: () => boolean;
}

export const CATCH_UP_CONCURRENCY = 2;
export const CATCH_UP_STAGGER_MS = 3_000;

/**
 * Bounded, staggered admission for missed scheduled runs, so a restart after
 * a long sleep does not start every overdue automation at once. Deferred work
 * waits for `reevaluate()`; entries that stop being current are dropped.
 */
export function createCatchUpQueue(options: CatchUpQueueOptions = {}) {
  const concurrency = Math.max(1, options.concurrency ?? CATCH_UP_CONCURRENCY);
  const staggerMs = Math.max(0, options.staggerMs ?? CATCH_UP_STAGGER_MS);
  let shouldDefer = options.shouldDefer ?? (() => false);
  const pending: Array<{
    run: () => Promise<unknown> | undefined;
    isCurrent: () => boolean;
    onDrop?: () => void;
  }> = [];
  let active = 0;
  let generation = 0;
  let lastStartAt = Number.NEGATIVE_INFINITY;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const notifyDrop = (entry: { onDrop?: () => void }) => {
    try {
      entry.onDrop?.();
    } catch {
      // Drop cleanup must never break queue pumping or clearing.
    }
  };

  const deferred = () => {
    try {
      return shouldDefer();
    } catch {
      return false;
    }
  };

  function pruneStale(): void {
    let write = 0;
    for (let read = 0; read < pending.length; read += 1) {
      const entry = pending[read]!;
      if (entry.isCurrent()) {
        pending[write++] = entry;
      } else {
        notifyDrop(entry);
      }
    }
    pending.length = write;
  }

  function pump(): void {
    pruneStale();
    if (timer !== undefined) return;
    if (pending.length === 0 || active >= concurrency || deferred()) return;
    const now = Date.now();
    if (lastStartAt > now) lastStartAt = Number.NEGATIVE_INFINITY;
    const wait = lastStartAt + staggerMs - now;
    if (wait > 0) {
      timer = setTimeout(() => {
        timer = undefined;
        pump();
      }, wait);
      timer.unref?.();
      return;
    }
    const next = pending.shift()!;
    lastStartAt = now;
    active += 1;
    const startedIn = generation;
    let completion: Promise<unknown> | undefined;
    try {
      completion = next.run();
    } catch {
      completion = undefined;
    }
    void Promise.resolve(completion)
      .catch(() => undefined)
      .finally(() => {
        if (startedIn !== generation) return;
        active -= 1;
        pump();
      });
    pump();
  }

  return {
    enqueue(
      run: () => Promise<unknown> | undefined,
      isCurrent: () => boolean,
      onDrop?: () => void,
    ): void {
      pending.push({ run, isCurrent, onDrop });
      pump();
    },
    /** Retry deferred or waiting work, for example after resume or unlock. */
    reevaluate(): void {
      pump();
    },
    setDeferPolicy(policy: () => boolean): void {
      shouldDefer = policy;
      pump();
    },
    /** Drop queued work; runs already started are being cancelled and stop counting. */
    clear(): void {
      generation += 1;
      active = 0;
      lastStartAt = Number.NEGATIVE_INFINITY;
      const dropped = pending.splice(0, pending.length);
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
      for (const entry of dropped) notifyDrop(entry);
    },
    get active(): number {
      return active;
    },
    get pending(): number {
      return pending.length;
    },
  };
}

export const WALL_CLOCK_MAX_SLICE_MS = 60_000;
export const WALL_CLOCK_MIN_REFIRE_MS = 100;
export const WALL_CLOCK_ERROR_BACKOFF_MS = 5_000;
/** Fires arriving within this window while awake run on time even when the screen is locked. */
export const ON_TIME_TOLERANCE_MS = 30_000;

interface WallClockTimerOptions {
  maxSliceMs?: number;
  minRefireMs?: number;
  onDue: (catchUp?: boolean) => void;
}

/**
 * Single bounded wall-clock timer loop. Every sleep slice is capped at
 * `maxSliceMs` (60 s) so silent wall-clock jumps reconcile within one slice,
 * `minRefireMs` prevents tight spin loops, and explicit `suspend()`/`resume()`
 * controls pause arming across OS sleep and reconcile immediately on wake.
 */
function createWallClockTimer(options: WallClockTimerOptions) {
  const maxSliceMs = Math.max(1, options.maxSliceMs ?? WALL_CLOCK_MAX_SLICE_MS);
  const minRefireMs = Math.max(1, options.minRefireMs ?? WALL_CLOCK_MIN_REFIRE_MS);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let targetWakeAt: number | undefined;
  let suspended = false;
  let lastFiredAt = Number.NEGATIVE_INFINITY;

  function clear(): void {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function scheduleSlice(): void {
    clear();
    if (suspended || targetWakeAt === undefined) return;
    const now = Date.now();
    if (lastFiredAt > now) lastFiredAt = Number.NEGATIVE_INFINITY;
    const earliestAllowed = lastFiredAt + minRefireMs;
    const effectiveTarget = Math.max(targetWakeAt, earliestAllowed);
    const remaining = effectiveTarget - now;
    if (remaining <= 0) {
      lastFiredAt = now;
      targetWakeAt = undefined;
      options.onDue(false);
      return;
    }
    const delay = Math.min(maxSliceMs, remaining);
    timer = setTimeout(() => {
      timer = undefined;
      if (suspended) return;
      if (targetWakeAt === undefined) return;
      const wokenAt = Date.now();
      if (wokenAt < targetWakeAt) {
        scheduleSlice();
        return;
      }
      lastFiredAt = wokenAt;
      targetWakeAt = undefined;
      options.onDue(false);
    }, delay);
    timer.unref?.();
  }

  return {
    arm(wakeAt: number | undefined): void {
      targetWakeAt = wakeAt;
      if (wakeAt === undefined) {
        clear();
        return;
      }
      scheduleSlice();
    },
    armEarlier(wakeAt: number): void {
      if (targetWakeAt !== undefined && targetWakeAt <= wakeAt) return;
      targetWakeAt = wakeAt;
      scheduleSlice();
    },
    suspend(): void {
      suspended = true;
      clear();
    },
    resume(catchUp = false): void {
      suspended = false;
      clear();
      targetWakeAt = undefined;
      lastFiredAt = Date.now();
      options.onDue(catchUp);
    },
    stop(): void {
      suspended = false;
      targetWakeAt = undefined;
      lastFiredAt = Number.NEGATIVE_INFINITY;
      clear();
    },
    get isSuspended(): boolean {
      return suspended;
    },
  };
}

export interface ScheduleServiceDependencies {
  store: ScheduleStore;
  execution: ScheduleExecutionLike;
  globallyEnabled(): Promise<boolean>;
  broadcast(payload: Record<string, unknown>): void;
  warn(message: string): void;
  error(message: string, cause: unknown): void;
  catchUp?: CatchUpQueueOptions;
  /** Three failed runs in a row paused a chat task: one card where its runs land. */
  pausedAfterFailures?(task: ScheduledTask, error: string): Promise<void>;
  /** Test seam for the periodic pending-fire reconciliation scan. */
  pendingRetryIntervalMs?: number;
  /**
   * Rechecks a script task's or script watch's reviewed file identity (root,
   * file and workspace device/inode) before it is turned back on. Throws
   * SCRIPT_REVIEW_REQUIRED when the file changed. Without it, resuming a
   * script task fails closed.
   */
  verifyScriptBinding?(task: ScheduledTask): Promise<void>;
}

export function createScheduleServiceCore(dependencies: ScheduleServiceDependencies) {
  const { store, execution } = dependencies;
  const taskTokens = new Map<string, symbol>();
  const pendingPlanTokens = new Map<string, symbol>();
  const dueQueued = new Map<string, symbol>();
  const dueRetryAt = new Map<string, { at: number; failures: number }>();
  const runningTasks = new Map<string, RunningTask>();
  const lifecycleTails = new Map<string, Promise<void>>();
  const blockedWorkspaces = new Set<string>();
  let started = false;
  let globallyEnabled = true;
  let startupRevision = 0;
  let manualRunSequence = 0;
  const catchUp = createCatchUpQueue(dependencies.catchUp);
  const pendingRecoveryQueued = new Map<string, symbol>();
  const pendingRetryAt = new Map<string, { at: number; failures: number }>();
  let processDuePromise: Promise<void> | undefined;
  let processDuePending = false;
  let processDueCatchUp = false;
  let scanFailures = 0;
  let unsubscribePendingFire: (() => void) | undefined;
  const PENDING_RETRY_INTERVAL_MS = Math.max(1, dependencies.pendingRetryIntervalMs ?? 60_000);
  const PENDING_RETRY_MAX_MS = 15 * 60_000;
  const wallClockTimer = createWallClockTimer({
    maxSliceMs: WALL_CLOCK_MAX_SLICE_MS,
    minRefireMs: Math.min(WALL_CLOCK_MIN_REFIRE_MS, PENDING_RETRY_INTERVAL_MS),
    onDue: (catchUpMode = false) => {
      void requestProcessDue(catchUpMode);
    },
  });

  const throwIfAborted = (signal: AbortSignal | undefined, action: string) => {
    if (signal?.aborted) throw new Error(`Scheduled task ${action} was cancelled.`);
  };

  async function withTaskLifecycle<T>(taskId: string, operation: () => Promise<T>): Promise<T> {
    const previous = lifecycleTails.get(taskId) ?? Promise.resolve();
    let release: () => void = () => {};
    const current = new Promise<void>((resolve) => {
      release = resolve;
    });
    const tail = previous.catch(() => undefined).then(() => current);
    lifecycleTails.set(taskId, tail);
    await previous.catch(() => undefined);
    try {
      return await operation();
    } finally {
      release();
      if (lifecycleTails.get(taskId) === tail) lifecycleTails.delete(taskId);
    }
  }

  function stopJob(taskId: string): void {
    taskTokens.delete(taskId);
    pendingPlanTokens.delete(taskId);
    dueQueued.delete(taskId);
    dueRetryAt.delete(taskId);
  }

  function stopAllJobs(): void {
    taskTokens.clear();
    pendingPlanTokens.clear();
    dueQueued.clear();
    dueRetryAt.clear();
    scanFailures = 0;
    wallClockTimer.stop();
  }

  async function advanceBeforeRun(
    task: ScheduledTask,
    fireTime: number,
    isCurrent: () => boolean,
    occurrenceTime = fireTime,
  ): Promise<ScheduledTask> {
    if (task.botId) {
      const nextRunAt =
        task.routineSchedule?.kind === "once" ? undefined : computeNextRun(task, Date.now() + 1);
      return store.claimRoutineFire(
        task.id,
        fireTime,
        nextRunAt,
        isCurrent,
        occurrenceTime,
        !task.wakeUp && execution.claimRoutineExecution
          ? (current) =>
              execution.claimRoutineExecution!(current, {
                kind: "automatic",
                fireTime: occurrenceTime,
                routineTiming: { scheduledFor: occurrenceTime, timezone: current.timezone },
              }).then(() => undefined)
          : undefined,
      );
    }
    // A one-off routine is spent by the claim itself, so cron (which has no
    // year field) can never repeat it on the same date next year.
    if (task.routineSchedule?.kind === "once") {
      return store.updateRuntime(task.id, { enabled: false, nextRunAt: undefined }, isCurrent);
    }
    // Clear nextRunAt on claim so a one-shot task cannot be double-claimed while running;
    // it is marked disabled and completed once the run finishes.
    if (task.runAt !== undefined) {
      return store.updateRuntime(task.id, { nextRunAt: undefined }, isCurrent);
    }
    return store.updateRuntime(
      task.id,
      {
        nextRunAt: task.enabled ? computeNextRun(task, Date.now() + 1) : undefined,
      },
      isCurrent,
    );
  }

  async function recordUnexpectedFailure(
    task: ScheduledTask,
    cause: unknown,
    isCurrent: () => boolean,
  ): Promise<void> {
    if (!isCurrent()) return;
    const message = cause instanceof Error ? cause.message : String(cause);
    try {
      await store.recordRun(
        {
          taskId: task.id,
          startedAt: Date.now(),
          finishedAt: Date.now(),
          result: "error",
          output: "",
          error: message,
          chatId: task.chatId,
        },
        isCurrent,
      );
      if (!isCurrent()) return;
      dependencies.error(`Scheduled task ${task.id} failed outside its execution boundary.`, cause);
      dependencies.broadcast({ taskId: task.id });
    } catch (recordError) {
      if (!isCurrent()) return;
      dependencies.error(`Could not record failure for scheduled task ${task.id}.`, recordError);
    }
  }

  /** A run that failed or was refused; a stopped, silent, precheck_silent, or expired run isn't a failure. */
  const failedRun = (value: ScheduledRun) =>
    (value.result === "error" || (value.result === "blocked" && !value.cancelled)) &&
    value.reason !== "precheck_silent" &&
    value.reason !== "expired";

  /**
   * After an unattended run fails: the third failure in a row (since the last
   * such pause, or since the task was turned back on) turns a chat task off
   * with one card in its landing chat.
   */

  async function pauseAfterRepeatedFailures(
    taskId: string,
    run: ScheduledRun,
    isCurrent: () => boolean,
  ): Promise<void> {
    if (!failedRun(run) || !isCurrent()) return;
    try {
      const task = await store.get(taskId);
      if (!task || task.botId !== undefined || !task.enabled) return;
      if (run.error === SCRIPT_REVIEW_REQUIRED) {
        if (!isCurrent()) return;
        await store.updateRuntime(
          taskId,
          {
            enabled: false,
            nextRunAt: undefined,
            lastError: SCRIPT_REVIEW_REQUIRED,
          },
          isCurrent,
        );
        stopJob(taskId);
        dependencies.broadcast({ taskId });
        return;
      }
      // Since the last pause or since the task was turned back on. Skipped and
      // stopped runs don't count; a failed run started by hand doesn't either,
      // though one that worked still ends the streak. A refusal counts.
      const since = task.failurePausedAt ?? 0;
      const recent = (await store.runs(taskId))
        .filter(
          (value) =>
            value.startedAt > since &&
            value.result !== "skipped" &&
            value.reason !== "precheck_silent" &&
            value.reason !== "expired" &&
            !value.cancelled &&
            !(value.byHand && failedRun(value)),
        )
        .slice(0, CHAT_TASK_FAILURES_TO_PAUSE);
      if (recent.length < CHAT_TASK_FAILURES_TO_PAUSE || !recent.every(failedRun)) return;
      if (!isCurrent()) return;
      const error = run.error ?? "";
      const paused = await store.updateRuntime(
        taskId,
        {
          enabled: false,
          nextRunAt: undefined,
          failurePausedAt: Date.now(),
          lastError:
            `Paused after ${CHAT_TASK_FAILURES_TO_PAUSE} failed runs in a row${error ? `: ${error}` : "."}`.slice(
              0,
              4_096,
            ),
        },
        isCurrent,
      );
      stopJob(taskId);
      dependencies.broadcast({ taskId });
      await dependencies.pausedAfterFailures?.(paused, error);
    } catch (error) {
      if (isCurrent())
        dependencies.error(
          `Could not pause scheduled task ${taskId} after repeated failures.`,
          error,
        );
    }
  }

  function dispatch(taskId: string, options: DispatchOptions): DispatchResult {
    if (options.automatic && !options.isCurrent()) {
      throw new Error("This scheduled task was cancelled.");
    }
    const previous = runningTasks.get(taskId);
    if (previous) {
      if (!previous.automatic || previous.executionStarted || previous.isCurrent()) {
        return { kind: "skipped", reason: "already-running" };
      }
      // Supersede only obsolete automatic preparation. It cannot enter execution
      // or publish its pending claim once cancelled; real runs retain their slot.
      previous.cancelRequested = true;
    }
    let resolveWorkspaceReady: () => void = () => {};
    let workspaceResolved = false;
    const state: RunningTask = {
      cancelRequested: false,
      automatic: options.automatic,
      executionStarted: false,
      isCurrent: () => !state.cancelRequested && (!options.automatic || options.isCurrent()),
      promise: Promise.resolve(undefined as never),
      workspaceReady: new Promise<void>((resolve) => {
        resolveWorkspaceReady = resolve;
      }),
    };
    const isCurrent = state.isCurrent;
    const operation = (async () => {
      try {
        const task = await store.get(taskId);
        if (!task)
          throw new ScheduledTaskIneligible("missing", `Scheduled task ${taskId} not found.`);
        if (
          options.expectedUpdatedAt !== undefined &&
          task.updatedAt !== options.expectedUpdatedAt
        ) {
          throw new Error("This automation changed. Refresh it before trying again.");
        }
        const scriptName = scheduledTaskScriptName(task);
        if (
          scriptName !== undefined &&
          (!task.scriptBinding || path.basename(task.scriptBinding.selection) !== scriptName)
        ) {
          throw new Error(SCRIPT_REVIEW_REQUIRED);
        }
        state.workspaceId = task.workspaceId;
        workspaceResolved = true;
        resolveWorkspaceReady();
        if (task.workspaceId && blockedWorkspaces.has(task.workspaceId)) {
          throw new Error("This scheduled task's workspace is changing or unavailable.");
        }
        // A one-time Bot routine is disabled as soon as its fire is claimed.
        // Its recorded paused skip may still be caught up after the person
        // resumes the Bot, but only for that exact, most recent fire.
        let spentOnceCatchUp = false;
        if (
          !options.automatic &&
          options.catchUp !== undefined &&
          !task.enabled &&
          task.routineSchedule?.kind === "once"
        ) {
          const [latest] = await store.runs(task.id);
          spentOnceCatchUp =
            latest?.id === options.catchUp.missedRunId &&
            latest.result === "skipped" &&
            latest.reason === "bot_paused";
        }
        const event = options.automatic ? undefined : options.event;
        if (
          (options.automatic || options.catchUp !== undefined || event !== undefined) &&
          (!started ||
            !globallyEnabled ||
            (!task.enabled && !spentOnceCatchUp && !options.automatic))
        ) {
          throw new ScheduledTaskIneligible("paused", "This scheduled task is paused.");
        }
        // A trigger's event only runs the task that still has a trigger; a
        // task turned back into a scheduled one ignores what was queued.
        if (event !== undefined && (!task.trigger || task.botId !== undefined)) {
          throw new ScheduledTaskIneligible(
            "no_trigger",
            "This scheduled task no longer has a trigger.",
          );
        }
        if (options.automatic && !options.recovery && !task.enabled)
          throw new ScheduledTaskIneligible("paused", "This scheduled task is paused.");
        if (!isCurrent()) throw new Error("This scheduled task was cancelled.");
        const scheduledFireTime = options.automatic
          ? (options.missedAt ?? task.nextRunAt)
          : undefined;
        const fireTime = options.automatic ? (scheduledFireTime ?? Date.now()) : undefined;
        const missedFireClaimed =
          options.automatic &&
          !options.recovery &&
          options.missedAt !== undefined &&
          task.nextRunAt !== options.missedAt;
        if (missedFireClaimed) {
          throw new UnclaimableScheduledFire(`Scheduled task ${taskId} has no due fire to claim.`);
        }
        const nowMs = Date.now();
        // Allow up to 5s of timer-wakeup jitter when a scheduled fire lands exactly on expiresAt
        // (e.g. a one-shot task with runAt === expiresAt), while still refusing runs after expiresAt.
        const effectiveExpiry =
          task.expiresAt !== undefined &&
          event === undefined &&
          scheduledFireTime === task.expiresAt
            ? task.expiresAt + 5_000
            : task.expiresAt;
        if (
          ((options.automatic && !options.recovery) || event !== undefined) &&
          effectiveExpiry !== undefined &&
          nowMs > effectiveExpiry
        ) {
          await store.updateRuntime(
            task.id,
            { enabled: false, completedAt: nowMs, nextRunAt: undefined },
            isCurrent,
          );
          if (!isCurrent()) throw new Error("This scheduled task was cancelled.");
          const skippedInput: ScheduledRun = {
            id: `expired:${task.id}:${nowMs}`,
            taskId: task.id,
            startedAt: nowMs,
            finishedAt: nowMs,
            result: "skipped",
            reason: "expired",
            output: EXPIRED_OUTPUT,
            chatId: task.chatId,
          };
          let skipped: ScheduledRun = skippedInput;
          try {
            skipped = await store.recordRun(skippedInput, isCurrent);
          } catch (recordError) {
            dependencies.error(
              `Could not record expired skip for scheduled task ${task.id}.`,
              recordError,
            );
          }
          dueRetryAt.delete(task.id);
          stopJob(task.id);
          dependencies.broadcast({ taskId: task.id });
          return skipped;
        }
        if (options.automatic && !options.recovery && scheduledFireTime === undefined) {
          throw new UnclaimableScheduledFire(`Scheduled task ${taskId} has no due fire to claim.`);
        }
        if (fireTime !== undefined && fireTime > nowMs) {
          throw new UnclaimableScheduledFire(`Scheduled task ${taskId} has no due fire to claim.`);
        }
        // A chat task's fire more than 12 hours late (startup catch-up or a
        // timer that woke from sleep) is recorded skipped; the claim moves the
        // task on to its next time.
        if (
          options.automatic &&
          !options.recovery &&
          chatFireTooLate(task, fireTime!, Date.now())
        ) {
          const claimed = await advanceBeforeRun(task, fireTime!, isCurrent);
          dueRetryAt.delete(task.id);
          if (!isCurrent()) throw new Error("This scheduled task was cancelled.");
          const at = Date.now();
          if (
            claimed.enabled &&
            (task.runAt !== undefined ||
              (task.expiresAt !== undefined && claimed.nextRunAt === undefined))
          ) {
            await store.updateRuntime(
              task.id,
              { enabled: false, completedAt: at, nextRunAt: undefined },
              isCurrent,
            );
            if (!isCurrent()) throw new Error("This scheduled task was cancelled.");
          }
          const skippedInput: ScheduledRun = {
            id: `late:${task.id}:${fireTime}`,
            taskId: task.id,
            startedAt: at,
            finishedAt: at,
            result: "skipped",
            reason: "too_late",
            output: TOO_LATE_OUTPUT,
            chatId: claimed.chatId,
          };
          let skipped: ScheduledRun = skippedInput;
          try {
            skipped = await store.recordRun(skippedInput, isCurrent);
          } catch (recordError) {
            dependencies.error(
              `Could not record late skip for scheduled task ${task.id}.`,
              recordError,
            );
          }
          if (
            !claimed.enabled ||
            task.runAt !== undefined ||
            (task.expiresAt !== undefined && claimed.nextRunAt === undefined)
          ) {
            stopJob(task.id);
          }
          dependencies.broadcast({ taskId: task.id });
          return skipped;
        }
        const pendingFire =
          options.automatic && options.recovery
            ? task.pendingRoutineFires?.find((fire) => fire.fireTime === fireTime)
            : undefined;
        if (options.automatic && options.recovery && !pendingFire)
          throw new UnclaimableScheduledFire(`Routine ${taskId} has no pending fire to recover.`);
        // A superseded retry can still owe an admitted answer or delivery.
        // The executor checks both receipts before deciding to drop it.
        const observeOnly =
          pendingFire?.retry &&
          (pendingFire.observeOnly ||
            pendingFire.prompt !== task.prompt ||
            (task.nextRunAt !== undefined && task.nextRunAt <= Date.now()) ||
            (task.lastRunAt ?? 0) > pendingFire.fireTime);
        const occurrenceTime =
          options.automatic && !options.recovery
            ? latestBotOccurrence(task, fireTime!, Date.now())
            : fireTime;
        const claimed =
          options.automatic && !options.recovery
            ? await advanceBeforeRun(task, fireTime!, isCurrent, occurrenceTime)
            : task;
        if (options.automatic && !options.recovery) dueRetryAt.delete(task.id);
        if (!isCurrent()) throw new Error("This scheduled task was cancelled.");
        if (options.automatic && !claimed.enabled) {
          stopJob(task.id);
          dependencies.broadcast({ taskId: task.id });
        }
        state.executionStarted = true;
        const trigger: ScheduledRunTrigger = pendingFire?.retry
          ? {
              kind: "retry",
              requestId: pendingFire.requestId,
              ...pendingFire.retry,
              ...(pendingFire.routineTiming ? { routineTiming: pendingFire.routineTiming } : {}),
              ...(observeOnly && { observeOnly: true }),
            }
          : options.automatic
            ? {
                kind: "automatic",
                fireTime: occurrenceTime!,
                ...(task.botId
                  ? {
                      routineTiming: pendingFire?.routineTiming ?? {
                        scheduledFor: occurrenceTime!,
                        timezone: claimed.timezone,
                      },
                    }
                  : {}),
              }
            : (options.catchUp ??
              options.event ?? {
                kind: "manual",
                key: options.runId ?? `${Date.now()}-${++manualRunSequence}`,
              });
        const executionTask = pendingFire
          ? {
              ...claimed,
              prompt: pendingFire.prompt,
              name: pendingFire.name,
              ...(pendingFire.routineTiming?.timezone
                ? { timezone: pendingFire.routineTiming.timezone }
                : {}),
            }
          : claimed;
        const run = await execution.run(
          executionTask,
          pendingFire?.requestId ?? options.runId,
          trigger,
        );
        // When a one-shot runAt task finishes, or a cron task's next occurrence
        // exceeds its expiresAt deadline, complete and disable the task.
        if (
          options.automatic &&
          !options.recovery &&
          !task.trigger &&
          isCurrent() &&
          (task.runAt !== undefined ||
            (task.expiresAt !== undefined && computeNextRun(claimed, Date.now()) === undefined))
        ) {
          const finishedAt = Date.now();
          await store.updateRuntime(
            task.id,
            { enabled: false, completedAt: finishedAt, nextRunAt: undefined },
            isCurrent,
          );
          stopJob(task.id);
          dependencies.broadcast({ taskId: task.id });
        }
        // Only unattended runs pause a task; one you started by hand never does.
        if (task.botId === undefined && (options.automatic || event !== undefined)) {
          await pauseAfterRepeatedFailures(task.id, run, isCurrent);
        }
        return run;
      } catch (error) {
        if (
          options.automatic &&
          !options.recovery &&
          !state.executionStarted &&
          !(error instanceof UnclaimableScheduledFire) &&
          !(error instanceof ScheduledTaskIneligible) &&
          isCurrent()
        ) {
          const failures = Math.min((dueRetryAt.get(taskId)?.failures ?? 0) + 1, 5);
          const backoffMs = Math.min(
            PENDING_RETRY_INTERVAL_MS * 2 ** (failures - 1),
            PENDING_RETRY_MAX_MS,
          );
          dueRetryAt.set(taskId, {
            at: Date.now() + backoffMs,
            failures,
          });
        }
        throw error;
      } finally {
        if (!workspaceResolved) {
          workspaceResolved = true;
          resolveWorkspaceReady();
        }
      }
    })();
    state.promise = operation.finally(() => {
      if (runningTasks.get(taskId) === state) runningTasks.delete(taskId);
      if (started && globallyEnabled && !wallClockTimer.isSuspended) {
        if (options.automatic && !options.recovery) {
          void store
            .get(taskId)
            .then((latest) => {
              if (!started || !globallyEnabled) return;
              const pending = latest?.pendingRoutineFires ?? [];
              if (pending.length > 0 && !pendingRetryAt.has(taskId)) {
                const nowMs = Date.now();
                const futureRetries = pending.every((fire) => fire.retry && fire.fireTime > nowMs)
                  ? Math.min(...pending.map((fire) => fire.fireTime))
                  : undefined;
                pendingRetryAt.set(
                  taskId,
                  futureRetries !== undefined
                    ? { at: futureRetries, failures: 0 }
                    : { at: nowMs + PENDING_RETRY_INTERVAL_MS, failures: 1 },
                );
              }
            })
            .catch(() => undefined)
            .finally(() => {
              if (started && globallyEnabled && !wallClockTimer.isSuspended) {
                void requestProcessDue();
              }
            });
        } else {
          void requestProcessDue();
        }
      }
    });
    runningTasks.set(taskId, state);
    return { kind: "dispatched", completion: state.promise };
  }

  async function cancelAndSettle(taskId?: string): Promise<void> {
    const selected = taskId
      ? [...runningTasks.entries()].filter(([id]) => id === taskId)
      : [...runningTasks.entries()];
    for (const [, state] of selected) state.cancelRequested = true;
    if (taskId) execution.cancel(taskId);
    else execution.cancelAll();
    await Promise.allSettled(selected.map(([, state]) => state.promise));
  }

  async function cancelWorkspaceAndSettle(workspaceId: string): Promise<void> {
    const snapshot = [...runningTasks.entries()];
    await Promise.all(snapshot.map(([, state]) => state.workspaceReady));
    const selected = snapshot.filter(([, state]) => state.workspaceId === workspaceId);
    for (const [taskId, state] of selected) {
      state.cancelRequested = true;
      if (runningTasks.get(taskId) === state) execution.cancel(taskId);
    }
    await Promise.allSettled(selected.map(([, state]) => state.promise));
  }

  interface PlannedScheduleUpdate {
    taskId: string;
    planToken: symbol;
    broadcastOnCommit: boolean;
    stillOwnsPlan(): boolean;
    entry: ScheduledTaskRuntimeBatchEntry;
  }

  function planSchedule(
    task: ScheduledTask,
    isCurrent: () => boolean,
    preserveNextRunAt: boolean,
  ): { armed: boolean; update?: PlannedScheduleUpdate } {
    stopJob(task.id);
    if (
      !isCurrent() ||
      !started ||
      !globallyEnabled ||
      !task.enabled ||
      (task.workspaceId !== undefined && blockedWorkspaces.has(task.workspaceId))
    ) {
      return { armed: false };
    }
    // A trigger task has no clock schedule: its watch or link starts it (runEvent).
    if (task.trigger) return { armed: false };
    const nowMs = Date.now();
    const nextRunAt = computeNextRun(task, nowMs);
    const makePendingUpdate = (
      patch: ScheduledTaskRuntimeBatchEntry["patch"],
      broadcastOnCommit: boolean,
    ): PlannedScheduleUpdate => {
      const planToken = Symbol(`${broadcastOnCommit ? "expire" : "scheduled"}:${task.id}`);
      pendingPlanTokens.set(task.id, planToken);
      const stillOwnsPlan = () =>
        isCurrent() &&
        started &&
        globallyEnabled &&
        pendingPlanTokens.get(task.id) === planToken &&
        !(task.workspaceId !== undefined && blockedWorkspaces.has(task.workspaceId));
      return {
        taskId: task.id,
        planToken,
        broadcastOnCommit,
        stillOwnsPlan,
        entry: {
          id: task.id,
          patch,
          expectedUpdatedAt: task.updatedAt,
          isCurrent: stillOwnsPlan,
        },
      };
    };

    if (task.runAt !== undefined) {
      if (!preserveNextRunAt) {
        if (nextRunAt === undefined) {
          return {
            armed: false,
            update: makePendingUpdate(
              { enabled: false, completedAt: nowMs, nextRunAt: undefined },
              true,
            ),
          };
        }
        if (nextRunAt !== task.nextRunAt) {
          return {
            armed: true,
            update: makePendingUpdate({ nextRunAt }, false),
          };
        }
      }
      if (!isCurrent() || !started || !globallyEnabled) return { armed: false };
      taskTokens.set(task.id, Symbol(`scheduled:${task.id}`));
      return { armed: true };
    }

    if (!preserveNextRunAt && task.expiresAt !== undefined && nowMs > task.expiresAt) {
      return {
        armed: false,
        update: makePendingUpdate(
          { enabled: false, completedAt: nowMs, nextRunAt: undefined },
          true,
        ),
      };
    }

    // An overdue task stays due until dispatch publishes its claim.
    if (!preserveNextRunAt && nextRunAt !== task.nextRunAt) {
      return {
        armed: true,
        update: makePendingUpdate({ nextRunAt }, false),
      };
    }

    if (!isCurrent() || !started || !globallyEnabled) return { armed: false };
    taskTokens.set(task.id, Symbol(`scheduled:${task.id}`));
    return { armed: true };
  }

  function clearPendingPlanTokens(plannedUpdates: readonly PlannedScheduleUpdate[]): void {
    for (const planned of plannedUpdates) {
      if (pendingPlanTokens.get(planned.taskId) === planned.planToken) {
        pendingPlanTokens.delete(planned.taskId);
      }
    }
  }

  async function commitPlannedUpdates(
    plannedUpdates: readonly PlannedScheduleUpdate[],
    isCurrent: () => boolean,
  ): Promise<void> {
    if (plannedUpdates.length === 0 || !isCurrent()) {
      clearPendingPlanTokens(plannedUpdates);
      return;
    }
    let committed: ScheduledTask[];
    try {
      committed = await store.updateRuntimeBatch(
        plannedUpdates.map((planned) => planned.entry),
        isCurrent,
      );
    } catch (error) {
      clearPendingPlanTokens(plannedUpdates);
      throw error;
    }
    const committedIds = new Set(committed.map((task) => task.id));
    const retryRearmIds: string[] = [];
    for (const planned of plannedUpdates) {
      const stillOwns = planned.stillOwnsPlan();
      if (pendingPlanTokens.get(planned.taskId) === planned.planToken) {
        pendingPlanTokens.delete(planned.taskId);
      }
      if (planned.broadcastOnCommit) {
        if (committedIds.has(planned.taskId) && isCurrent()) {
          dependencies.broadcast({ taskId: planned.taskId });
        }
        continue;
      }
      if (!stillOwns) continue;
      if (committedIds.has(planned.taskId)) {
        taskTokens.set(planned.taskId, planned.planToken);
      } else {
        // A concurrent non-lifecycle runtime write (e.g. chat claim or run record) bumped
        // updatedAt without stopping this task; re-read and re-arm just this task.
        retryRearmIds.push(planned.taskId);
      }
    }
    for (const taskId of retryRearmIds) {
      if (!isCurrent()) return;
      await withTaskLifecycle(taskId, async () => {
        if (!isCurrent()) return;
        const latest = await store.get(taskId);
        if (latest?.enabled && isCurrent()) {
          await schedule(latest, isCurrent, false, true);
        }
      });
    }
  }

  async function schedule(
    task: ScheduledTask,
    isCurrent: () => boolean = () => true,
    preserveNextRunAt = false,
    skipSync = false,
  ): Promise<void> {
    const planned = planSchedule(task, isCurrent, preserveNextRunAt);
    if (planned.update) {
      const { update } = planned;
      let stillOwns = false;
      try {
        await store.updateRuntime(update.taskId, update.entry.patch, isCurrent);
        stillOwns = update.stillOwnsPlan();
      } finally {
        if (pendingPlanTokens.get(update.taskId) === update.planToken) {
          pendingPlanTokens.delete(update.taskId);
        }
      }
      if (update.broadcastOnCommit) {
        dependencies.broadcast({ taskId: update.taskId });
        return;
      }
      if (!stillOwns) return;
      taskTokens.set(update.taskId, update.planToken);
    } else if (!planned.armed) {
      return;
    }
    if (!skipSync && !wallClockTimer.isSuspended) await requestProcessDue();
  }

  async function rescheduleAll(): Promise<void> {
    stopAllJobs();
    if (!started || !globallyEnabled) return;
    const revision = startupRevision;
    const isCurrent = () => started && globallyEnabled && startupRevision === revision;
    const plannedUpdates: PlannedScheduleUpdate[] = [];
    for (const task of await store.list()) {
      if (!isCurrent()) {
        clearPendingPlanTokens(plannedUpdates);
        return;
      }
      if (!task.enabled) continue;
      await withTaskLifecycle(task.id, async () => {
        if (!isCurrent()) return;
        const latest = await store.get(task.id);
        if (!isCurrent() || !latest?.enabled) return;
        const planned = planSchedule(latest, isCurrent, false);
        if (planned.update) plannedUpdates.push(planned.update);
      });
    }
    if (!isCurrent()) {
      clearPendingPlanTokens(plannedUpdates);
      return;
    }
    if (plannedUpdates.length > 0) {
      await commitPlannedUpdates(plannedUpdates, isCurrent);
    }
    if (isCurrent() && !wallClockTimer.isSuspended) {
      await requestProcessDue();
    }
  }

  function queuePendingRecovery(
    task: ScheduledTask,
    fireTime: number,
    isCurrent: () => boolean,
  ): void {
    const taskId = task.id;
    if (pendingRecoveryQueued.has(taskId)) return;
    const recoveryToken = Symbol(taskId);
    pendingRecoveryQueued.set(taskId, recoveryToken);
    const clearMarker = () => {
      if (pendingRecoveryQueued.get(taskId) === recoveryToken) {
        pendingRecoveryQueued.delete(taskId);
      }
    };
    catchUp.enqueue(
      () => {
        if (!isCurrent()) {
          clearMarker();
          return undefined;
        }
        const result = dispatch(taskId, {
          automatic: true,
          isCurrent,
          missedAt: fireTime,
          recovery: true,
        });
        if (result.kind !== "dispatched") {
          clearMarker();
          return undefined;
        }
        return result.completion
          .catch((error) =>
            error instanceof UnclaimableScheduledFire
              ? undefined
              : recordUnexpectedFailure(task, error, isCurrent),
          )
          .finally(async () => {
            clearMarker();
            if (!isCurrent()) return;
            try {
              const pending = (await store.get(taskId))?.pendingRoutineFires ?? [];
              const nowMs = Date.now();
              const stillPendingSameFire = pending.some((fire) => fire.fireTime === fireTime);
              const nextRetry = pending.every((fire) => fire.retry && fire.fireTime > nowMs)
                ? Math.min(...pending.map((fire) => fire.fireTime))
                : undefined;
              if (!pending.length) pendingRetryAt.delete(taskId);
              // Only delayed retries remain: wait for the first one to come due
              // instead of backing off as if recovery had failed.
              else if (nextRetry !== undefined)
                pendingRetryAt.set(taskId, { at: nextRetry, failures: 0 });
              else if (!stillPendingSameFire) pendingRetryAt.delete(taskId);
              else {
                const failures = Math.min((pendingRetryAt.get(taskId)?.failures ?? 0) + 1, 4);
                pendingRetryAt.set(taskId, {
                  at:
                    Date.now() +
                    Math.min(PENDING_RETRY_INTERVAL_MS * 2 ** (failures - 1), PENDING_RETRY_MAX_MS),
                  failures,
                });
              }
            } catch (error) {
              dependencies.error(`Could not read pending routine ${taskId}.`, error);
            }
            if (isCurrent() && !wallClockTimer.isSuspended) void requestProcessDue();
          });
      },
      isCurrent,
      clearMarker,
    );
  }

  function dispatchDueTaskNow(task: ScheduledTask, token: symbol, isCurrent: () => boolean): void {
    const taskId = task.id;
    const ownsFire = () => isCurrent() && taskTokens.get(taskId) === token;
    if (!ownsFire()) return;
    const result = dispatch(taskId, {
      automatic: true,
      isCurrent: ownsFire,
      missedAt: task.nextRunAt,
    });
    if (result.kind !== "dispatched") return;
    void result.completion
      .catch((error) =>
        error instanceof UnclaimableScheduledFire
          ? undefined
          : recordUnexpectedFailure(task, error, ownsFire),
      )
      .finally(() => {
        if (isCurrent() && !wallClockTimer.isSuspended) void requestProcessDue();
      });
  }

  function queueDueTask(task: ScheduledTask, token: symbol, isCurrent: () => boolean): void {
    const taskId = task.id;
    const missedAt = task.nextRunAt;
    if (missedAt === undefined || dueQueued.has(taskId)) return;
    const dueToken = Symbol(`due:${taskId}`);
    dueQueued.set(taskId, dueToken);
    const ownsFire = () => isCurrent() && taskTokens.get(taskId) === token;
    const clearMarker = () => {
      if (dueQueued.get(taskId) === dueToken) dueQueued.delete(taskId);
    };
    catchUp.enqueue(
      () => {
        clearMarker();
        if (!ownsFire()) return undefined;
        const result = dispatch(taskId, {
          automatic: true,
          isCurrent: ownsFire,
          missedAt,
        });
        if (result.kind !== "dispatched") return undefined;
        return result.completion
          .catch((error) =>
            error instanceof UnclaimableScheduledFire
              ? undefined
              : recordUnexpectedFailure(task, error, ownsFire),
          )
          .finally(() => {
            if (isCurrent() && !wallClockTimer.isSuspended) void requestProcessDue();
          });
      },
      ownsFire,
      clearMarker,
    );
  }

  async function processDue(now = Date.now(), isCatchUp = false): Promise<void> {
    if (!started || !globallyEnabled || wallClockTimer.isSuspended) {
      if (!started || !globallyEnabled) wallClockTimer.stop();
      return;
    }
    const revision = startupRevision;
    const isCurrent = () =>
      started && globallyEnabled && startupRevision === revision && !wallClockTimer.isSuspended;
    let nextWakeAt: number | undefined;
    let shouldArm = false;
    try {
      const tasks = await store.list();
      if (!isCurrent()) return;
      scanFailures = 0;
      const considerWake = (at: number | undefined) => {
        if (at !== undefined && (nextWakeAt === undefined || at < nextWakeAt)) {
          nextWakeAt = at;
        }
      };
      for (const task of tasks) {
        if (!isCurrent()) return;
        if (task.workspaceId !== undefined && blockedWorkspaces.has(task.workspaceId)) continue;
        const activeRun = runningTasks.get(task.id);
        const busy =
          activeRun !== undefined &&
          (!activeRun.automatic || activeRun.executionStarted || activeRun.isCurrent());

        const pending = task.pendingRoutineFires ?? [];
        if (pending.length > 0) {
          if (pendingRecoveryQueued.has(task.id) || busy) continue;
          const retryAt = pendingRetryAt.get(task.id)?.at ?? 0;
          if (now < retryAt) {
            considerWake(retryAt);
          } else {
            const dueFire = pending.find((fire) => fire.fireTime <= now);
            if (dueFire) {
              queuePendingRecovery(task, dueFire.fireTime, isCurrent);
              continue;
            }
            considerWake(Math.min(...pending.map((fire) => fire.fireTime)));
          }
        }

        if (!task.enabled || task.trigger) continue;
        const token = taskTokens.get(task.id);
        if (!token) continue;
        const dueRetry = dueRetryAt.get(task.id)?.at ?? 0;
        if (now < dueRetry) {
          considerWake(dueRetry);
          continue;
        }
        if (task.nextRunAt === undefined) {
          if (task.expiresAt === undefined) continue;
          if (now <= task.expiresAt) {
            considerWake(task.expiresAt + 1);
            continue;
          }
          if (busy || dueQueued.has(task.id)) continue;
          dispatchDueTaskNow(task, token, isCurrent);
          continue;
        }
        if (task.nextRunAt > now) {
          considerWake(task.nextRunAt);
          continue;
        }
        if (busy || dueQueued.has(task.id)) continue;
        const overdueCatchUp = isCatchUp || now - task.nextRunAt > ON_TIME_TOLERANCE_MS;
        if (overdueCatchUp) {
          queueDueTask(task, token, isCurrent);
        } else {
          dispatchDueTaskNow(task, token, isCurrent);
        }
      }
      shouldArm = true;
    } catch (error) {
      if (isCurrent()) {
        scanFailures = Math.min(scanFailures + 1, 6);
        const backoffMs = Math.min(
          WALL_CLOCK_ERROR_BACKOFF_MS * 2 ** (scanFailures - 1),
          WALL_CLOCK_MAX_SLICE_MS,
        );
        nextWakeAt = Date.now() + backoffMs;
        shouldArm = true;
        dependencies.error("Could not scan due scheduled tasks.", error);
      }
    } finally {
      if (shouldArm && isCurrent()) {
        wallClockTimer.arm(nextWakeAt);
      }
    }
  }

  function requestProcessDue(catchUpMode = false): Promise<void> {
    if (catchUpMode) processDueCatchUp = true;
    if (processDuePromise) {
      processDuePending = true;
      return processDuePromise;
    }
    processDuePromise = (async () => {
      try {
        do {
          const runCatchUp = processDueCatchUp;
          processDueCatchUp = false;
          processDuePending = false;
          await processDue(Date.now(), runCatchUp);
        } while (processDuePending && started && globallyEnabled && !wallClockTimer.isSuspended);
      } finally {
        processDuePromise = undefined;
      }
    })();
    return processDuePromise;
  }

  function subscribePendingRoutineFires(): void {
    if (unsubscribePendingFire) return;
    unsubscribePendingFire = store.onPendingRoutineFire?.(() => {
      if (started && globallyEnabled && !wallClockTimer.isSuspended) {
        wallClockTimer.armEarlier(Date.now() + PENDING_RETRY_INTERVAL_MS);
      }
    });
  }

  function stopPendingState(): void {
    unsubscribePendingFire?.();
    unsubscribePendingFire = undefined;
    pendingRecoveryQueued.clear();
    pendingRetryAt.clear();
  }

  async function rearmCurrentTask(id: string): Promise<void> {
    const current = await store.get(id);
    if (current?.enabled) await schedule(current);
  }

  async function resumeTask(
    id: string,
    options: { signal?: AbortSignal; expectedUpdatedAt?: number } = {},
  ): Promise<ScheduledTask> {
    return withTaskLifecycle(id, async () => {
      const current = await store.get(id);
      if (
        options.expectedUpdatedAt !== undefined &&
        current?.updatedAt !== options.expectedUpdatedAt
      ) {
        throw new Error("This automation changed. Refresh it before trying again.");
      }
      throwIfAborted(options.signal, "resume");
      if (current && scheduledTaskScriptName(current) !== undefined) {
        // A replaced or moved script stays paused until it is reviewed and saved again.
        if (!dependencies.verifyScriptBinding) throw new Error(SCRIPT_REVIEW_REQUIRED);
        await dependencies.verifyScriptBinding(current);
        throwIfAborted(options.signal, "resume");
      }
      const task = await store.setEnabled(id, true);
      const restore = async () => {
        if (!current) return;
        const restored = await store.setEnabled(id, current.enabled);
        if (current.enabled) await schedule(restored);
        else stopJob(id);
      };
      if (options.signal?.aborted) {
        await restore();
        throwIfAborted(options.signal, "resume");
      }
      try {
        await schedule(task);
      } catch (error) {
        if (!options.signal?.aborted) throw error;
      }
      if (options.signal?.aborted) {
        stopJob(id);
        await restore();
        throwIfAborted(options.signal, "resume");
      }
      dependencies.broadcast({ taskId: id });
      return (await store.get(id)) ?? task;
    });
  }

  function resumeScheduler(): void {
    if (!started || !globallyEnabled) return;
    const wasSuspended = wallClockTimer.isSuspended;
    wallClockTimer.resume(wasSuspended);
    catchUp.reevaluate();
  }

  type ResumeFn = {
    (): void;
    (
      id: string,
      options?: { signal?: AbortSignal; expectedUpdatedAt?: number },
    ): Promise<ScheduledTask>;
  };

  const resume = ((
    id?: string,
    options: { signal?: AbortSignal; expectedUpdatedAt?: number } = {},
  ): void | Promise<ScheduledTask> => {
    if (id === undefined) {
      resumeScheduler();
      return;
    }
    return resumeTask(id, options);
  }) as ResumeFn;

  return {
    async start(): Promise<void> {
      if (started) return;
      started = true;
      const revision = ++startupRevision;
      const isCurrent = () => started && startupRevision === revision;
      try {
        const enabled = await dependencies.globallyEnabled();
        if (!isCurrent()) return;
        globallyEnabled = enabled;
        if (!globallyEnabled) return;
        subscribePendingRoutineFires();
        const now = Date.now();
        const tasks = await store.list();
        if (!isCurrent()) return;
        const plannedUpdates: PlannedScheduleUpdate[] = [];
        const quarantineTask = async (taskId: string, error: unknown) => {
          if (!isCurrent()) return;
          stopJob(taskId);
          const message = error instanceof Error ? error.message : String(error);
          await store.updateRuntime(
            taskId,
            {
              enabled: false,
              nextRunAt: undefined,
              lastResult: "error",
              lastError: `Needs attention: ${message}`,
            },
            isCurrent,
          );
          if (!isCurrent()) return;
          dependencies.error(`Could not schedule task ${taskId}; it was disabled.`, error);
        };
        for (const task of tasks) {
          if (!task.enabled && !task.pendingRoutineFires?.length) continue;
          await withTaskLifecycle(task.id, async () => {
            if (!isCurrent()) return undefined;
            try {
              // A restart must not lose its catch-up to the cancelled predecessor
              // still occupying runningTasks while its persistence settles.
              if (runningTasks.get(task.id)?.cancelRequested) await cancelAndSettle(task.id);
              if (!isCurrent()) return undefined;
              const current = await store.get(task.id);
              if (
                !isCurrent() ||
                !current ||
                (!current.enabled && !current.pendingRoutineFires?.length)
              )
                return undefined;
              const missed =
                (current.nextRunAt !== undefined && current.nextRunAt <= now) ||
                (current.nextRunAt === undefined &&
                  current.expiresAt !== undefined &&
                  now > current.expiresAt);
              const planned = planSchedule(current, isCurrent, missed);
              if (planned.update) plannedUpdates.push(planned.update);
              return current;
            } catch (error) {
              await quarantineTask(task.id, error);
              return undefined;
            }
          });
          if (!isCurrent()) {
            clearPendingPlanTokens(plannedUpdates);
            return;
          }
        }
        if (plannedUpdates.length > 0 && isCurrent()) {
          try {
            await commitPlannedUpdates(plannedUpdates, isCurrent);
          } catch {
            if (!isCurrent()) return;
            for (const planned of plannedUpdates) {
              if (!isCurrent()) return;
              await withTaskLifecycle(planned.taskId, async () => {
                if (!isCurrent()) return;
                try {
                  const current = await store.get(planned.taskId);
                  if (!isCurrent() || !current?.enabled) return;
                  await schedule(current, isCurrent, false, true);
                } catch (taskError) {
                  await quarantineTask(planned.taskId, taskError);
                }
              });
            }
          }
        }
        if (isCurrent()) {
          await requestProcessDue(true);
        }
      } catch (error) {
        if (!isCurrent()) return;
        started = false;
        stopPendingState();
        stopAllJobs();
        throw error;
      }
    },

    stop(): void {
      startupRevision += 1;
      started = false;
      stopPendingState();
      catchUp.clear();
      stopAllJobs();
      for (const state of runningTasks.values()) state.cancelRequested = true;
      execution.cancelAll();
    },

    /** Pause wall-clock timer arming while the OS is suspended. */
    suspend(): void {
      wallClockTimer.suspend();
    },

    async stopAndSettle(): Promise<void> {
      this.stop();
      let timer: ReturnType<typeof setTimeout> | undefined;
      const settled = cancelAndSettle();
      await Promise.race([
        settled,
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, 5_000);
          timer.unref?.();
        }),
      ]);
      if (timer) clearTimeout(timer);
      if (runningTasks.size > 0) {
        dependencies.warn(
          `Timed out waiting for ${runningTasks.size} scheduled task run(s) during shutdown.`,
        );
      }
    },

    async save(
      input: ScheduledTaskInput,
      options: { expectedUpdatedAt?: number; signal?: AbortSignal } = {},
    ): Promise<ScheduledTask> {
      if (options.expectedUpdatedAt !== undefined && !input.id) {
        throw new Error("An expected task revision requires an existing task ID.");
      }
      const perform = async () => {
        if (options.signal?.aborted) throw new Error("Scheduled task save was cancelled.");
        const rescheduleCurrent = async () => {
          if (!input.id) return;
          const current = await store.get(input.id);
          if (current) await schedule(current);
        };
        if (input.id) {
          stopJob(input.id);
          await cancelAndSettle(input.id);
          if (options.signal?.aborted) {
            await rescheduleCurrent();
            throw new Error("Scheduled task save was cancelled.");
          }
        }
        let saved: Awaited<ReturnType<ScheduleStore["saveWithRollback"]>>;
        try {
          saved = await store.saveWithRollback(
            input,
            () => !options.signal?.aborted,
            options.expectedUpdatedAt,
          );
        } catch (error) {
          await rescheduleCurrent();
          throw error;
        }
        const task = saved.task;
        const rollbackCancellation = async (expectedUpdatedAt: number) => {
          stopJob(task.id);
          await saved.rollback(expectedUpdatedAt);
          await rescheduleCurrent();
          throw new Error("Scheduled task save was cancelled.");
        };
        if (options.signal?.aborted) {
          return rollbackCancellation(task.updatedAt);
        }
        try {
          await schedule(task);
        } catch (error) {
          // Cancellation can refuse the scheduling write after the save committed.
          if (!options.signal?.aborted) throw error;
          return rollbackCancellation((await store.get(task.id))?.updatedAt ?? task.updatedAt);
        }
        const latest = (await store.get(task.id)) ?? task;
        if (options.signal?.aborted) {
          return rollbackCancellation(latest.updatedAt);
        }
        dependencies.broadcast({ taskId: task.id });
        return latest;
      };
      return input.id ? withTaskLifecycle(input.id, perform) : perform();
    },

    async remove(
      id: string,
      options: { signal?: AbortSignal; expectedUpdatedAt?: number } = {},
    ): Promise<void> {
      await withTaskLifecycle(id, async () => {
        const current = await store.get(id);
        if (
          options.expectedUpdatedAt !== undefined &&
          current?.updatedAt !== options.expectedUpdatedAt
        ) {
          throw new Error("This automation changed. Refresh it before trying again.");
        }
        throwIfAborted(options.signal, "removal");
        stopJob(id);
        await cancelAndSettle(id);
        if (options.signal?.aborted) {
          if (current?.enabled) await schedule(current);
          throwIfAborted(options.signal, "removal");
        }
        try {
          await store.remove(id);
        } catch (error) {
          await rearmCurrentTask(id);
          throw error;
        }
        dependencies.broadcast({ taskId: id, removed: true });
      });
    },

    // Called by the active run itself. User-facing edits wait for that run to settle.
    async pauseAfterFailedRun(id: string, activeRunId: string): Promise<void> {
      await store.setEnabled(id, false, { clearRoutineRetriesExcept: activeRunId });
      stopJob(id);
      dependencies.broadcast({ taskId: id });
    },

    async pause(
      id: string,
      options: { signal?: AbortSignal; expectedUpdatedAt?: number } = {},
    ): Promise<ScheduledTask> {
      return withTaskLifecycle(id, async () => {
        const current = await store.get(id);
        if (
          options.expectedUpdatedAt !== undefined &&
          current?.updatedAt !== options.expectedUpdatedAt
        ) {
          throw new Error("This automation changed. Refresh it before trying again.");
        }
        throwIfAborted(options.signal, "pause");
        stopJob(id);
        await cancelAndSettle(id);
        if (options.signal?.aborted) {
          await rearmCurrentTask(id);
          throwIfAborted(options.signal, "pause");
        }
        let paused: Awaited<ReturnType<ScheduleStore["pauseWithRollback"]>>;
        try {
          paused = await store.pauseWithRollback(id);
        } catch (error) {
          await rearmCurrentTask(id);
          throw error;
        }
        if (options.signal?.aborted) {
          await paused.rollback();
          await rearmCurrentTask(id);
          throwIfAborted(options.signal, "pause");
        }
        dependencies.broadcast({ taskId: id });
        return paused.task;
      });
    },

    resume,

    runNow(
      id: string,
      options: { signal?: AbortSignal; runId?: string; expectedUpdatedAt?: number } = {},
    ): Promise<ScheduledRun> {
      throwIfAborted(options.signal, "run");
      const result = dispatch(id, {
        automatic: false,
        runId: options.runId,
        expectedUpdatedAt: options.expectedUpdatedAt,
      });
      if (result.kind === "skipped") throw new Error("This scheduled task is already running.");
      const operation = result.completion;
      if (!options.signal) return operation;
      const state = runningTasks.get(id);
      const cancel = () => {
        if (runningTasks.get(id) !== state) return;
        if (state) state.cancelRequested = true;
        execution.cancel(id);
      };
      options.signal.addEventListener("abort", cancel, { once: true });
      return operation.finally(() => options.signal?.removeEventListener("abort", cancel));
    },

    /**
     * Run a trigger task for one event (a watch saw a change). Honours the
     * same gates as an automatic run: the scheduler is started, scheduled
     * tasks are on, and the task is enabled and still has a trigger;
     * otherwise it throws "paused". A run already going is waited out first,
     * so events for one task run one at a time.
     */
    async runEvent(
      id: string,
      event: Extract<ScheduledRunTrigger, { kind: "event" }>,
      runId: string,
    ): Promise<ScheduledRun> {
      for (;;) {
        const result = dispatch(id, { automatic: false, event, runId });
        if (result.kind === "dispatched") return result.completion;
        await runningTasks.get(id)?.promise.catch(() => undefined);
      }
    },

    /** True while scheduled tasks are started and switched on. */
    isActive(): boolean {
      return started && globallyEnabled;
    },

    /**
     * Run one missed fire again (a Bot routine skipped while its Bot was
     * paused). Unlike `runNow` it honours the same gates as an automatic run
     * (scheduler started, globally enabled, task enabled, or a spent one-time
     * routine with this exact paused fire) and never advances the schedule.
     * `undefined` when the task is already running.
     */
    catchUp(
      id: string,
      missed: {
        runId: string;
        at: number;
        routineTiming?: import("./bot-routines-port.js").BotRoutineTiming;
      },
    ): Promise<ScheduledRun> | undefined {
      const result = dispatch(id, {
        automatic: false,
        catchUp: {
          kind: "catch_up",
          missedRunId: missed.runId,
          missedAt: missed.at,
          ...(missed.routineTiming ? { routineTiming: missed.routineTiming } : {}),
        },
      });
      return result.kind === "dispatched" ? result.completion : undefined;
    },

    /**
     * Mark a task completed and turn it off (for codemode `{ done: true }` self-stopping monitors).
     * Safe to invoke from inside an active run without deadlocking on lifecycle serialization.
     */
    async completeTask(taskId: string, reason?: string, expectedUpdatedAt?: number): Promise<void> {
      await withTaskLifecycle(taskId, async () => {
        const current = await store.get(taskId);
        if (!current) return;
        if (expectedUpdatedAt !== undefined && current.updatedAt !== expectedUpdatedAt) return;
        stopJob(taskId);
        if (!current.enabled && current.completedAt !== undefined) return;
        const completedAt = Date.now();
        await store.updateRuntime(taskId, {
          enabled: false,
          completedAt,
          nextRunAt: undefined,
        });
        dependencies.broadcast({
          taskId,
          completed: true,
          ...(reason ? { reason } : {}),
        });
      });
    },

    async setGlobalEnabled(enabled: boolean): Promise<void> {
      // Explicit settings changes own scheduling from this point onward;
      // pending startup reads must not restore old settings or dispatch catch-up.
      startupRevision += 1;
      globallyEnabled = enabled;
      if (!enabled) {
        stopPendingState();
        catchUp.clear();
        stopAllJobs();
        await cancelAndSettle();
      } else {
        subscribePendingRoutineFires();
        await rescheduleAll();
      }
      dependencies.broadcast({ globallyEnabled: enabled });
    },

    /** Re-check deferred catch-up, for example after resume or unlock. */
    reevaluateCatchUp(): void {
      catchUp.reevaluate();
      if (started && globallyEnabled && !wallClockTimer.isSuspended) {
        void requestProcessDue();
      }
    },

    setCatchUpDeferPolicy(policy: () => boolean): void {
      catchUp.setDeferPolicy(policy);
    },

    isRunning(id: string): boolean {
      return runningTasks.has(id);
    },

    cancelWorkspace(workspaceId: string): Promise<void> {
      blockedWorkspaces.add(workspaceId);
      return (async () => {
        for (const task of await store.list()) {
          if (task.workspaceId === workspaceId) stopJob(task.id);
        }
        await cancelWorkspaceAndSettle(workspaceId);
      })();
    },

    async resumeWorkspace(workspaceId: string): Promise<void> {
      blockedWorkspaces.delete(workspaceId);
      if (!started || !globallyEnabled) return;
      const revision = startupRevision;
      const isCurrent = () =>
        started &&
        globallyEnabled &&
        startupRevision === revision &&
        !blockedWorkspaces.has(workspaceId);
      const plannedUpdates: PlannedScheduleUpdate[] = [];
      let scheduledAny = false;
      for (const task of await store.list()) {
        if (!isCurrent()) {
          clearPendingPlanTokens(plannedUpdates);
          return;
        }
        if (task.workspaceId !== workspaceId || !task.enabled) continue;
        await withTaskLifecycle(task.id, async () => {
          if (!isCurrent()) return;
          const latest = await store.get(task.id);
          if (!isCurrent() || !latest?.enabled || latest.workspaceId !== workspaceId) return;
          const planned = planSchedule(latest, isCurrent, false);
          if (planned.armed) scheduledAny = true;
          if (planned.update) plannedUpdates.push(planned.update);
        });
      }
      if (!isCurrent()) {
        clearPendingPlanTokens(plannedUpdates);
        return;
      }
      if (plannedUpdates.length > 0) {
        await commitPlannedUpdates(plannedUpdates, isCurrent);
      }
      if (scheduledAny && isCurrent() && !wallClockTimer.isSuspended) {
        await requestProcessDue();
      }
    },
  };
}
