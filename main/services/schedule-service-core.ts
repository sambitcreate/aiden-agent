import path from "node:path";
import { Cron } from "croner";
import { scheduledTaskScriptName, SCRIPT_REVIEW_REQUIRED } from "./schedule-script-policy.js";
import { nextScheduledRun, type ScheduleStore } from "./schedule-store-core.js";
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
 * already claimed by the Cron, or its fire time has not arrived yet. Running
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

const ignoreUnclaimableFire = (error: unknown): void => {
  if (!(error instanceof UnclaimableScheduledFire)) throw error;
};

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
  const pending: Array<{ run: () => Promise<unknown> | undefined; isCurrent: () => boolean }> = [];
  let active = 0;
  let generation = 0;
  let lastStartAt = Number.NEGATIVE_INFINITY;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const deferred = () => {
    try {
      return shouldDefer();
    } catch {
      return false;
    }
  };

  function pump(): void {
    if (timer !== undefined) return;
    while (pending.length > 0 && !pending[0].isCurrent()) pending.shift();
    if (pending.length === 0 || active >= concurrency || deferred()) return;
    const wait = lastStartAt + staggerMs - Date.now();
    if (wait > 0) {
      timer = setTimeout(() => {
        timer = undefined;
        pump();
      }, wait);
      timer.unref?.();
      return;
    }
    const next = pending.shift()!;
    lastStartAt = Date.now();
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
    enqueue(run: () => Promise<unknown> | undefined, isCurrent: () => boolean): void {
      pending.push({ run, isCurrent });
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
      pending.length = 0;
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
    },
    get active(): number {
      return active;
    },
    get pending(): number {
      return pending.length;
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
  const jobs = new Map<string, Cron>();
  const oneShotTimers = new Map<
    string,
    { timer?: ReturnType<typeof setTimeout>; token: symbol; resume?: () => void }
  >();
  const runningTasks = new Map<string, RunningTask>();
  const lifecycleTails = new Map<string, Promise<void>>();
  const blockedWorkspaces = new Set<string>();
  let started = false;
  let globallyEnabled = true;
  let startupRevision = 0;
  let manualRunSequence = 0;
  const catchUp = createCatchUpQueue(dependencies.catchUp);
  /** Deduplicates `(taskId -> missedAt)` entries waiting in `catchUp` across repeated wakes. */
  const queuedCatchUp = new Map<string, number>();
  const pendingRecoveryQueued = new Map<string, symbol>();
  const pendingRetryAt = new Map<string, { at: number; failures: number }>();
  let pendingRetryTimer: ReturnType<typeof setInterval> | undefined;
  let pendingScanRunning = false;
  let unsubscribePendingFire: (() => void) | undefined;
  const PENDING_RETRY_INTERVAL_MS = Math.max(1, dependencies.pendingRetryIntervalMs ?? 60_000);
  const PENDING_RETRY_MAX_MS = 15 * 60_000;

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
    jobs.get(taskId)?.stop();
    jobs.delete(taskId);
    queuedCatchUp.delete(taskId);
    const oneShot = oneShotTimers.get(taskId);
    if (oneShot) {
      if (oneShot.timer !== undefined) clearTimeout(oneShot.timer);
      oneShotTimers.delete(taskId);
    }
  }

  function stopAllJobs(): void {
    for (const job of jobs.values()) job.stop();
    jobs.clear();
    queuedCatchUp.clear();
    for (const oneShot of oneShotTimers.values()) {
      if (oneShot.timer !== undefined) clearTimeout(oneShot.timer);
    }
    oneShotTimers.clear();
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
      let isBotTask = false;
      try {
        const task = await store.get(taskId);
        if (!task)
          throw new ScheduledTaskIneligible("missing", `Scheduled task ${taskId} not found.`);
        isBotTask = task.botId !== undefined;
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
        const fireTime = options.automatic
          ? (options.missedAt ?? task.nextRunAt ?? Date.now())
          : undefined;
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
          task.expiresAt !== undefined && event === undefined && fireTime === task.expiresAt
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
          const skipped = await store.recordRun(
            {
              id: `expired:${task.id}:${nowMs}`,
              taskId: task.id,
              startedAt: nowMs,
              finishedAt: nowMs,
              result: "skipped",
              reason: "expired",
              output: EXPIRED_OUTPUT,
              chatId: task.chatId,
            },
            isCurrent,
          );
          stopJob(task.id);
          dependencies.broadcast({ taskId: task.id });
          return skipped;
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
          const skipped = await store.recordRun(
            {
              id: `late:${task.id}:${fireTime}`,
              taskId: task.id,
              startedAt: at,
              finishedAt: at,
              result: "skipped",
              reason: "too_late",
              output: TOO_LATE_OUTPUT,
              chatId: claimed.chatId,
            },
            isCurrent,
          );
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
      } finally {
        if (isBotTask && started && globallyEnabled) {
          void store
            .get(taskId)
            .then((latest) => {
              if (latest?.pendingRoutineFires?.length) armPendingRetryTimer();
            })
            .catch(() => undefined);
        }
        if (!workspaceResolved) {
          workspaceResolved = true;
          resolveWorkspaceReady();
        }
      }
    })();
    state.promise = operation.finally(() => {
      if (runningTasks.get(taskId) === state) runningTasks.delete(taskId);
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

  async function schedule(
    task: ScheduledTask,
    isCurrent: () => boolean = () => true,
    preserveNextRunAt = false,
  ): Promise<void> {
    stopJob(task.id);
    if (
      !started ||
      !globallyEnabled ||
      !task.enabled ||
      (task.workspaceId !== undefined && blockedWorkspaces.has(task.workspaceId))
    ) {
      return;
    }
    // A trigger task has no cron: its watch or link starts it (runEvent).
    if (task.trigger) return;
    if (task.runAt !== undefined) {
      const token = Symbol(`oneshot:${task.id}`);
      const handle: { timer?: ReturnType<typeof setTimeout>; token: symbol; resume?: () => void } =
        {
          token,
        };
      const ownsOneShot = () =>
        isCurrent() && started && globallyEnabled && oneShotTimers.get(task.id) === handle;
      oneShotTimers.set(task.id, handle);
      const nowMs = Date.now();
      const nextRunAt = computeNextRun(task, nowMs);
      if (!preserveNextRunAt) {
        if (nextRunAt === undefined) {
          stopJob(task.id);
          await store.updateRuntime(
            task.id,
            { enabled: false, completedAt: nowMs, nextRunAt: undefined },
            isCurrent,
          );
          dependencies.broadcast({ taskId: task.id });
          return;
        }
        await store.updateRuntime(task.id, { nextRunAt }, isCurrent);
        if (!ownsOneShot()) {
          stopJob(task.id);
          return;
        }
      }
      // Overdue startup one-shot fires are enqueued into catchUp by start().
      if (preserveNextRunAt && task.runAt < nowMs) return;
      const fireAt = task.runAt;
      const arm = () => {
        if (!ownsOneShot()) return;
        const remaining = fireAt - Date.now();
        if (remaining <= 0) {
          handle.timer = undefined;
          const result = dispatch(task.id, { automatic: true, isCurrent: ownsOneShot });
          if (result.kind === "dispatched") {
            void result.completion
              .catch((error) =>
                error instanceof UnclaimableScheduledFire
                  ? undefined
                  : recordUnexpectedFailure(task, error, ownsOneShot),
              )
              .finally(() => {
                if (oneShotTimers.get(task.id) === handle) oneShotTimers.delete(task.id);
              });
          } else if (oneShotTimers.get(task.id) === handle) {
            oneShotTimers.delete(task.id);
          }
          return;
        }
        // Cap each sleep slice at 30s (matching croner) so waking from OS sleep
        // checks the wall clock promptly instead of drifting by hours spent asleep.
        const ONE_SHOT_TIMER_SLICE_MS = 30_000;
        const delay = Math.min(remaining, ONE_SHOT_TIMER_SLICE_MS);
        const timer = setTimeout(() => {
          handle.timer = undefined;
          arm();
        }, delay);
        timer.unref?.();
        handle.timer = timer;
      };
      handle.resume = () => {
        if (handle.timer === undefined) arm();
      };
      arm();
      return;
    }
    const job = new Cron(
      task.cron,
      {
        name: `scheduled:${task.id}`,
        paused: true,
        timezone: task.timezone,
        mode: "5-or-6-parts",
        protect: () => {
          dependencies.warn(`Skipped overlapping cron callback for task ${task.id}.`);
        },
        catch: async (error) => {
          if (!ownsJob()) return;
          try {
            const latest = await store.get(task.id);
            if (latest) await recordUnexpectedFailure(latest, error, ownsJob);
          } catch (readError) {
            if (ownsJob()) {
              dependencies.error(`Could not read failed scheduled task ${task.id}.`, readError);
            }
          }
        },
      },
      async () => {
        const result = dispatch(task.id, { automatic: true, isCurrent: ownsJob });
        if (result.kind === "dispatched") await result.completion.catch(ignoreUnclaimableFire);
      },
    );
    const ownsJob = () => isCurrent() && started && globallyEnabled && jobs.get(task.id) === job;
    jobs.set(task.id, job);
    const nowMs = Date.now();
    const nextRunAt = computeNextRun(task, nowMs);
    if (!preserveNextRunAt && task.expiresAt !== undefined && nowMs > task.expiresAt) {
      stopJob(task.id);
      await store.updateRuntime(
        task.id,
        { enabled: false, completedAt: nowMs, nextRunAt: undefined },
        isCurrent,
      );
      dependencies.broadcast({ taskId: task.id });
      return;
    }
    // An overdue startup task stays due until dispatch publishes its claim.
    if (!preserveNextRunAt) await store.updateRuntime(task.id, { nextRunAt }, isCurrent);
    if (!ownsJob()) {
      job.stop();
      return;
    }
    job.resume();
  }

  async function rescheduleAll(): Promise<void> {
    stopAllJobs();
    if (!started || !globallyEnabled) return;
    for (const task of await store.list()) {
      if (!task.enabled) continue;
      await withTaskLifecycle(task.id, async () => {
        const latest = await store.get(task.id);
        if (latest?.enabled) await schedule(latest);
      });
    }
  }

  async function recoverPendingTask(taskId: string, isCurrent: () => boolean): Promise<void> {
    const task = await store.get(taskId);
    if (!task?.pendingRoutineFires?.length) return;
    for (const fire of task.pendingRoutineFires) {
      while (isCurrent()) {
        const result = dispatch(taskId, {
          automatic: true,
          isCurrent,
          missedAt: fire.fireTime,
          recovery: true,
        });
        if (result.kind === "skipped") {
          await runningTasks.get(taskId)?.promise.catch(() => undefined);
          continue;
        }
        await result.completion.catch((error) =>
          error instanceof UnclaimableScheduledFire
            ? undefined
            : recordUnexpectedFailure(task, error, isCurrent),
        );
        break;
      }
    }
  }

  function queuePendingRecovery(
    taskId: string,
    isCurrent: () => boolean,
    after?: () => Promise<void>,
  ): void {
    if (pendingRecoveryQueued.has(taskId)) return;
    const recoveryToken = Symbol(taskId);
    pendingRecoveryQueued.set(taskId, recoveryToken);
    armPendingRetryTimer();
    catchUp.enqueue(async () => {
      try {
        await recoverPendingTask(taskId, isCurrent);
        if (isCurrent()) await after?.();
      } catch (error) {
        if (isCurrent()) dependencies.error(`Could not reconcile routine ${taskId}.`, error);
      } finally {
        if (pendingRecoveryQueued.get(taskId) === recoveryToken)
          pendingRecoveryQueued.delete(taskId);
        if (isCurrent()) {
          try {
            const pending = (await store.get(taskId))?.pendingRoutineFires ?? [];
            const nowMs = Date.now();
            const nextRetry = pending.every((fire) => fire.retry && fire.fireTime > nowMs)
              ? Math.min(...pending.map((fire) => fire.fireTime))
              : undefined;
            if (!pending.length) pendingRetryAt.delete(taskId);
            // Only delayed retries remain: wait for the first one to come due
            // instead of backing off as if recovery had failed.
            else if (nextRetry !== undefined)
              pendingRetryAt.set(taskId, { at: nextRetry, failures: 0 });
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
          if (pendingRecoveryQueued.size === 0 && pendingRetryAt.size === 0) {
            await syncPendingRetryTimer();
          }
        }
      }
    }, isCurrent);
  }

  async function scanPendingRoutines(): Promise<void> {
    if (pendingScanRunning || !started || !globallyEnabled) return;
    pendingScanRunning = true;
    const revision = startupRevision;
    const isCurrent = () => started && globallyEnabled && startupRevision === revision;
    try {
      let hasAnyPending = false;
      for (const task of await store.list()) {
        if (!isCurrent()) break;
        if (task.pendingRoutineFires?.length) hasAnyPending = true;
        if (!task.pendingRoutineFires?.length || pendingRecoveryQueued.has(task.id)) continue;
        if (Date.now() < (pendingRetryAt.get(task.id)?.at ?? 0)) continue;
        queuePendingRecovery(task.id, isCurrent);
      }
      if (isCurrent()) {
        await syncPendingRetryTimer(hasAnyPending);
      }
    } catch (error) {
      if (isCurrent()) dependencies.error("Could not scan pending Bot routines.", error);
    } finally {
      pendingScanRunning = false;
    }
  }

  function armPendingRetryTimer(): void {
    if (pendingRetryTimer || !started || !globallyEnabled) return;
    pendingRetryTimer = setInterval(() => void scanPendingRoutines(), PENDING_RETRY_INTERVAL_MS);
    pendingRetryTimer.unref?.();
  }

  function disarmPendingRetryTimer(): void {
    if (pendingRetryTimer) clearInterval(pendingRetryTimer);
    pendingRetryTimer = undefined;
  }

  async function syncPendingRetryTimer(knownHasPending?: boolean): Promise<void> {
    if (!started || !globallyEnabled) {
      disarmPendingRetryTimer();
      return;
    }
    if (knownHasPending || pendingRecoveryQueued.size > 0 || pendingRetryAt.size > 0) {
      armPendingRetryTimer();
      return;
    }
    if (knownHasPending === false) {
      disarmPendingRetryTimer();
      return;
    }
    try {
      const tasks = await store.list();
      if (!started || !globallyEnabled) return;
      if (
        pendingRecoveryQueued.size > 0 ||
        pendingRetryAt.size > 0 ||
        tasks.some((task) => Boolean(task.pendingRoutineFires?.length))
      ) {
        armPendingRetryTimer();
      } else {
        disarmPendingRetryTimer();
      }
    } catch {
      if (started && globallyEnabled) armPendingRetryTimer();
    }
  }

  function subscribePendingRoutineFires(): void {
    if (unsubscribePendingFire) return;
    unsubscribePendingFire = store.onPendingRoutineFire?.(() => {
      if (started && globallyEnabled) armPendingRetryTimer();
    });
  }

  function stopPendingRetryTimer(): void {
    unsubscribePendingFire?.();
    unsubscribePendingFire = undefined;
    disarmPendingRetryTimer();
    pendingRecoveryQueued.clear();
    pendingRetryAt.clear();
  }

  async function rearmCurrentTask(id: string): Promise<void> {
    const current = await store.get(id);
    if (current?.enabled) await schedule(current);
  }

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
        let hasAnyPending = false;
        for (const task of tasks) {
          if (task.pendingRoutineFires?.length) hasAnyPending = true;
          if (!task.enabled && !task.pendingRoutineFires?.length) continue;
          let latest: ScheduledTask | undefined;
          latest = await withTaskLifecycle(task.id, async () => {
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
              const missed = current.nextRunAt !== undefined && current.nextRunAt < now;
              await schedule(current, isCurrent, missed);
              return current;
            } catch (error) {
              if (!isCurrent()) return undefined;
              stopJob(task.id);
              const message = error instanceof Error ? error.message : String(error);
              await store.updateRuntime(
                task.id,
                {
                  enabled: false,
                  nextRunAt: undefined,
                  lastResult: "error",
                  lastError: `Needs attention: ${message}`,
                },
                isCurrent,
              );
              if (!isCurrent()) return undefined;
              dependencies.error(`Could not schedule task ${task.id}; it was disabled.`, error);
              return undefined;
            }
          });
          if (!isCurrent()) return;
          if (!latest) continue;
          if (latest.pendingRoutineFires?.length) {
            hasAnyPending = true;
            queuePendingRecovery(latest.id, isCurrent, async () => {
              const current = await store.get(latest.id);
              if (
                !isCurrent() ||
                !current?.enabled ||
                current.nextRunAt === undefined ||
                current.nextRunAt >= Date.now()
              )
                return;
              const job = jobs.get(latest.id);
              if (!job) return;
              const result = dispatch(latest.id, {
                automatic: true,
                isCurrent: () => isCurrent() && jobs.get(latest.id) === job,
                missedAt: current.nextRunAt,
              });
              if (result.kind === "dispatched")
                await result.completion.catch(ignoreUnclaimableFire);
            });
            continue;
          }
          const missed = latest.nextRunAt !== undefined && latest.nextRunAt < now;
          if (missed) {
            const job = jobs.get(latest.id);
            const oneShot = oneShotTimers.get(latest.id);
            if (!job && !oneShot) continue;
            const ownsCatchup = () =>
              isCurrent() &&
              (job ? jobs.get(latest.id) === job : oneShotTimers.get(latest.id) === oneShot);
            // Claim exactly the fire that was missed: if the Cron claims it first
            // while this entry waits (deferred or staggered), there is nothing to run.
            const missedAt = latest.nextRunAt;
            catchUp.enqueue(() => {
              const result = dispatch(latest.id, {
                automatic: true,
                isCurrent: ownsCatchup,
                missedAt,
              });
              if (result.kind !== "dispatched") return undefined;
              return result.completion.catch((error) =>
                error instanceof UnclaimableScheduledFire
                  ? undefined
                  : recordUnexpectedFailure(latest, error, ownsCatchup),
              );
            }, ownsCatchup);
          }
        }
        if (isCurrent()) {
          await syncPendingRetryTimer(hasAnyPending);
        }
      } catch (error) {
        if (!isCurrent()) return;
        started = false;
        stopPendingRetryTimer();
        stopAllJobs();
        throw error;
      }
    },

    stop(): void {
      startupRevision += 1;
      started = false;
      stopPendingRetryTimer();
      queuedCatchUp.clear();
      catchUp.clear();
      stopAllJobs();
      for (const state of runningTasks.values()) state.cancelRequested = true;
      execution.cancelAll();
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

    async resume(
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
    },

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
        stopPendingRetryTimer();
        queuedCatchUp.clear();
        stopAllJobs();
        await cancelAndSettle();
      } else {
        subscribePendingRoutineFires();
        await rescheduleAll();
        void scanPendingRoutines();
      }
      dependencies.broadcast({ globallyEnabled: enabled });
    },

    /** Re-check deferred catch-up, for example after resume or unlock. */
    reevaluateCatchUp(): void {
      catchUp.reevaluate();
    },

    /**
     * Pause active cron/one-shot timers when the OS suspends so wakes wait for
     * `handleSystemResume()` (connectivity + screen-lock deferral) instead of
     * firing immediately on offline Wi-Fi. Keeps job entries intact so in-flight
     * runs and queued catch-ups retain their `ownsJob()` identity.
     */
    handleSystemSuspend(): void {
      for (const job of jobs.values()) job.pause();
      for (const oneShot of oneShotTimers.values()) {
        if (oneShot.timer !== undefined) {
          clearTimeout(oneShot.timer);
          oneShot.timer = undefined;
        }
      }
    },

    /**
     * Re-arm timers and scan enabled schedules after OS sleep/resume (or unlock)
     * so recurring cron jobs whose `nextRunAt` passed while asleep are enqueued
     * for bounded catch-up instead of silently advancing to tomorrow.
     */
    async handleSystemResume(): Promise<void> {
      catchUp.reevaluate();
      if (!started || !globallyEnabled) return;
      const revision = startupRevision;
      const isCurrent = () => started && globallyEnabled && startupRevision === revision;
      const now = Date.now();
      const tasks = await store.list();
      if (!isCurrent()) return;
      for (const task of tasks) {
        if (!task.enabled && !task.pendingRoutineFires?.length) continue;
        await withTaskLifecycle(task.id, async () => {
          if (!isCurrent()) return;
          const latest = await store.get(task.id);
          if (!isCurrent() || !latest || !latest.enabled) return;
          const missed = latest.nextRunAt !== undefined && latest.nextRunAt < now;
          const existingJob = jobs.get(latest.id);
          const existingOneShot = oneShotTimers.get(latest.id);
          if (existingJob) {
            existingJob.resume();
          } else if (existingOneShot) {
            if (!missed) existingOneShot.resume?.();
          } else {
            try {
              await schedule(latest, isCurrent, missed);
            } catch (error) {
              if (!isCurrent()) return;
              dependencies.error(`Could not re-arm task ${latest.id} after resume.`, error);
              return;
            }
            if (!isCurrent()) return;
          }
          // Pending routine fires already had their timer re-armed above; their
          // recovery/retry queue handles draining them via `scanPendingRoutines()`.
          if (latest.pendingRoutineFires?.length) return;
          if (!missed || latest.nextRunAt === undefined) return;
          if (runningTasks.has(latest.id)) return;
          const missedAt = latest.nextRunAt;
          if (queuedCatchUp.get(latest.id) === missedAt) return;
          const job = jobs.get(latest.id);
          const oneShot = oneShotTimers.get(latest.id);
          if (!job && !oneShot) return;
          const ownsCatchup = () =>
            isCurrent() &&
            (job ? jobs.get(latest.id) === job : oneShotTimers.get(latest.id) === oneShot);
          queuedCatchUp.set(latest.id, missedAt);
          catchUp.enqueue(() => {
            if (queuedCatchUp.get(latest.id) === missedAt) queuedCatchUp.delete(latest.id);
            const result = dispatch(latest.id, {
              automatic: true,
              isCurrent: ownsCatchup,
              missedAt,
            });
            if (result.kind !== "dispatched") return undefined;
            return result.completion.catch((error) =>
              error instanceof UnclaimableScheduledFire
                ? undefined
                : recordUnexpectedFailure(latest, error, ownsCatchup),
            );
          }, ownsCatchup);
        });
        if (!isCurrent()) return;
      }
      void scanPendingRoutines();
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
      for (const task of await store.list()) {
        if (task.workspaceId !== workspaceId || !task.enabled) continue;
        await withTaskLifecycle(task.id, async () => {
          const latest = await store.get(task.id);
          if (latest?.enabled && latest.workspaceId === workspaceId) await schedule(latest);
        });
      }
    },
  };
}
