// Chat tasks that run when something happens (docs/scheduled-task-triggers.md).
//
// A watch checks an address or a project script every N minutes on the
// shared event core (bot-routine-events/watch.ts and dispatcher.ts); the
// check itself never runs a model. A change becomes one event, and the event
// runs the task through the schedule service, which lands it through C4's
// `deliverTaskRunToChat` with what happened fenced as data.
//
// Limits per task: one run every 5 minutes and 48 a day; across every task,
// at most 4 trigger runs at once. Accepted events whose run wasn't recorded
// are replayed after a restart. Triggers never hold the computer awake.

import { promises as fs } from "node:fs";
import path from "node:path";
import { BOT_WATCH_LIMITS } from "../../renderer/shared/bot-routine-trigger.js";
import { mapWithConcurrency } from "../shared/concurrency.js";
import {
  SCHEDULED_TASK_CODEMODE_LIMITS,
  SCHEDULED_TASK_TRIGGER_LIMITS,
  type ScheduledTaskMcpEventTrigger,
  type ScheduledTaskWatchTrigger,
} from "../../renderer/shared/scheduled-task-trigger.js";
import { createEventRoutineDispatcher } from "./bot-routine-events/dispatcher.js";
import { createEventWatches, type BotWatchOutcome } from "./bot-routine-events/watch.js";
import type { BotWatchCheck } from "./bot-routine-events/watch-sources.js";
import type { McpPushEventEnvelope, McpPushEventSubscription } from "./mcp-push-events.js";
import type {
  ScheduledCodemodeEventInput,
  ScheduledCodemodeOutcome,
} from "./scheduled-codemode.js";
import type { ScriptProcessResult } from "./schedule-script.js";
import { SCRIPT_REVIEW_REQUIRED, type ScheduledScriptBinding } from "./schedule-script-policy.js";
import { ScheduledTaskIneligible, type ScheduledRunTrigger } from "./schedule-service-core.js";
import {
  createTaskLinkWebhook,
  linkEventText,
  mergeLinkBatches,
} from "./scheduled-task-link-trigger.js";
import type {
  TaskConnectorSource,
  TaskConnectorTriggers,
} from "./scheduled-task-connector-trigger.js";
import {
  TASK_TRIGGER_PAYLOAD_CHARS,
  type ScheduledTaskTriggerStore,
  type TaskTriggerRoutine,
} from "./scheduled-task-triggers-store.js";
import type { ScheduledRun, ScheduledTask } from "./types.js";

const MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY = 4;

type EventTrigger = Extract<ScheduledRunTrigger, { kind: "event" }>;

export interface ScheduledTaskCodemodeRunParams {
  task: ScheduledTask;
  code: string;
  args?: unknown;
  state: unknown;
  runs: number;
  event?: ScheduledCodemodeEventInput;
  signal: AbortSignal;
}

export interface ScheduledTaskMcpEventSubscribeParams {
  task: ScheduledTask;
  trigger: ScheduledTaskMcpEventTrigger;
  cursor: string | null;
  onEvent: (envelope: McpPushEventEnvelope) => void | Promise<void>;
  onClosed: (reason?: string) => void;
  signal: AbortSignal;
}

export interface ScheduledTaskTriggersDependencies {
  store: ScheduledTaskTriggerStore;
  /** Scheduled tasks are started and switched on. */
  isActive(): boolean;
  /** Runs the task for one event; resolves with the recorded run. */
  runEvent(taskId: string, event: EventTrigger, runId: string): Promise<ScheduledRun>;
  /** The run recorded under this id, if any (a replayed event that already ran). */
  findRun(taskId: string, runId: string): Promise<ScheduledRun | undefined>;
  /** One GET of a watched address; `publicOnly` for a watch Aiden proposed (never this computer or a private network). */
  fetchUrl(
    url: string,
    signal: AbortSignal,
    options: { publicOnly: boolean },
  ): Promise<BotWatchCheck>;
  /** The script's path (and bound selection) and the folder it runs in (the task's project), or why it can't run. */
  resolveScript(
    task: ScheduledTask,
    script: string,
  ): Promise<{ path: string; cwd: string; binding?: ScheduledScriptBinding }>;
  /** Runs a script check (runBoundScheduledScript in production). */
  execScript(
    scriptPath: string,
    options: {
      cwd: string;
      timeoutMs: number;
      outputLimit: number;
      signal: AbortSignal;
      env: Readonly<Record<string, string>>;
      binding?: ScheduledScriptBinding;
    },
  ): Promise<ScriptProcessResult>;
  /** The folder each task's private check state file lives in. */
  checkStateDir(): Promise<string>;
  /** Connected-app checks (scheduled-task-connector-trigger.ts); they never connect or sign in. */
  connector?: Pick<TaskConnectorTriggers, "check">;
  /** A link's signing secret, when it has one. */
  linkSecret(taskId: string): Promise<string | null>;
  /** Three failed checks (or one revoked connected app) turned the trigger off: one card in the task's landing chat. */
  paused(task: ScheduledTask, error: string, afterFailures: boolean): Promise<void>;
  /**
   * A connected-app task that is on but has no source bound (a save that
   * stopped before binding it): show that it needs one, since it never checks.
   */
  needsSource?(task: ScheduledTask): Promise<void>;
  /**
   * What the task held was dropped (today's 48 runs were used up, or its chat
   * stayed busy through every retry). One card where its runs land.
   */
  dropped?(task: ScheduledTask, card: { summary: string; text: string }): Promise<void>;
  /** A check's result was saved, so the task's row may show something new. */
  changed?(taskId: string): void;
  /** Runs a zero-token JS codemode watch check or MCP event filter script. */
  runCodemode?(params: ScheduledTaskCodemodeRunParams): Promise<ScheduledCodemodeOutcome>;
  /** Marks an expired or self-completed (`{ done: true }`) task as completed and disabled. */
  completeTask?(taskId: string, reason: "expired" | "done"): Promise<void>;
  /** Subscribes to a push event stream on an already-connected MCP server. */
  subscribeMcpEvent?(
    params: ScheduledTaskMcpEventSubscribeParams,
  ): Promise<McpPushEventSubscription | undefined>;
  now(): number;
  timeZone(): string;
  setTimer(fn: () => void, ms: number): { cancel(): void };
  onError?(error: unknown): void;
}

/** What a script check's process result means for the watch. */
export function scriptCheckResult(script: string, result: ScriptProcessResult): BotWatchCheck {
  const failed = (error: string): BotWatchCheck => ({ ok: false, error });
  if (result.aborted) return failed(`${script} was stopped.`);
  if (result.timedOut) return failed(`${script} ran longer than 60 seconds.`);
  if (result.outputLimitExceeded) return failed(`${script} printed more than 1 MB.`);
  if (result.exitCode !== 0) {
    return failed(
      result.exitCode === null
        ? `${script} was stopped by ${result.signal ?? "a signal"}.`
        : `${script} exited with code ${result.exitCode}.`,
    );
  }
  return { ok: true, bytes: new TextEncoder().encode(result.stdout) };
}

/** A queue of at most `size` holders; waiting callers go in arrival order. */
function createSlots(size: number) {
  let busy = 0;
  const waiting: Array<() => void> = [];
  return {
    async take(): Promise<() => void> {
      if (busy >= size) await new Promise<void>((resolve) => waiting.push(resolve));
      else busy += 1;
      let released = false;
      return () => {
        if (released) return;
        released = true;
        const next = waiting.shift();
        if (next) next();
        else busy -= 1;
      };
    },
  };
}

/**
 * Two undelivered payloads as one (a change held inside the gap, or a run
 * skipped for a busy chat): a link's calls join one batch (20 at most, saying
 * how many were dropped); a watch's newest change comes first, then the
 * earlier one, and the end is cut at the payload bound.
 */
function combineHeld(link: boolean, older: string, newer: string | undefined): string {
  if (newer === undefined) return older;
  if (link) return mergeLinkBatches(older, newer, TASK_TRIGGER_PAYLOAD_CHARS);
  return `${newer}\n\nAn earlier change that wasn't delivered yet:\n${older}`;
}

const errorText = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** A script watch's private state file (`AIDEN_CHECK_STATE`) in the check state folder. */
export function taskCheckStateFile(dir: string, taskId: string): string {
  return path.join(dir, `${taskId.replace(/[^A-Za-z0-9_-]/gu, "_")}.state`);
}

/** A chat that used its task runs for the hour has room again within the hour. */
export const CHAT_BUDGET_RETRY_MS = 60 * 60_000;
/** Times a run that delivered nothing (busy chat, chat out of task runs) is held again before its payload is dropped. */
export const TASK_TRIGGER_RETRIES = 6;

/**
 * A run that failed before it could be recorded (the task store couldn't be
 * read, its workspace was changing) is tried again after this, doubling with
 * each retry up to an hour, at most `TASK_TRIGGER_RETRIES` times.
 */
export const TASK_TRIGGER_FAILURE_RETRY_MS = 60_000;
const TASK_TRIGGER_FAILURE_RETRY_MAX_MS = 60 * 60_000;

/** A link's log changes at most this often reach the task list. */
const LOG_BROADCAST_MS = 2_000;

/** A run that went ahead but delivered nothing: its chat was busy or out of task runs this hour. */
const undelivered = (run: ScheduledRun | undefined) =>
  run?.result === "skipped" && (run.reason === "chat_busy" || run.reason === "chat_budget");

/** A wake delivery succeeded only when the run actually executed (`success` or `silent`). */
const wakeDelivered = (run: ScheduledRun | undefined) =>
  run !== undefined && (run.result === "success" || run.result === "silent");

function codemodeWatchIntervalMs(trigger: ScheduledTaskWatchTrigger): number {
  if (trigger.everySeconds !== undefined) {
    const seconds = Math.max(
      SCHEDULED_TASK_CODEMODE_LIMITS.minEverySeconds,
      Math.min(SCHEDULED_TASK_CODEMODE_LIMITS.maxEverySeconds, trigger.everySeconds),
    );
    return seconds * 1_000;
  }
  const minutes = Math.max(SCHEDULED_TASK_CODEMODE_LIMITS.minEveryMinutes, trigger.everyMinutes);
  return minutes * 60_000;
}

function truncateChars(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  const points = [...text];
  if (points.length <= maxChars) return text;
  return `${points.slice(0, Math.max(0, maxChars - 1)).join("")}…`;
}

function formatCodemodeWakePayload(
  outcome: Extract<ScheduledCodemodeOutcome, { ok: true }>,
): string {
  const prompt = outcome.wakePrompt?.trim();
  const summary = outcome.wakeSummary?.trim();
  const text = prompt || summary || "Codemode check requested a wake.";
  return truncateChars(text, TASK_TRIGGER_PAYLOAD_CHARS);
}

function formatMcpEventPayload(envelope: McpPushEventEnvelope): string {
  const headerLines = [
    `MCP push event: ${envelope.method}`,
    `Server: ${envelope.serverId}`,
    ...(envelope.resourceUri ? [`Resource: ${envelope.resourceUri}`] : []),
  ];
  let body: string;
  try {
    body = JSON.stringify(envelope.data, null, 2) ?? "{}";
  } catch {
    body = String(envelope.data);
  }
  const text = `${headerLines.join("\n")}\n\n${body}`;
  return truncateChars(text, TASK_TRIGGER_PAYLOAD_CHARS);
}

export function createScheduledTaskTriggers(deps: ScheduledTaskTriggersDependencies) {
  const slots = createSlots(SCHEDULED_TASK_TRIGGER_LIMITS.runningOverall);
  let stopped = true;

  /**
   * Holds an event's payload again in the write that settles its receipt. A
   * rejected write may still have landed, so it is never repeated here: the
   * receipt (or the held copy, if the write landed) is what the next start
   * replays, and `requeue` itself does nothing for a receipt already settled.
   */
  async function holdAgain(
    routine: TaskTriggerRoutine,
    held: { eventId: string; payload: string; watchRevision?: number; retries?: number },
    settles: string,
    link: boolean,
    notBefore: number | undefined,
  ): Promise<{ settled: boolean }> {
    try {
      await dispatcher.requeue(
        routine.id,
        routine.id,
        held,
        (older, newer) => combineHeld(link, older, newer),
        {
          settles,
          refund: true,
          maxRetries: TASK_TRIGGER_RETRIES,
          ...(notBefore !== undefined ? { notBefore } : {}),
        },
      );
    } catch (error) {
      deps.onError?.(error);
      return { settled: false };
    }
    return { settled: !stopped };
  }

  async function runOnce(
    routine: TaskTriggerRoutine,
    event: { eventId: string; payload: string; watchRevision?: number; retries?: number },
  ): Promise<{ settled: boolean }> {
    const release = await slots.take();
    try {
      if (stopped) return { settled: false };
      const runId = `event:${routine.id}:${event.eventId}`;
      const recorded = await deps.findRun(routine.id, runId);
      // A run that delivered nothing (Aiden may have stopped before its
      // payload was held again) runs again, like one that was cut short.
      if (recorded && recorded.result !== "blocked" && !undelivered(recorded))
        return { settled: true };
      const link = routine.task.trigger.kind === "webhook";
      let run: ScheduledRun;
      try {
        run = await deps.runEvent(
          routine.id,
          {
            kind: "event",
            eventId: event.eventId,
            source: link ? "webhook" : "watch",
            payload: link
              ? linkEventText(event.payload, TASK_TRIGGER_PAYLOAD_CHARS)
              : event.payload,
          },
          runId,
        );
      } catch (error) {
        if (stopped) return { settled: false };
        deps.onError?.(error);
        // The task was deleted, paused, turned off or lost its trigger: the event is dropped.
        if (error instanceof ScheduledTaskIneligible) return { settled: true };
        // Anything else may pass: hold the event again under its own id, so a
        // replay reads a run it may have recorded instead of running twice,
        // and try again later, at most TASK_TRIGGER_RETRIES times.
        const retries = event.retries ?? 0;
        return holdAgain(
          routine,
          {
            eventId: event.eventId,
            payload: event.payload,
            ...(event.watchRevision !== undefined ? { watchRevision: event.watchRevision } : {}),
            ...(retries ? { retries } : {}),
          },
          event.eventId,
          link,
          deps.now() +
            Math.min(
              TASK_TRIGGER_FAILURE_RETRY_MAX_MS,
              TASK_TRIGGER_FAILURE_RETRY_MS * 2 ** retries,
            ),
        );
      }
      // Its chat was busy or out of task runs this hour: what happened waits
      // for the next allowed run instead of being lost, and the run doesn't
      // count toward the day's 48. A chat out of runs has room within the hour.
      if (!stopped && undelivered(run)) {
        return holdAgain(
          routine,
          {
            eventId: `${event.eventId.slice(0, 120)}~${deps.now().toString(36)}`,
            payload: event.payload,
            ...(event.watchRevision !== undefined ? { watchRevision: event.watchRevision } : {}),
            ...(event.retries ? { retries: event.retries } : {}),
          },
          event.eventId,
          link,
          run.reason === "chat_budget" ? deps.now() + CHAT_BUDGET_RETRY_MS : undefined,
        );
      }
      // A run cut short by Aiden stopping runs again at the next start.
      return { settled: !stopped };
    } finally {
      release();
    }
  }

  const dispatcher = createEventRoutineDispatcher<TaskTriggerRoutine>({
    ownerKey: (routine) => routine.id,
    store: deps.store,
    run: (routine, event) => runOnce(routine, event),
    isPaused: async () => !deps.isActive(),
    // A link chooses its own gap (1–60 minutes); a watch waits 5.
    limits: (routine) => ({
      minGapMs:
        routine.task.trigger.kind === "webhook"
          ? routine.task.trigger.gapMinutes * 60_000
          : SCHEDULED_TASK_TRIGGER_LIMITS.minGapMs,
      perDay: SCHEDULED_TASK_TRIGGER_LIMITS.perDay,
    }),
    payloadChars: TASK_TRIGGER_PAYLOAD_CHARS,
    // Calls inside a link's gap are batched (20 at most); a watch keeps its
    // newest change first, then earlier ones not yet delivered.
    mergeHeld: (held, incoming, routine) =>
      combineHeld(routine.task.trigger.kind === "webhook", held.payload, incoming.payload),
    heldDropped: async (routine, held, reason, already = []) => {
      const link = routine.task.trigger.kind === "webhook";
      const what = link ? "the calls" : "the change";
      const were = link ? "were" : "was";
      const card =
        reason === "daily_limit"
          ? {
              summary: `Today's ${SCHEDULED_TASK_TRIGGER_LIMITS.perDay} runs were used up`,
              text: `Scheduled task "${routine.task.name}" already ran ${SCHEDULED_TASK_TRIGGER_LIMITS.perDay} times today, so ${what} it was holding ${were} dropped. It runs again tomorrow.`,
            }
          : {
              summary: "Couldn't deliver, dropped",
              text: `Scheduled task "${routine.task.name}" tried ${TASK_TRIGGER_RETRIES + 1} times but couldn't deliver (its chat was busy or out of task runs, or the run couldn't start), so ${what} it was holding ${were} dropped. It runs again on the next ${link ? "call" : "change"}.`,
            };
      // Each part is shown once: a retry after a failure skips what was already shown.
      const done = new Set(already);
      try {
        if (!done.has("card")) await deps.dropped?.(routine.task, card);
        done.add("card");
        if (link && !done.has("log")) {
          // A retried drop's line is keyed by its notice, so a write that landed and then failed isn't added twice.
          await deps.store.appendLog(
            routine.id,
            reason === "daily_limit"
              ? {
                  at: deps.now(),
                  outcome: "daily_limit",
                  preview: "Held calls dropped: today's runs were used up.",
                }
              : {
                  at: deps.now(),
                  outcome: "dropped",
                  preview: "Held calls dropped: they couldn't be delivered.",
                },
            reason === "retries" ? { key: `${held.eventId}:retries:log` } : {},
          );
        }
        done.add("log");
      } catch (error) {
        return { done: [...done], failed: error };
      } finally {
        deps.changed?.(routine.id);
      }
      return { done: [...done] };
    },
    now: deps.now,
    timeZone: deps.timeZone,
    setTimer: deps.setTimer,
    onError: deps.onError,
  });

  async function checkState(taskId: string): Promise<string> {
    const dir = await deps.checkStateDir();
    await fs.mkdir(dir, { recursive: true, mode: 0o700 });
    const file = taskCheckStateFile(dir, taskId);
    const handle = await fs.open(file, "a", 0o600);
    await handle.close();
    return file;
  }

  /** Keeps a script's state file within 8 KB, keeping the start. */
  async function capState(file: string): Promise<void> {
    const stat = await fs.stat(file).catch(() => undefined);
    if (stat && stat.size > SCHEDULED_TASK_TRIGGER_LIMITS.checkStateBytes) {
      await fs.truncate(file, SCHEDULED_TASK_TRIGGER_LIMITS.checkStateBytes);
    }
  }

  async function check(routine: TaskTriggerRoutine, signal: AbortSignal): Promise<BotWatchCheck> {
    if (routine.task.trigger.kind === "connector") {
      if (!deps.connector)
        return { ok: false, error: "Connected-app checks aren't available here." };
      const trigger = routine.task.trigger;
      return deps.connector.check(
        { id: routine.id, trigger },
        routine.connectorSource,
        routine.watch?.connectorBaseline,
        signal,
      );
    }
    if (routine.task.trigger.kind !== "watch")
      return { ok: false, error: "This task has no watch." };
    const source = routine.task.trigger.source;
    if (source.type === "url")
      return deps.fetchUrl(source.url, signal, {
        publicOnly: routine.task.trigger.agentProposed === true,
      });
    if (source.type !== "script") return { ok: false, error: "This watch runs through codemode." };
    let resolved: { path: string; cwd: string; binding?: ScheduledScriptBinding };
    try {
      resolved = await deps.resolveScript(routine.task, source.script);
    } catch (error) {
      const message = errorText(error);
      return {
        ok: false,
        error: message.slice(0, 200),
        ...(message === SCRIPT_REVIEW_REQUIRED ? { pause: true } : {}),
      };
    }
    const state = await checkState(routine.id);
    let result: ScriptProcessResult;
    try {
      result = await deps.execScript(resolved.path, {
        cwd: resolved.cwd,
        timeoutMs: BOT_WATCH_LIMITS.scriptTimeoutMs,
        outputLimit: BOT_WATCH_LIMITS.scriptBytes,
        signal,
        env: { AIDEN_CHECK_STATE: state, AIDEN_CHECK_RUNS: String(routine.checkRuns) },
        ...(resolved.binding ? { binding: resolved.binding } : {}),
      });
    } catch (error) {
      const message = errorText(error);
      if (message === SCRIPT_REVIEW_REQUIRED) {
        return { ok: false, error: message.slice(0, 200), pause: true };
      }
      return { ok: false, error: `${source.script} couldn't start.` };
    } finally {
      await capState(state).catch((error: unknown) => deps.onError?.(error));
    }
    await deps.store.countCheckRun(routine.id).catch((error: unknown) => deps.onError?.(error));
    return scriptCheckResult(source.script, result);
  }

  const watches = createEventWatches<TaskTriggerRoutine>({
    ownerKey: (routine) => routine.id,
    routines: () => deps.store.all(),
    store: deps.store,
    check,
    dispatcher,
    isPaused: async () => !deps.isActive(),
    paused: async (routine, error) => {
      await deps.paused(
        routine.task,
        error,
        (routine.watch?.failures ?? 0) >= BOT_WATCH_LIMITS.failuresBeforePause,
      );
      deps.changed?.(routine.id);
    },
    recovered: async () => undefined,
    reportsOutput: (routine) =>
      routine.task.trigger.kind === "watch" && routine.task.trigger.source.type === "script",
    now: deps.now,
    setTimer: deps.setTimer,
    onError: deps.onError,
    checked: (routine) => deps.changed?.(routine.id),
  });

  /** A busy link tells the task list at most once every 2 seconds, and always about its latest call. */
  const logBroadcasts = new Map<string, { at: number; pending?: { cancel(): void } }>();
  function broadcastLog(taskId: string): void {
    if (!deps.changed) return;
    const now = deps.now();
    const state = logBroadcasts.get(taskId) ?? { at: -Infinity };
    if (state.pending) return;
    if (now - state.at >= LOG_BROADCAST_MS) {
      logBroadcasts.set(taskId, { at: now });
      deps.changed(taskId);
      return;
    }
    state.pending = deps.setTimer(
      () => {
        logBroadcasts.set(taskId, { at: deps.now() });
        deps.changed?.(taskId);
      },
      state.at + LOG_BROADCAST_MS - now,
    );
    logBroadcasts.set(taskId, state);
  }

  const webhook = createTaskLinkWebhook({
    active: () => !stopped && deps.isActive(),
    tokenTask: (token) => deps.store.tokenTask(token),
    findByToken: (token) => deps.store.findByToken(token),
    secret: (taskId) => deps.linkSecret(taskId),
    emit: (taskId, event) => dispatcher.emit(taskId, taskId, event),
    log: async (taskId, entry, options) => {
      await deps.store.appendLog(taskId, entry, options);
      broadcastLog(taskId);
    },
    now: deps.now,
  });

  // ---------------------------------------------------------------------------
  // Zero-token codemode watches (sub-minute >= 15s and >= 1m) with transactional
  // JSON state and `done` commit strictly after wake delivery succeeds.
  // ---------------------------------------------------------------------------
  let codemodeGeneration = 0;
  let codemodeAttemptSeq = 0;
  const codemodeTimers = new Map<string, { key: string; timer: { cancel(): void } }>();
  const codemodeInFlight = new Map<string, { revision: number; abort: AbortController }>();
  const codemodeWork = new Set<Promise<BotWatchOutcome>>();
  let codemodeRearming: Promise<void> = Promise.resolve();

  const codemodeLive = (epoch: number) => !stopped && codemodeGeneration === epoch;

  function armCodemodeWatch(routine: TaskTriggerRoutine): void {
    if (stopped || routine.task.trigger.kind !== "watch") return;
    const everyMs = codemodeWatchIntervalMs(routine.task.trigger);
    const at = routine.watch?.nextCheckAt ?? deps.now() + everyMs;
    const key = `${routine.updatedAt}@${at}`;
    if (codemodeTimers.get(routine.id)?.key === key) return;
    codemodeTimers.get(routine.id)?.timer.cancel();
    codemodeTimers.set(routine.id, {
      key,
      timer: deps.setTimer(
        () => {
          codemodeTimers.delete(routine.id);
          void checkCodemodeWatchNow(routine.id).catch((error: unknown) => deps.onError?.(error));
        },
        Math.max(0, at - deps.now()),
      ),
    });
  }

  async function deliverTransactionalWake(
    taskId: string,
    eventId: string,
    payload: string,
    signal: AbortSignal,
    expectedRevision?: number,
  ): Promise<{ delivered: boolean; ineligible: boolean }> {
    const now = deps.now();
    const todayKey = new Intl.DateTimeFormat("en-CA", {
      timeZone: deps.timeZone(),
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    }).format(new Date(now));
    // Enforce per-task minGapMs (5m), perDay (48/day), and eventId dedupe before waking the model.
    const admitted = await deps.store.mutate<{
      ok: boolean;
      prevLastRunAt: number | undefined;
      prevDay: { key: string; count: number } | undefined;
      prevSeen: string[];
    }>(taskId, taskId, (fresh) => {
      if (
        !fresh.enabled ||
        (expectedRevision !== undefined && fresh.updatedAt !== expectedRevision)
      ) {
        return {
          result: {
            ok: false,
            prevLastRunAt: fresh.lastRunAt,
            prevDay: fresh.day,
            prevSeen: fresh.seenEventIds,
          },
        };
      }
      if (fresh.seenEventIds.includes(eventId)) {
        return {
          result: {
            ok: false,
            prevLastRunAt: fresh.lastRunAt,
            prevDay: fresh.day,
            prevSeen: fresh.seenEventIds,
          },
        };
      }
      if (
        fresh.lastRunAt !== undefined &&
        now - fresh.lastRunAt < SCHEDULED_TASK_TRIGGER_LIMITS.minGapMs
      ) {
        return {
          result: {
            ok: false,
            prevLastRunAt: fresh.lastRunAt,
            prevDay: fresh.day,
            prevSeen: fresh.seenEventIds,
          },
        };
      }
      const dayCount = fresh.day?.key === todayKey ? fresh.day.count : 0;
      if (dayCount >= SCHEDULED_TASK_TRIGGER_LIMITS.perDay) {
        return {
          result: {
            ok: false,
            prevLastRunAt: fresh.lastRunAt,
            prevDay: fresh.day,
            prevSeen: fresh.seenEventIds,
          },
        };
      }
      const nextSeen = [...fresh.seenEventIds, eventId].slice(-64);
      return {
        next: {
          ...fresh,
          lastRunAt: now,
          day: { key: todayKey, count: dayCount + 1 },
          seenEventIds: nextSeen,
        },
        result: {
          ok: true,
          prevLastRunAt: fresh.lastRunAt,
          prevDay: fresh.day,
          prevSeen: fresh.seenEventIds,
        },
      };
    });
    if (!admitted?.ok) {
      return { delivered: false, ineligible: false };
    }

    const refundGate = async () => {
      await deps.store
        .mutate(taskId, taskId, (fresh) => {
          if (expectedRevision !== undefined && fresh.updatedAt !== expectedRevision) {
            return { result: undefined };
          }
          const refundedDay =
            fresh.day?.key === todayKey && fresh.day.count > 0
              ? { key: todayKey, count: fresh.day.count - 1 }
              : admitted.prevDay;
          return {
            next: {
              ...fresh,
              ...(admitted.prevLastRunAt !== undefined
                ? { lastRunAt: admitted.prevLastRunAt }
                : { lastRunAt: undefined }),
              ...(refundedDay ? { day: refundedDay } : { day: undefined }),
              seenEventIds: fresh.seenEventIds.filter((id) => id !== eventId),
            },
            result: true,
          };
        })
        .catch(() => undefined);
    };

    const release = await slots.take();
    try {
      if (stopped || signal.aborted || !deps.isActive()) {
        await refundGate();
        return { delivered: false, ineligible: false };
      }
      const runId = `event:${taskId}:${eventId}`;
      const run = await deps.runEvent(
        taskId,
        { kind: "event", eventId, source: "watch", payload },
        runId,
      );
      if (stopped || signal.aborted) {
        return { delivered: false, ineligible: false };
      }
      const delivered = wakeDelivered(run);
      if (!delivered) await refundGate();
      return { delivered, ineligible: false };
    } catch (error) {
      await refundGate();
      if (stopped || signal.aborted) return { delivered: false, ineligible: false };
      if (error instanceof ScheduledTaskIneligible) {
        return { delivered: false, ineligible: true };
      }
      deps.onError?.(error);
      return { delivered: false, ineligible: false };
    } finally {
      release();
    }
  }

  async function recordCodemodeFailure(
    taskId: string,
    expectedRevision: number,
    checkedAt: number,
    nextCheckAt: number | undefined,
    errorMessage: string,
    logs: readonly string[],
  ): Promise<{ paused: boolean; task?: ScheduledTask } | undefined> {
    const decision = await deps.store.mutate<{ paused: boolean; task: ScheduledTask } | undefined>(
      taskId,
      taskId,
      (fresh) => {
        if (!fresh.enabled || fresh.updatedAt !== expectedRevision) return { result: undefined };
        const state = fresh.watch ?? { failures: 0 };
        const failures = state.failures + 1;
        const pause = failures >= BOT_WATCH_LIMITS.failuresBeforePause;
        const watch = {
          ...state,
          failures,
          lastError: errorMessage.slice(0, 200),
          lastResult: "error" as const,
          lastCheckAt: checkedAt,
          ...(nextCheckAt !== undefined ? { nextCheckAt } : {}),
        };
        const next: TaskTriggerRoutine = { ...fresh, watch, ...(pause ? { enabled: false } : {}) };
        return { next, result: { paused: pause, task: next.task } };
      },
    );
    if (!decision) return undefined;
    await deps.store
      .commitCodemodeState(taskId, { hasState: false, lastLogs: logs })
      .catch((error: unknown) => deps.onError?.(error));
    return decision;
  }

  async function performCodemodeCheckNow(taskId: string): Promise<BotWatchOutcome> {
    if (stopped || codemodeInFlight.has(taskId)) return "skipped";
    const epoch = codemodeGeneration;
    const abort = new AbortController();
    codemodeInFlight.set(taskId, { revision: -1, abort });
    let completedOrExpired = false;
    try {
      const [routine] = await deps.store.list(taskId);
      if (
        !codemodeLive(epoch) ||
        !routine ||
        !routine.enabled ||
        routine.task.trigger.kind !== "watch" ||
        routine.task.trigger.source.type !== "codemode"
      ) {
        return "skipped";
      }
      codemodeInFlight.set(taskId, { revision: routine.updatedAt, abort });
      const trigger = routine.task.trigger;
      const source = trigger.source;
      if (source.type !== "codemode") return "skipped";
      const everyMs = codemodeWatchIntervalMs(trigger);
      const checkedAt = deps.now();

      if (!deps.isActive()) {
        const at = checkedAt + everyMs;
        await deps.store.mutate(taskId, taskId, (fresh) =>
          !codemodeLive(epoch) || fresh.updatedAt !== routine.updatedAt
            ? { result: undefined }
            : {
                next: { ...fresh, watch: { ...(fresh.watch ?? { failures: 0 }), nextCheckAt: at } },
                result: true,
              },
        );
        return "skipped";
      }

      // Check task deadline before executing any codemode check.
      if (routine.task.expiresAt !== undefined && checkedAt >= routine.task.expiresAt) {
        completedOrExpired = true;
        await deps
          .completeTask?.(taskId, "expired")
          .catch((error: unknown) => deps.onError?.(error));
        deps.changed?.(taskId);
        return "skipped";
      }

      const nextCheckAt = checkedAt + everyMs;
      if (!deps.runCodemode) {
        await deps.store.mutate(taskId, taskId, (fresh) =>
          !codemodeLive(epoch) || !fresh.enabled || fresh.updatedAt !== routine.updatedAt
            ? { result: undefined }
            : {
                next: {
                  ...fresh,
                  watch: { ...(fresh.watch ?? { failures: 0 }), nextCheckAt },
                },
                result: true,
              },
        );
        return "skipped";
      }

      let outcome: ScheduledCodemodeOutcome;
      try {
        outcome = await deps.runCodemode({
          task: routine.task,
          code: source.code,
          ...(source.args !== undefined ? { args: source.args } : {}),
          state: routine.codemodeState,
          runs: routine.codemodeRuns ?? 0,
          signal: abort.signal,
        });
      } catch (error) {
        if (!codemodeLive(epoch) || abort.signal.aborted) return "skipped";
        outcome = {
          ok: false,
          error: errorText(error),
          logs: [],
          toolCalls: [],
          durationMs: 0,
        };
      }

      if (!codemodeLive(epoch) || abort.signal.aborted || !deps.isActive()) return "skipped";

      if (!outcome.ok && outcome.unavailable) {
        // Unavailable runtime/dependencies: skip without incrementing failures.
        await deps.store.mutate(taskId, taskId, (fresh) =>
          !codemodeLive(epoch) || !fresh.enabled || fresh.updatedAt !== routine.updatedAt
            ? { result: undefined }
            : {
                next: {
                  ...fresh,
                  watch: { ...(fresh.watch ?? { failures: 0 }), nextCheckAt },
                },
                result: true,
              },
        );
        deps.changed?.(taskId);
        return "skipped";
      }

      if (!outcome.ok) {
        const failure = await recordCodemodeFailure(
          taskId,
          routine.updatedAt,
          checkedAt,
          nextCheckAt,
          outcome.error,
          outcome.logs,
        );
        if (!failure || !codemodeLive(epoch)) return "skipped";
        if (failure.paused) {
          await deps
            .paused(failure.task ?? routine.task, outcome.error, true)
            .catch((error: unknown) => deps.onError?.(error));
          deps.changed?.(taskId);
          return "paused";
        }
        deps.changed?.(taskId);
        return "error";
      }

      if (!outcome.woke) {
        // 0-token quiet check: update watch bookkeeping and commit state/done immediately.
        const mutated = await deps.store.mutate<boolean>(taskId, taskId, (fresh) => {
          if (!codemodeLive(epoch) || !fresh.enabled || fresh.updatedAt !== routine.updatedAt) {
            return { result: false };
          }
          const {
            lastError: _err,
            unsettledFailure: _unsettled,
            ...rest
          } = fresh.watch ?? {
            failures: 0,
          };
          return {
            next: {
              ...fresh,
              watch: {
                ...rest,
                failures: 0,
                lastResult: "no_change" as const,
                lastCheckAt: checkedAt,
                nextCheckAt,
              },
            },
            result: true,
          };
        });
        if (!mutated || !codemodeLive(epoch)) return "skipped";
        const committed = await deps.store.commitCodemodeState(taskId, {
          ...(outcome.hasState ? { hasState: true, state: outcome.state } : { hasState: false }),
          incrementRuns: true,
          lastLogs: outcome.logs,
          expectedRevision: routine.updatedAt,
        });
        if (committed && outcome.done) {
          completedOrExpired = true;
          await deps
            .completeTask?.(taskId, "done")
            .catch((error: unknown) => deps.onError?.(error));
        }
        deps.changed?.(taskId);
        return "no_change";
      }

      // Woke: deliver via runEvent FIRST; commit state & done ONLY after delivery succeeds.
      const [beforeWake] = await deps.store.list(taskId);
      if (
        !codemodeLive(epoch) ||
        !beforeWake ||
        !beforeWake.enabled ||
        beforeWake.updatedAt !== routine.updatedAt
      ) {
        return "skipped";
      }
      codemodeAttemptSeq += 1;
      const eventId = `codemode-${checkedAt.toString(36)}-${(routine.codemodeRuns ?? 0) + 1}-${codemodeAttemptSeq}`;
      const payload = formatCodemodeWakePayload(outcome);
      const delivery = await deliverTransactionalWake(
        taskId,
        eventId,
        payload,
        abort.signal,
        routine.updatedAt,
      );
      if (!codemodeLive(epoch) || abort.signal.aborted) return "skipped";

      if (!delivery.delivered) {
        // Wake delivery failed: DO NOT commit state or `done`. Reschedule next check.
        if (!delivery.ineligible) {
          await deps.store.mutate(taskId, taskId, (fresh) =>
            !codemodeLive(epoch) || !fresh.enabled || fresh.updatedAt !== routine.updatedAt
              ? { result: undefined }
              : {
                  next: {
                    ...fresh,
                    watch: {
                      ...(fresh.watch ?? { failures: 0 }),
                      lastCheckAt: checkedAt,
                      nextCheckAt,
                    },
                  },
                  result: true,
                },
          );
          deps.changed?.(taskId);
        }
        return delivery.ineligible ? "skipped" : "error";
      }

      // Delivery succeeded: transactionally commit state, run count, logs, and optional `done`.
      const mutated = await deps.store.mutate<boolean>(taskId, taskId, (fresh) => {
        if (!codemodeLive(epoch) || !fresh.enabled || fresh.updatedAt !== routine.updatedAt) {
          return { result: false };
        }
        const {
          lastError: _err,
          unsettledFailure: _unsettled,
          ...rest
        } = fresh.watch ?? {
          failures: 0,
        };
        return {
          next: {
            ...fresh,
            watch: {
              ...rest,
              failures: 0,
              lastResult: "changed" as const,
              lastCheckAt: checkedAt,
              nextCheckAt,
              sameSince: checkedAt,
            },
          },
          result: true,
        };
      });
      if (!mutated || !codemodeLive(epoch)) return "skipped";

      const committed = await deps.store.commitCodemodeState(taskId, {
        ...(outcome.hasState ? { hasState: true, state: outcome.state } : { hasState: false }),
        incrementRuns: true,
        lastLogs: outcome.logs,
        expectedRevision: routine.updatedAt,
      });
      if (committed && outcome.done) {
        completedOrExpired = true;
        await deps.completeTask?.(taskId, "done").catch((error: unknown) => deps.onError?.(error));
      }
      deps.changed?.(taskId);
      return "changed";
    } finally {
      codemodeInFlight.delete(taskId);
      if (!completedOrExpired && codemodeLive(epoch)) {
        const [fresh] = await deps.store.list(taskId).catch(() => []);
        if (
          codemodeLive(epoch) &&
          fresh?.enabled &&
          fresh.task.trigger.kind === "watch" &&
          fresh.task.trigger.source.type === "codemode"
        ) {
          if (fresh.task.expiresAt !== undefined && deps.now() >= fresh.task.expiresAt) {
            await deps
              .completeTask?.(taskId, "expired")
              .catch((error: unknown) => deps.onError?.(error));
            deps.changed?.(taskId);
          } else {
            armCodemodeWatch(fresh);
          }
        }
      }
    }
  }

  function checkCodemodeWatchNow(taskId: string): Promise<BotWatchOutcome> {
    const work = performCodemodeCheckNow(taskId);
    codemodeWork.add(work);
    void work.then(
      () => codemodeWork.delete(work),
      () => codemodeWork.delete(work),
    );
    return work;
  }

  async function rearmCodemodeWatchesOnce(epoch: number): Promise<void> {
    const active = await deps.store.listActiveCodemodeWatches();
    if (!codemodeLive(epoch)) return;
    const wanted = new Map<string, TaskTriggerRoutine>();
    const now = deps.now();
    for (const routine of active) {
      if (routine.task.expiresAt !== undefined && now >= routine.task.expiresAt) {
        await deps
          .completeTask?.(routine.id, "expired")
          .catch((error: unknown) => deps.onError?.(error));
        deps.changed?.(routine.id);
        continue;
      }
      wanted.set(routine.id, routine);
    }
    if (!codemodeLive(epoch)) return;
    for (const [id, flight] of codemodeInFlight) {
      const routine = wanted.get(id);
      if (!routine || (flight.revision !== -1 && routine.updatedAt !== flight.revision)) {
        flight.abort.abort();
      }
    }
    for (const [id, entry] of codemodeTimers) {
      if (!wanted.has(id)) {
        entry.timer.cancel();
        codemodeTimers.delete(id);
      }
    }
    for (const routine of wanted.values()) {
      if (codemodeInFlight.has(routine.id)) continue;
      armCodemodeWatch(routine);
    }
  }

  function rearmCodemodeWatches(): Promise<void> {
    const epoch = codemodeGeneration;
    const next = codemodeRearming
      .catch(() => undefined)
      .then(() => rearmCodemodeWatchesOnce(epoch));
    codemodeRearming = next;
    return next;
  }

  // ---------------------------------------------------------------------------
  // MCP push event (`mcp_event`) subscription reconciliation & transactional delivery.
  // ---------------------------------------------------------------------------
  const MAX_MCP_PENDING_EVENTS = 8;
  const MCP_EXPIRY_SLICE_MS = 30_000;

  interface ActiveMcpSubscription {
    key: string;
    abort: AbortController;
    subscription?: McpPushEventSubscription;
    expiryTimer?: { cancel(): void };
    pending: McpPushEventEnvelope[];
    draining: boolean;
  }

  let mcpGeneration = 0;
  const mcpSubscriptions = new Map<string, ActiveMcpSubscription>();
  const mcpEventWork = new Set<Promise<void>>();
  let mcpReconciling: Promise<void> = Promise.resolve();

  const mcpLive = (epoch: number) => !stopped && mcpGeneration === epoch;
  const mcpSubKey = (routine: TaskTriggerRoutine) =>
    `${routine.updatedAt}:${JSON.stringify(routine.task.trigger)}`;

  async function unsubscribeMcpTask(taskId: string): Promise<void> {
    const entry = mcpSubscriptions.get(taskId);
    if (!entry) return;
    mcpSubscriptions.delete(taskId);
    entry.expiryTimer?.cancel();
    entry.expiryTimer = undefined;
    entry.pending.length = 0;
    entry.abort.abort();
    await entry.subscription?.unsubscribe().catch((error: unknown) => deps.onError?.(error));
  }

  function armMcpExpiryTimer(
    taskId: string,
    entry: ActiveMcpSubscription,
    expiresAt: number,
  ): void {
    entry.expiryTimer?.cancel();
    entry.expiryTimer = undefined;
    if (stopped || entry.abort.signal.aborted || mcpSubscriptions.get(taskId) !== entry) return;
    const remaining = expiresAt - deps.now();
    if (remaining <= 0) {
      void unsubscribeMcpTask(taskId)
        .then(() => deps.completeTask?.(taskId, "expired"))
        .then(() => deps.changed?.(taskId))
        .catch((error: unknown) => deps.onError?.(error));
      return;
    }
    entry.expiryTimer = deps.setTimer(
      () => {
        entry.expiryTimer = undefined;
        armMcpExpiryTimer(taskId, entry, expiresAt);
      },
      Math.min(remaining, MCP_EXPIRY_SLICE_MS),
    );
  }

  async function handleMcpEvent(
    taskId: string,
    expectedKey: string,
    envelope: McpPushEventEnvelope,
    signal: AbortSignal,
  ): Promise<void> {
    if (stopped || signal.aborted || !deps.isActive()) return;
    const [routine] = await deps.store.list(taskId);
    if (!routine || !routine.enabled || routine.task.trigger.kind !== "mcp_event") {
      await unsubscribeMcpTask(taskId);
      return;
    }
    if (mcpSubKey(routine) !== expectedKey) return;

    const now = deps.now();
    if (routine.task.expiresAt !== undefined && now >= routine.task.expiresAt) {
      await unsubscribeMcpTask(taskId);
      await deps.completeTask?.(taskId, "expired").catch((error: unknown) => deps.onError?.(error));
      deps.changed?.(taskId);
      return;
    }

    const trigger = routine.task.trigger;
    const nextCursor = envelope.cursor;
    const safeEventId = envelope.id.slice(0, 160);

    // Optional zero-token codemode filter script receiving `input.event`.
    if (trigger.code !== undefined) {
      if (!deps.runCodemode) return;
      let outcome: ScheduledCodemodeOutcome;
      try {
        outcome = await deps.runCodemode({
          task: routine.task,
          code: trigger.code,
          ...(trigger.args !== undefined ? { args: trigger.args } : {}),
          state: routine.codemodeState,
          runs: routine.codemodeRuns ?? 0,
          event: {
            id: envelope.id,
            method: envelope.method,
            timestamp: envelope.timestamp,
            data: envelope.data,
          },
          signal,
        });
      } catch (error) {
        if (stopped || signal.aborted) return;
        outcome = {
          ok: false,
          error: errorText(error),
          logs: [],
          toolCalls: [],
          durationMs: 0,
        };
      }

      if (stopped || signal.aborted || !deps.isActive()) return;

      if (!outcome.ok && outcome.unavailable) {
        return;
      }

      if (!outcome.ok) {
        const failure = await recordCodemodeFailure(
          taskId,
          routine.updatedAt,
          now,
          undefined,
          outcome.error,
          outcome.logs,
        );
        if (!failure) return;
        if (failure.paused) {
          await unsubscribeMcpTask(taskId);
          await deps
            .paused(failure.task ?? routine.task, outcome.error, true)
            .catch((error: unknown) => deps.onError?.(error));
        }
        deps.changed?.(taskId);
        return;
      }

      if (!outcome.woke) {
        // 0-token quiet filter: commit cursor, state, run count, logs, and optional `done`.
        const mutated = await deps.store.mutate(taskId, taskId, (fresh) => {
          if (!fresh.enabled || fresh.updatedAt !== routine.updatedAt) return { result: undefined };
          const {
            lastError: _err,
            unsettledFailure: _unsettled,
            ...rest
          } = fresh.watch ?? {
            failures: 0,
          };
          return {
            next: {
              ...fresh,
              watch: { ...rest, failures: 0, lastResult: "no_change" as const, lastCheckAt: now },
            },
            result: true,
          };
        });
        if (!mutated || stopped || signal.aborted) return;
        const committed = await deps.store.commitCodemodeState(taskId, {
          ...(outcome.hasState ? { hasState: true, state: outcome.state } : { hasState: false }),
          incrementRuns: true,
          lastLogs: outcome.logs,
          ...(nextCursor !== undefined ? { eventCursor: nextCursor } : {}),
          expectedRevision: routine.updatedAt,
        });
        if (committed && outcome.done) {
          await unsubscribeMcpTask(taskId);
          await deps
            .completeTask?.(taskId, "done")
            .catch((error: unknown) => deps.onError?.(error));
        }
        deps.changed?.(taskId);
        return;
      }

      // Filter requested wake: deliver first, commit cursor/state/done ONLY on success.
      const payload = formatCodemodeWakePayload(outcome);
      const delivery = await deliverTransactionalWake(
        taskId,
        safeEventId,
        payload,
        signal,
        routine.updatedAt,
      );
      if (stopped || signal.aborted || !delivery.delivered) return;

      const mutated = await deps.store.mutate(taskId, taskId, (fresh) => {
        if (!fresh.enabled || fresh.updatedAt !== routine.updatedAt) return { result: undefined };
        const {
          lastError: _err,
          unsettledFailure: _unsettled,
          ...rest
        } = fresh.watch ?? {
          failures: 0,
        };
        return {
          next: {
            ...fresh,
            watch: {
              ...rest,
              failures: 0,
              lastResult: "changed" as const,
              lastCheckAt: now,
              sameSince: now,
            },
          },
          result: true,
        };
      });
      if (!mutated || stopped || signal.aborted) return;
      const committed = await deps.store.commitCodemodeState(taskId, {
        ...(outcome.hasState ? { hasState: true, state: outcome.state } : { hasState: false }),
        incrementRuns: true,
        lastLogs: outcome.logs,
        ...(nextCursor !== undefined ? { eventCursor: nextCursor } : {}),
        expectedRevision: routine.updatedAt,
      });
      if (committed && outcome.done) {
        await unsubscribeMcpTask(taskId);
        await deps.completeTask?.(taskId, "done").catch((error: unknown) => deps.onError?.(error));
      }
      deps.changed?.(taskId);
      return;
    }

    // No codemode filter: deliver bounded event payload directly, commit cursor ONLY on success.
    const payload = formatMcpEventPayload(envelope);
    const delivery = await deliverTransactionalWake(
      taskId,
      safeEventId,
      payload,
      signal,
      routine.updatedAt,
    );
    if (stopped || signal.aborted || !delivery.delivered) return;
    if (nextCursor !== undefined) {
      await deps.store.commitCodemodeState(taskId, {
        hasState: false,
        eventCursor: nextCursor,
        expectedRevision: routine.updatedAt,
      });
    }
    deps.changed?.(taskId);
  }

  function enqueueMcpEvent(
    taskId: string,
    expectedKey: string,
    envelope: McpPushEventEnvelope,
  ): void {
    const entry = mcpSubscriptions.get(taskId);
    if (!entry || entry.key !== expectedKey || entry.abort.signal.aborted || stopped) return;
    // Backpressure: coalesce repeated notifications for the same resourceUri and cap queue length.
    if (envelope.resourceUri) {
      const existingIndex = entry.pending.findIndex(
        (item) => item.resourceUri === envelope.resourceUri && item.method === envelope.method,
      );
      if (existingIndex !== -1) {
        entry.pending[existingIndex] = envelope;
      } else {
        if (entry.pending.length >= MAX_MCP_PENDING_EVENTS) entry.pending.shift();
        entry.pending.push(envelope);
      }
    } else {
      if (entry.pending.length >= MAX_MCP_PENDING_EVENTS) entry.pending.shift();
      entry.pending.push(envelope);
    }
    if (entry.draining) return;
    entry.draining = true;
    const work = (async () => {
      try {
        while (!stopped && !entry.abort.signal.aborted && mcpSubscriptions.get(taskId) === entry) {
          const nextEnvelope = entry.pending.shift();
          if (!nextEnvelope) break;
          await handleMcpEvent(taskId, expectedKey, nextEnvelope, entry.abort.signal).catch(
            (error: unknown) => deps.onError?.(error),
          );
        }
      } finally {
        entry.draining = false;
      }
    })();
    mcpEventWork.add(work);
    void work.finally(() => {
      mcpEventWork.delete(work);
    });
  }

  async function reconcileMcpEventSubscriptionsOnce(epoch: number): Promise<void> {
    if (!mcpLive(epoch) || !deps.isActive() || !deps.subscribeMcpEvent) {
      await mapWithConcurrency(
        [...mcpSubscriptions.keys()],
        MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY,
        (taskId) => unsubscribeMcpTask(taskId),
      );
      return;
    }
    const active = await deps.store.listActiveMcpEvents();
    if (!mcpLive(epoch)) return;
    const wanted = new Map<string, TaskTriggerRoutine>();
    const expired: TaskTriggerRoutine[] = [];
    const now = deps.now();
    for (const routine of active) {
      if (routine.task.expiresAt !== undefined && now >= routine.task.expiresAt) {
        expired.push(routine);
        continue;
      }
      wanted.set(routine.id, routine);
    }
    if (expired.length > 0) {
      await mapWithConcurrency(
        expired,
        MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY,
        async (routine) => {
          await unsubscribeMcpTask(routine.id);
          await deps
            .completeTask?.(routine.id, "expired")
            .catch((error: unknown) => deps.onError?.(error));
          deps.changed?.(routine.id);
        },
        { shouldStop: () => !mcpLive(epoch) },
      );
    }
    if (!mcpLive(epoch)) return;

    const staleTaskIds: string[] = [];
    for (const [taskId, existing] of mcpSubscriptions.entries()) {
      const target = wanted.get(taskId);
      if (!target || mcpSubKey(target) !== existing.key) {
        staleTaskIds.push(taskId);
      }
    }
    if (staleTaskIds.length > 0) {
      await mapWithConcurrency(
        staleTaskIds,
        MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY,
        (taskId) => unsubscribeMcpTask(taskId),
        { shouldStop: () => !mcpLive(epoch) },
      );
    }
    if (!mcpLive(epoch)) return;

    const toSubscribe: Array<{ taskId: string; routine: TaskTriggerRoutine; key: string }> = [];
    for (const [taskId, routine] of wanted) {
      const key = mcpSubKey(routine);
      if (mcpSubscriptions.get(taskId)?.key === key) continue;
      if (routine.task.trigger.kind !== "mcp_event") continue;
      toSubscribe.push({ taskId, routine, key });
    }
    const subscribeMcpEvent = deps.subscribeMcpEvent;
    await mapWithConcurrency(
      toSubscribe,
      MCP_SUBSCRIPTION_RECONCILE_CONCURRENCY,
      async ({ taskId, routine, key }) => {
        if (!mcpLive(epoch)) return;
        if (mcpSubscriptions.get(taskId)?.key === key) return;
        if (routine.task.trigger.kind !== "mcp_event") return;
        const abort = new AbortController();
        const entry: ActiveMcpSubscription = {
          key,
          abort,
          pending: [],
          draining: false,
        };
        mcpSubscriptions.set(taskId, entry);
        try {
          const subscription = await subscribeMcpEvent({
            task: routine.task,
            trigger: routine.task.trigger,
            cursor: routine.eventCursor ?? null,
            signal: abort.signal,
            onEvent: (envelope) => enqueueMcpEvent(taskId, key, envelope),
            onClosed: () => {
              if (mcpSubscriptions.get(taskId) === entry) {
                entry.expiryTimer?.cancel();
                mcpSubscriptions.delete(taskId);
              }
            },
          });
          if (!mcpLive(epoch) || abort.signal.aborted || mcpSubscriptions.get(taskId) !== entry) {
            await subscription?.unsubscribe().catch(() => undefined);
            if (mcpSubscriptions.get(taskId) === entry) mcpSubscriptions.delete(taskId);
            return;
          }
          if (!subscription) {
            mcpSubscriptions.delete(taskId);
            return;
          }
          entry.subscription = subscription;
          if (routine.task.expiresAt !== undefined) {
            armMcpExpiryTimer(taskId, entry, routine.task.expiresAt);
          }
        } catch (error) {
          if (mcpSubscriptions.get(taskId) === entry) mcpSubscriptions.delete(taskId);
          if (mcpLive(epoch) && !abort.signal.aborted) {
            deps.onError?.(error);
          }
        }
      },
      { shouldStop: () => !mcpLive(epoch) },
    );
  }

  function reconcileMcpEventSubscriptions(): Promise<void> {
    const epoch = mcpGeneration;
    const next = mcpReconciling
      .catch(() => undefined)
      .then(() => reconcileMcpEventSubscriptionsOnce(epoch));
    mcpReconciling = next;
    return next;
  }

  return {
    webhook,
    /** Arms every enabled watch, codemode watch, and MCP event subscription, and replays accepted events after a restart. */
    async start(): Promise<void> {
      stopped = false;
      dispatcher.resume();
      watches.resume();
      await this.rearm();
      if (!deps.needsSource) return;
      for (const routine of await deps.store.all()) {
        if (
          !routine.task.enabled ||
          routine.task.trigger.kind !== "connector" ||
          routine.connectorSource
        )
          continue;
        await deps.needsSource(routine.task).catch((error: unknown) => deps.onError?.(error));
      }
    },
    /** Re-read the tasks: watch what's new, stop watching what's gone. */
    async rearm(): Promise<void> {
      if (stopped) return;
      await watches.rearm();
      await dispatcher.rearm(deps.store.all());
      await rearmCodemodeWatches();
      await reconcileMcpEventSubscriptions();
    },
    /** A save after Find sources: bind the task's exact source and check it right away. */
    async bindConnectorSource(taskId: string, source: TaskConnectorSource): Promise<boolean> {
      const bound = await deps.store.setConnectorSource(taskId, source);
      await this.rearm();
      return bound;
    },
    stop(): void {
      stopped = true;
      codemodeGeneration += 1;
      mcpGeneration += 1;
      for (const state of logBroadcasts.values()) state.pending?.cancel();
      logBroadcasts.clear();
      for (const flight of codemodeInFlight.values()) flight.abort.abort();
      for (const entry of codemodeTimers.values()) entry.timer.cancel();
      codemodeTimers.clear();
      for (const entry of mcpSubscriptions.values()) {
        entry.abort.abort();
        void entry.subscription?.unsubscribe().catch((error: unknown) => deps.onError?.(error));
      }
      mcpSubscriptions.clear();
      watches.dispose();
      dispatcher.dispose();
    },
    /** One check now (tests and the timer). */
    async checkNow(taskId: string): Promise<BotWatchOutcome> {
      const [routine] = await deps.store.list(taskId);
      if (
        routine?.task.trigger.kind === "watch" &&
        routine.task.trigger.source.type === "codemode"
      ) {
        return checkCodemodeWatchNow(taskId);
      }
      return watches.checkNow(taskId, taskId);
    },
    async idle(): Promise<void> {
      await watches.idle();
      await dispatcher.idle();
      await codemodeRearming.catch(() => undefined);
      await mcpReconciling.catch(() => undefined);
      while (codemodeWork.size > 0 || mcpEventWork.size > 0) {
        await Promise.allSettled([...codemodeWork, ...mcpEventWork]);
      }
    },
  };
}
