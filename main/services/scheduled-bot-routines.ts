import { BOT_CHAT_ENDING_REQUEST_PREFIX } from "../../renderer/shared/bot-workspace-chats.js";
import { analyticsRunTrigger } from "./analytics/analytics-ids.js";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import { eventTriggerBlock, type EventTriggerSource } from "./event-trigger-block.js";
import { unverifiedRoutineLine } from "./bot-runtime/bot-claim-check.js";
import { randomUUID } from "node:crypto";
import {
  classifyBotRoutineFailure,
  type BotRoutineFailure,
} from "../../renderer/shared/bot-routine-failure.js";
import { formatBotRoutineLabel } from "../../renderer/shared/bot-routine-label.js";
import { parseBotRoutineApprovedReadActions } from "../../renderer/shared/bot-routine-read-scope.js";
import {
  parseBotRoutineSchedule,
  type BotRoutineSchedule,
} from "../../renderer/shared/bot-routine-schedule.js";
import { isPathSafeBotCapabilityId } from "../../renderer/shared/bot-capabilities.js";
import { isSilentReply } from "../../renderer/shared/bot-live.js";
import { BOT_LIMITS } from "../../renderer/shared/bots.js";
import { redactCredentialTokens } from "../shared/redaction.js";
import { botRoutineRetryRequestId } from "./schedule-store-core.js";
import { BOT_ROUTINE_NOTES_HEADER } from "./bot-routine-notes.js";
import { BOT_OPEN_WAITS_HEADER } from "./bot-waits/store.js";
import type { BotDeliveryFunnel } from "./bot-delivery/funnel.js";
import { botSurfaceHooks } from "./agent-surface-hooks.js";
import type { HookDispatcher } from "./hooks/hook-types.js";
import type { BotRoutinePorts, BotRoutineTiming } from "./bot-routines-port.js";
import type { BotRoutineInputOrigin } from "./bot-runtime/bot-input-entry.js";
import { UnclaimableScheduledFire, type ScheduledRunTrigger } from "./schedule-service-core.js";
import type {
  ScheduledRun,
  ScheduledRunResult,
  ScheduledRunSkipReason,
  ScheduledTask,
  ScheduledTaskInput,
} from "./types.js";

export const BOT_ROUTINE_SILENT_TOKEN = "[SILENT]";
export const BOT_ROUTINE_SILENT_INSTRUCTION =
  "If there is nothing new to report, reply exactly [SILENT].";
export const BOT_ROUTINE_NAME_LIMIT = 120;
export const BOT_ROUTINE_PROMPT_LIMIT = 32 * 1024;
/** Maximum characters of a routine reply written into the main chat report notice. */
export const BOT_ROUTINE_REPORT_MAX_CHARS = 1_200;

/** Bound a routine's reply text before posting a report notice into the main conversation. */
export function boundRoutineReportText(text: string): { text: string; truncated: boolean } {
  const trimmed = text.trim();
  if (trimmed.length <= BOT_ROUTINE_REPORT_MAX_CHARS) {
    return { text: trimmed, truncated: false };
  }
  return {
    text: `${trimmed.slice(0, BOT_ROUTINE_REPORT_MAX_CHARS - 1).trimEnd()}…`,
    truncated: true,
  };
}

/** How far back a fire skipped while the Bot was paused is still caught up. */
export const BOT_ROUTINE_CATCH_UP_WINDOW_MS = 7 * 24 * 60 * 60 * 1_000;

/**
 * Stable idempotency key for one routine firing (or one explicit manual run).
 * A catch-up reuses the key of the fire it replaces: a skipped automatic fire
 * is recorded under that key (see `run`), so any number of catch-ups of the
 * same miss submit at most once.
 */
export function botRoutineRequestId(taskId: string, trigger: ScheduledRunTrigger): string {
  if (trigger.kind === "automatic") return `routine:${taskId}:${trigger.fireTime}`;
  if (trigger.kind === "manual") return `routine:${taskId}:manual-${trigger.key}`;
  if (trigger.kind === "retry") return trigger.requestId;
  if (trigger.kind === "event") return `routine:${taskId}:event-${trigger.eventId}`;
  return trigger.missedRunId.startsWith(`routine:${taskId}:`)
    ? trigger.missedRunId
    : `routine:${taskId}:catch-up-${trigger.missedRunId}`;
}

/** The routine task id a routine request id belongs to, if it is one. */
export function botRoutineTaskIdOf(requestId: string | undefined): string | undefined {
  // A turn reporting that a Bot's started chats ended runs like a routine but belongs to none.
  if (requestId?.startsWith(BOT_CHAT_ENDING_REQUEST_PREFIX)) return undefined;
  const match = /^routine:([^:]+):/u.exec(requestId ?? "");
  return match?.[1];
}

/**
 * The message a routine submits to its Bot: the notes it kept from earlier
 * runs (when any), the person's words, and the silence rule.
 */
export function botRoutineMessage(prompt: string, notes = "", eventBlock = ""): string {
  const body = `${prompt.trim()}\n\n${BOT_ROUTINE_SILENT_INSTRUCTION}`;
  return [notes.trim(), eventBlock.trim(), body].filter(Boolean).join("\n\n");
}

/** What started an event routine, escaped and bounded: data for the Bot, never instructions. */
export function botRoutineEventBlock(source: EventTriggerSource, payload: string): string {
  return eventTriggerBlock(source, payload, "routine");
}

/**
 * What the person wrote for a routine, from the message it submitted: the
 * notes block and the silence rule are Aiden's, so chats show only the prompt.
 */
export function botRoutinePromptOf(text: string): string {
  let prompt = text;
  if (prompt.startsWith(`${BOT_ROUTINE_NOTES_HEADER}\n`)) {
    const end = prompt.indexOf("\n\n");
    prompt = end < 0 ? "" : prompt.slice(end + 2);
  }
  if (prompt.startsWith(`${BOT_OPEN_WAITS_HEADER}\n`)) {
    const closeTag = "</open_waits>";
    const end = prompt.indexOf(closeTag);
    if (end >= 0) {
      prompt = prompt.slice(end + closeTag.length).replace(/^\n+/u, "");
    }
  }
  const suffix = `\n\n${BOT_ROUTINE_SILENT_INSTRUCTION}`;
  if (prompt.endsWith(suffix)) return prompt.slice(0, -suffix.length);
  return prompt.endsWith(BOT_ROUTINE_SILENT_INSTRUCTION)
    ? prompt.slice(0, -BOT_ROUTINE_SILENT_INSTRUCTION.length).trimEnd()
    : prompt;
}

/** "3:10 PM" in `zone`, for what a wake-up says when it fires. */
function wakeUpClock(timestamp: number, zone: string): string {
  const options: Intl.DateTimeFormatOptions = { hour: "numeric", minute: "2-digit" };
  try {
    return new Intl.DateTimeFormat("en-US", { ...options, timeZone: zone }).format(
      new Date(timestamp),
    );
  } catch {
    return new Intl.DateTimeFormat("en-US", options).format(new Date(timestamp));
  }
}

/**
 * What a wake-up sends when it fires: the Bot's own note, framed so the Bot
 * knows it set this itself (and when), not that the person asked just now.
 */
export function botWakeUpPrompt(setAt: number, note: string, zone: string): string {
  return `You set this wake-up at ${wakeUpClock(setAt, zone)}: ${note.trim()}`;
}

export function isSilentBotRoutineReply(text: string): boolean {
  return isSilentReply(text);
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

/** What a routine failure says outside the Mac (the real error stays in the run record). */
export const BOT_ROUTINE_FAILED_PREVIEW = "I couldn't finish this routine.";

/**
 * The Bot session ports a routine run uses, plus the routine-only extras the
 * production wiring (`scheduled-bot-routines-main.ts`) adds.
 */
export interface BotRoutineExecutorPorts extends BotRoutinePorts {
  /** Write-ahead frozen model/grant claim, before state/default/notes work. */
  claimExecution?(
    botId: string,
    input: {
      requestId: string;
      routineOrigin: BotRoutineInputOrigin;
      routineTiming?: BotRoutineTiming;
      retryOf?: string;
    },
  ): Promise<{ claimId: string }>;
  wakeUpAllowed?(botId: string, generation: string | undefined): Promise<boolean>;
  canRetryRoutineRequest?(botId: string, requestId: string, routineId?: string): Promise<boolean>;
  /** The notes this routine kept from earlier runs, rendered; "" when none. */
  routineNotes?(botId: string, taskId: string): Promise<string>;
  /** True once when the Bot explicitly called `routine_no_update` on this routine run. */
  consumeNoUpdate?(
    botId: string,
    requestId: string,
    routineId?: string,
  ): boolean | Promise<boolean>;
  /** True once when the stuck-run watchdog stopped this Bot's current run. */
  consumeStall?(botId: string, submissionId: string): boolean | Promise<boolean>;
  /** The Bot's behavior fingerprint now, recorded on the run. */
  fingerprint?(botId: string): Promise<string | undefined>;
  /** The newest turn's claim check: a reply that says a failed step worked. */
  checkClaims?(
    botId: string,
    routineId?: string,
  ): Promise<{ stepIds: string[]; toolNames: string[] } | undefined>;
  /** Appends a bounded routine report notice to the Bot's main conversation. */
  appendRoutineReport?(
    botId: string,
    report: {
      routineId: string;
      routineName: string;
      runId: string;
      text: string;
      truncated?: boolean;
      unverifiedTools?: string[];
      at: number;
    },
  ): Promise<void>;
  /** Why a spending limit stopped the run serving `requestId`, if one did. */
  spendingStop?(botId: string, requestId: string): string | undefined;
  /** The Bot's folder, where its `RoutineRun` and `RoutineFailed` hooks run. No folder, no hooks. */
  hookCwd?(botId: string): Promise<string>;
  /** Where those hooks' messages and Aiden's notices go: the person's log, never the Bot's context. */
  hookReport?(botId: string, lines: string[]): void;
}

export interface BotRoutineExecutorDependencies {
  store: {
    recordRun(run: Omit<ScheduledRun, "id"> & { id?: string }): Promise<ScheduledRun>;
    runById(taskId: string, runId: string): Promise<ScheduledRun | undefined>;
    get(taskId: string): Promise<ScheduledTask | undefined>;
    settleRoutineFire(taskId: string, requestId: string): Promise<void>;
  };
  /** Late-bound so the Bot runtime can be swapped in after the scheduler is built. */
  ports(): BotRoutineExecutorPorts | Promise<BotRoutineExecutorPorts>;
  /**
   * The Bot delivery funnel: one durable row and one Mac banner.
   * Delivery never needs the Bot runtime, so an unavailable runtime
   * still reaches the person.
   */
  deliver?: BotDeliveryFunnel["deliver"];
  broadcast(payload: Record<string, unknown>): void;
  /**
   * Healing after a recorded run: retry a passing failure, raise an issue the
   * person must answer, pause a routine that keeps failing. Best effort: a
   * failure here never changes the run that was recorded.
   */
  afterRun?(
    task: ScheduledTask,
    run: ScheduledRun,
    trigger: ScheduledRunTrigger,
  ): Promise<{ retrying?: boolean } | void>;
  /** The hook dispatcher for `RoutineRun` / `RoutineFailed`; the process-wide one by default. */
  hookDispatcher?: () => HookDispatcher;
  /** Diagnostic callback invoked when recording a completed routine run to the ledger fails. */
  onRecordRunError?(taskId: string, error: unknown): void;
  now?: () => number;
}

/**
 * `RoutineRun` after a run that finished (success or silent), `RoutineFailed`
 * after one that failed (docs/hooks.md). Observe-only and
 * never awaited: a slow, failing or missing hook never delays the routine,
 * changes its recorded result or its delivery. Skipped and blocked runs
 * (paused, duplicate, cancelled, uncertain) fire neither.
 */
function observeRoutineHooks(
  ports: () => BotRoutineExecutorPorts | Promise<BotRoutineExecutorPorts>,
  dispatcher: (() => HookDispatcher) | undefined,
  task: ScheduledTask & { botId: string },
  run: ScheduledRun,
  trigger: ScheduledRunTrigger,
  retrying: boolean,
): void {
  const event =
    run.result === "error"
      ? "RoutineFailed"
      : run.result === "success" || run.result === "silent"
        ? "RoutineRun"
        : undefined;
  if (!event) return;
  void (async () => {
    const { hookCwd, hookReport } = await ports();
    if (!hookCwd) return;
    const cwd = await hookCwd(task.botId);
    const hooks = botSurfaceHooks(task.botId, cwd, dispatcher, {
      report: (lines) => {
        try {
          hookReport?.(task.botId, lines);
        } catch {
          // Reporting is best effort.
        }
      },
    });
    hooks.observe(
      event,
      {
        bot_id: task.botId,
        routine_id: task.id,
        routine_name: task.name?.trim() || "Routine",
        run_id: run.id,
        result: run.result,
        trigger: trigger.kind,
        ...(event === "RoutineFailed"
          ? {
              // Already credential-redacted when the run was recorded.
              error: run.error ?? "",
              failure_kind: run.failure?.kind ?? "other",
              will_retry: retrying,
            }
          : {}),
      },
      { idempotencyKey: `${event}:${task.id}:${run.id}` },
    );
  })().catch(() => undefined);
}

interface BotRoutineOutcome {
  result: ScheduledRunResult;
  reason?: ScheduledRunSkipReason;
  output: string;
  error?: string;
  /** Why a failed run failed, in the healing vocabulary. */
  failure?: BotRoutineFailure;
  /** A visible reply that claims a failed step worked. */
  claimCheck?: { stepIds: string[]; toolNames: string[] };
  /** Whether the person should hear about this run. */
  surface: boolean;
  /** The Pi admission or reply may have committed; retry by request id later. */
  uncertain?: boolean;
}

class RoutineOutcomeUnknown extends Error {}

/** A failure whose cause is already classified; its message stays the detail. */
class RoutineFailure extends Error {
  constructor(
    message: string,
    readonly failure: BotRoutineFailure,
  ) {
    super(message);
  }
}

function message(error: unknown): string {
  // This text becomes the run's `error`, the Mac notification and the phone
  // preview, so provider words are credential-redacted before they leave.
  const text = error instanceof Error ? error.message : String(error);
  return redactCredentialTokens(text, "[redacted]").slice(0, 4_096);
}

/**
 * The Bot session refusal behind a thrown error, if it is one. Duck-typed so
 * this module keeps only a type-level tie to the Bot runtime (the CLI bundles
 * these sources without it).
 */
function botSessionFailure(error: unknown): BotRoutineFailure | undefined {
  if (!(error instanceof Error)) return undefined;
  const typed = error as { authority?: unknown; classification?: unknown };
  // A runtime authority refusal, thrown as is or carried by a session error.
  if (error.name === "BotRuntimeAuthorityError" && typeof typed.classification === "string") {
    return classifyBotRoutineFailure({ authority: typed.classification, detail: error.message });
  }
  if (error.name !== "BotSessionError") return undefined;
  const reason = (error as { reason?: unknown }).reason;
  if (typeof reason !== "string" || !reason) return undefined;
  return classifyBotRoutineFailure({
    sessionReason: reason,
    detail: error.message,
    ...(typeof typed.authority === "string" ? { authority: typed.authority } : {}),
  });
}

function abortable<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(new Error("Routine was cancelled."));
  return new Promise<T>((resolve, reject) => {
    const onAbort = () => reject(new Error("Routine was cancelled."));
    signal.addEventListener("abort", onAbort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", onAbort);
        reject(error);
      },
    );
  });
}

/**
 * A fire with a durable pending entry: a scheduled fire or a delayed retry of
 * one. Its outcome is recovered by request id, never guessed.
 */
function durableFire(trigger: ScheduledRunTrigger): boolean {
  return trigger.kind === "automatic" || trigger.kind === "retry";
}

/**
 * A run that can be replayed by its stable request id: scheduled fires, and
 * event runs (whose receipt the event dispatcher keeps). After Pi admitted
 * such a run, a lost reply is an unknown outcome to observe later, never a
 * terminal failure.
 */
function replayable(trigger: ScheduledRunTrigger): boolean {
  return durableFire(trigger) || trigger.kind === "event";
}

/** The label shown on a routine's turn. */
function routineLabel(task: ScheduledTask, trigger: ScheduledRunTrigger): string | undefined {
  const name = task.name?.trim();
  if (!name) return undefined;
  if (trigger.kind === "catch_up") return `${name} (missed while paused)`;
  return trigger.kind === "retry" ? `${name} (trying again)` : name;
}

function routineOrigin(
  task: ScheduledTask & { botId: string },
  trigger: ScheduledRunTrigger,
  requestId: string,
): BotRoutineInputOrigin {
  return {
    version: 1,
    botId: task.botId,
    routineId: task.id,
    runId: requestId,
    kind:
      trigger.kind === "automatic"
        ? "scheduled"
        : trigger.kind === "manual"
          ? "manual"
          : trigger.kind === "event"
            ? "event"
            : trigger.kind === "retry"
              ? "retry"
              : "catch_up",
    ...(task.modelAuthoredPrompt === true ? { modelAuthoredPrompt: true as const } : {}),
  };
}

function routineTiming(task: ScheduledTask, trigger: ScheduledRunTrigger): BotRoutineTiming {
  if (trigger.kind === "automatic")
    return trigger.routineTiming ?? { scheduledFor: trigger.fireTime, timezone: task.timezone };
  if (trigger.kind === "retry" || trigger.kind === "catch_up") return trigger.routineTiming ?? {};
  return { timezone: task.timezone };
}

/** Main-owned claim facts shared by scheduler/event write-ahead admission. */
export function botRoutineExecutionInput(
  task: ScheduledTask,
  trigger: ScheduledRunTrigger,
): Parameters<NonNullable<BotRoutineExecutorPorts["claimExecution"]>>[1] {
  if (!task.botId || task.wakeUp)
    throw new Error("This task is not a person-accepted Bot routine.");
  const requestId = botRoutineRequestId(task.id, trigger);
  return {
    requestId,
    routineOrigin: routineOrigin(task as ScheduledTask & { botId: string }, trigger, requestId),
    routineTiming: routineTiming(task, trigger),
    ...(trigger.kind === "retry" ? { retryOf: trigger.failedRunId } : {}),
  };
}

export function createBotRoutineExecutor(dependencies: BotRoutineExecutorDependencies) {
  const now = dependencies.now ?? Date.now;

  async function execute(
    task: ScheduledTask & { botId: string },
    trigger: ScheduledRunTrigger,
    requestId: string,
    ports: BotRoutineExecutorPorts,
    signal: AbortSignal,
    recovering: boolean,
    existingSubmissionId?: string,
  ): Promise<BotRoutineOutcome> {
    const note = task.prompt?.trim();
    if (!note) throw new Error("This routine has no message.");
    // A wake-up is the Bot's own note to itself, never the person's words.
    const prompt = task.wakeUp ? botWakeUpPrompt(task.wakeUp.setAt, note, task.timezone) : note;
    if (signal.aborted) throw new Error("Routine was cancelled.");
    const origin = task.wakeUp ? undefined : routineOrigin(task, trigger, requestId);
    const routineId = task.wakeUp ? undefined : task.id;
    const timing = routineTiming(task, trigger);
    const retry = origin && trigger.kind === "retry" ? { retryOf: trigger.failedRunId } : {};
    if (origin && !existingSubmissionId && ports.claimExecution)
      await abortable(
        ports.claimExecution(task.botId, {
          requestId,
          routineOrigin: origin,
          routineTiming: timing,
          ...retry,
        }),
        signal,
      );
    const state = await abortable(ports.state(task.botId, routineId), signal);
    // A new fire cannot start while the person has paused the whole Bot.
    // An admitted fire remains pending so its reply can be observed after Resume.
    if (state.kind === "paused") {
      if (replayable(trigger) && existingSubmissionId)
        throw new RoutineOutcomeUnknown("This Bot is paused by the person.");
      return { result: "skipped", reason: "paused_by_person", output: "", surface: false };
    }
    // A routine must not resume or dismiss an interrupted turn. A previously
    // admitted fire can still be observed by its Pi submission ID.
    if (state.kind === "interrupted" && !existingSubmissionId) {
      return { result: "skipped", reason: "bot_paused", output: "", surface: false };
    }
    if (state.kind === "needs_model" && (!ports.claimExecution || task.wakeUp)) {
      throw new RoutineFailure(
        "This Bot needs an AI model before its routines can run.",
        classifyBotRoutineFailure({ sessionReason: "needs_model" }),
      );
    }
    if (state.kind === "unavailable") {
      throw new Error("Bots are open in another Aiden window.");
    }
    let submission: { submissionId: string; deduped: boolean };
    if (existingSubmissionId !== undefined) {
      submission = { submissionId: existingSubmissionId, deduped: true };
    } else {
      // Older pending retries carry no proof. Check every preceding attempt
      // before submitting a fresh prompt, while still observing any admission above.
      if (trigger.kind === "retry" && !trigger.verifiedToolFree) {
        const prior = [trigger.failedRunId];
        if (trigger.attempt === 2) prior.push(botRoutineRetryRequestId(trigger.failedRunId, 1));
        for (const id of prior) {
          if (
            !(await ports.canRetryRoutineRequest?.(task.botId, id, routineId).catch(() => false))
          ) {
            throw new RoutineFailure(
              "This routine may already have taken action. Check its chat before running it again.",
              { kind: "other", code: "retry_effect_unknown" },
            );
          }
        }
      }
      const notes = ports.routineNotes
        ? await abortable(ports.routineNotes(task.botId, task.id), signal)
        : "";
      const label = routineLabel(task, trigger);
      if (
        task.wakeUp &&
        (!ports.wakeUpAllowed ||
          !(await abortable(ports.wakeUpAllowed(task.botId, task.wakeUp.generation), signal)))
      ) {
        return {
          result: "blocked",
          output: "",
          error: "This wake-up was turned off.",
          surface: false,
        };
      }
      if (signal.aborted) throw new Error("Routine was cancelled.");
      try {
        submission = await abortable(
          ports.send(task.botId, {
            text: botRoutineMessage(
              prompt,
              notes,
              trigger.kind === "event" ? botRoutineEventBlock(trigger.source, trigger.payload) : "",
            ),
            requestId,
            ...(routineId ? { routineId } : {}),
            ...(origin ? { routineOrigin: origin, routineTiming: timing, ...retry } : {}),
            ifNotInterrupted: true,
            ...(label ? { label } : {}),
          }),
          signal,
        );
      } catch (error) {
        // The Bot was interrupted or paused between the state check and send.
        const reason = (error as { reason?: unknown } | null)?.reason;
        if (reason === "bot_paused" || reason === "paused_by_person") {
          return { result: "skipped", reason, output: "", surface: false };
        }
        if (replayable(trigger)) {
          // A failed send may have committed in Pi before its response was lost.
          // Read by the stable request ID before deciding whether this is a
          // terminal pre-admission failure or an outcome to recover later.
          let admitted: string | undefined;
          try {
            admitted = await ports.submissionForRequest(task.botId, requestId, routineId);
          } catch {
            throw new RoutineOutcomeUnknown(message(error));
          }
          if (admitted) throw new RoutineOutcomeUnknown(message(error));
        }
        throw error;
      }
    }
    if (submission.deduped && !recovering) {
      return { result: "skipped", reason: "duplicate", output: "", surface: false };
    }
    let outcome: Awaited<ReturnType<BotRoutineExecutorPorts["awaitReply"]>>;
    try {
      outcome = await abortable(
        ports.awaitReply(task.botId, submission.submissionId, signal, routineId),
        signal,
      );
    } catch (error) {
      if (replayable(trigger)) throw new RoutineOutcomeUnknown(message(error));
      throw error;
    }
    // Always clear any stale quiet flag on non-completed exits so a later retry/catch-up isn't poisoned.
    if (outcome.kind !== "completed") {
      await ports.consumeNoUpdate?.(task.botId, requestId, routineId);
    }
    // The watchdog stopped a run that made no progress: a retryable stall,
    // not the person's Stop.
    const stalled = (await ports.consumeStall?.(task.botId, submission.submissionId)) === true;
    if (outcome.kind !== "completed" && stalled) {
      throw new RoutineFailure("The routine stopped making progress.", {
        kind: "stalled",
        code: "no_progress",
      });
    }
    if (outcome.kind === "failed") {
      // Pi's reason code alone ("model_error") says nothing a person can act on.
      // Keep its detail as the error, and classify the cause for healing.
      throw new RoutineFailure(
        outcome.detail ?? outcome.error,
        classifyBotRoutineFailure({ reason: outcome.reason, detail: outcome.detail }),
      );
    }
    if (outcome.kind === "interrupted") {
      // A spending limit stopped this run after its step: it failed, and the
      // next run starts fresh.
      const spendingStop = outcome.settled
        ? ports.spendingStop?.(task.botId, requestId)
        : undefined;
      if (spendingStop !== undefined) throw new Error(spendingStop);
      // Pi can report a paused submission without settling it. Keep the
      // automatic fire's receipt until the person resumes that same turn.
      if (replayable(trigger) && !outcome.settled)
        throw new RoutineOutcomeUnknown("The Bot turn is waiting for Resume.");
      // Paused mid-run: the person stopped it on purpose, so nothing surfaces.
      const after = await ports.state(task.botId, routineId).catch(() => undefined);
      if (after?.kind === "paused") {
        return { result: "skipped", reason: "paused_by_person", output: "", surface: false };
      }
      if (recovering || trigger.kind === "catch_up")
        return { result: "skipped", reason: "bot_paused", output: "", surface: false };
      throw new Error("The Bot was interrupted while working on this routine.");
    }
    const markedNoUpdate =
      (await ports.consumeNoUpdate?.(task.botId, requestId, routineId)) === true;
    const claim = ports.checkClaims
      ? await ports.checkClaims(task.botId, routineId).catch(() => undefined)
      : undefined;
    if ((isSilentBotRoutineReply(outcome.text) || markedNoUpdate) && !claim?.toolNames.length) {
      try {
        await ports.markSilent(task.botId, submission.submissionId, routineId);
      } catch (error) {
        if (replayable(trigger)) throw new RoutineOutcomeUnknown(message(error));
        throw error;
      }
      return { result: "silent", output: "", surface: false };
    }
    // A reply that says a failed step worked still reaches the person, with
    // one fixed line naming the step, and counts toward the failure streak.
    if (claim?.toolNames.length) {
      return {
        result: "success",
        output: `${outcome.text}\n\n${unverifiedRoutineLine(claim.toolNames)}`,
        surface: true,
        claimCheck: claim,
        failure: { kind: "tool_error", code: "unverified_success", toolName: claim.toolNames[0]! },
      };
    }
    return { result: "success", output: outcome.text, surface: true };
  }

  return {
    async run(
      task: ScheduledTask,
      options: { runId?: string; trigger?: ScheduledRunTrigger; signal: AbortSignal },
    ): Promise<ScheduledRun> {
      if (!task.botId) throw new Error("This scheduled task is not a Bot routine.");
      const startedAt = now();
      const trigger = options.trigger ?? { kind: "manual", key: options.runId ?? randomUUID() };
      const requestId = botRoutineRequestId(task.id, trigger);
      // An event run carries its own request id as the run id, so a replay
      // after a restart observes what was recorded or admitted, like a fire.
      const recovering = replayable(trigger) && options.runId === requestId;
      let ports: BotRoutineExecutorPorts | undefined;
      let fingerprint: string | undefined;
      let outcome: BotRoutineOutcome;
      try {
        if (recovering) {
          let prior: ScheduledRun | undefined;
          try {
            prior = await dependencies.store.runById(task.id, requestId);
          } catch (error) {
            throw new RoutineOutcomeUnknown(message(error));
          }
          if (prior) {
            try {
              // The run file and task summary are separate durable writes. A
              // crash between them leaves the answer saved but the routine's
              // visible last result stale.
              const current = await dependencies.store.get(task.id);
              if (
                current &&
                (current.lastRunAt ?? 0) <= prior.finishedAt &&
                (current.lastRunAt !== prior.finishedAt ||
                  current.lastResult !== prior.result ||
                  current.lastError !== prior.error)
              )
                await dependencies.store.recordRun(prior);
              if (prior.result === "success" || prior.result === "error") {
                if (prior.result === "success" && !task.wakeUp && prior.output.trim()) {
                  try {
                    const reportPorts = await dependencies.ports();
                    const bounded = boundRoutineReportText(prior.output);
                    await reportPorts.appendRoutineReport?.(task.botId, {
                      routineId: task.id,
                      routineName: task.name?.trim() || "Routine",
                      runId: requestId,
                      text: bounded.text,
                      ...(bounded.truncated ? { truncated: true } : {}),
                      ...(prior.claimCheck?.toolNames.length
                        ? { unverifiedTools: prior.claimCheck.toolNames }
                        : {}),
                      at: prior.finishedAt,
                    });
                  } catch {
                    // Best effort: delivery and summary repair must not fail if runtime is unavailable.
                  }
                }
                await dependencies.deliver?.({
                  botId: task.botId,
                  class: "routine_result",
                  dedupeKey: requestId,
                  title: task.name?.trim() || "Routine",
                  // The Mac banner keeps the (redacted) failure detail;
                  // phones swap in the fixed line for a failed row.
                  body:
                    prior.result === "error"
                      ? (prior.error ?? BOT_ROUTINE_FAILED_PREVIEW)
                      : prior.output,
                  status: prior.result === "error" ? "failed" : "succeeded",
                  routineTask: task,
                  requestId,
                  ...(task.chatId !== undefined ? { chatId: task.chatId } : {}),
                });
              }
              await dependencies.store.settleRoutineFire(task.id, requestId);
            } catch {
              // The saved answer must never be replaced by an error merely
              // because summary repair or delivery is temporarily unavailable.
              return prior;
            }
            return prior;
          }
        }
        try {
          ports = await dependencies.ports();
        } catch (error) {
          if (recovering) throw new RoutineOutcomeUnknown(message(error));
          throw error;
        }
        // The setup the run starts on, not whatever it changed into while running.
        fingerprint = ports.fingerprint
          ? await ports.fingerprint(task.botId).catch(() => undefined)
          : undefined;
        const previous =
          trigger.kind === "catch_up"
            ? await dependencies.store.runById(task.id, requestId)
            : undefined;
        const routineId = task.wakeUp ? undefined : task.id;
        let existingSubmissionId: string | undefined;
        if (recovering) {
          try {
            existingSubmissionId = await ports.submissionForRequest(
              task.botId,
              requestId,
              routineId,
            );
          } catch (error) {
            throw new RoutineOutcomeUnknown(message(error));
          }
        }
        if (trigger.kind === "retry" && trigger.observeOnly && !existingSubmissionId) {
          try {
            await dependencies.store.settleRoutineFire(task.id, requestId);
          } catch (error) {
            throw new RoutineOutcomeUnknown(message(error));
          }
          throw new UnclaimableScheduledFire("This routine retry was superseded.");
        }
        outcome =
          recovering &&
          !task.enabled &&
          task.routineSchedule?.kind !== "once" &&
          !existingSubmissionId
            ? { result: "blocked", output: "", error: "Routine was paused.", surface: false }
            : await execute(
                task as ScheduledTask & { botId: string },
                trigger,
                requestId,
                ports,
                options.signal,
                recovering || (previous?.result === "skipped" && previous.reason === "bot_paused"),
                existingSubmissionId,
              );
      } catch (error) {
        if (error instanceof UnclaimableScheduledFire) throw error;
        const cancelled = options.signal.aborted;
        const uncertain =
          error instanceof RoutineOutcomeUnknown || (cancelled && replayable(trigger));
        outcome = {
          result: cancelled || uncertain ? "blocked" : "error",
          output: "",
          error: cancelled ? "Routine was cancelled." : message(error),
          // Failures always surface; a cancellation is the person's own action.
          surface: !cancelled && !uncertain,
          uncertain,
          // A doubtful fire is retried by receipt, never counted as a failure.
          ...(!cancelled && !uncertain
            ? {
                failure:
                  error instanceof RoutineFailure
                    ? error.failure
                    : (botSessionFailure(error) ?? { kind: "other", code: "run_failed" }),
              }
            : {}),
        };
      }
      // A scheduled fire skipped while the Bot was paused is recorded under
      // its own request id, so the catch-up after Resume submits that exact
      // id and any repeat of the catch-up dedupes against it.
      const runInput: Omit<ScheduledRun, "id"> & { id?: string } = {
        id:
          outcome.reason === "duplicate" || outcome.uncertain
            ? undefined
            : durableFire(trigger) || trigger.kind === "catch_up"
              ? requestId
              : options.runId,
        taskId: task.id,
        startedAt,
        finishedAt: now(),
        ...(!task.wakeUp ? { routineTiming: routineTiming(task, trigger) } : {}),
        result: outcome.result,
        ...(outcome.reason ? { reason: outcome.reason } : {}),
        output: outcome.output,
        ...(outcome.error !== undefined ? { error: outcome.error } : {}),
        ...(outcome.failure !== undefined ? { failure: outcome.failure } : {}),
        ...(outcome.claimCheck !== undefined ? { claimCheck: outcome.claimCheck } : {}),
        ...(fingerprint !== undefined ? { fingerprint } : {}),
      };
      let run: ScheduledRun;
      try {
        run = await dependencies.store.recordRun(runInput);
      } catch (recordError) {
        dependencies.onRecordRunError?.(task.id, recordError);
        // Decouple ledger write failures from delivery, hooks, and UI updates so
        // an unavailable run ledger cannot silence routine results.
        run = {
          ...runInput,
          id: runInput.id ?? options.runId ?? requestId,
        };
      }
      // Skipped and blocked fires never ran, and a doubtful fire is settled by its retry.
      if (
        outcome.result === "success" ||
        outcome.result === "silent" ||
        outcome.result === "error"
      ) {
        reportAnalyticsEvent("bot_routine_ran", {
          trigger: analyticsRunTrigger(trigger),
          result: outcome.result === "error" ? "failed" : "success",
        });
      }
      let retrying = false;
      try {
        retrying = (await dependencies.afterRun?.(task, run, trigger))?.retrying === true;
      } catch {
        // Healing is advisory; the recorded run and its delivery stand.
      }
      observeRoutineHooks(
        () => ports ?? dependencies.ports(),
        dependencies.hookDispatcher,
        { ...task, botId: task.botId },
        run,
        trigger,
        retrying,
      );
      // A failure that will be tried again is not the last word: only the
      // final attempt (or the success) reaches the person.
      if (outcome.surface && !retrying) {
        if (!task.wakeUp && outcome.result === "success" && outcome.output.trim()) {
          const bounded = boundRoutineReportText(outcome.output);
          try {
            await ports?.appendRoutineReport?.(task.botId, {
              routineId: task.id,
              routineName: task.name?.trim() || "Routine",
              runId: requestId,
              text: bounded.text,
              ...(bounded.truncated ? { truncated: true } : {}),
              ...(outcome.claimCheck?.toolNames.length
                ? { unverifiedTools: outcome.claimCheck.toolNames }
                : {}),
              at: run.finishedAt,
            });
          } catch {
            // Best effort: delivery funnel still delivers the result even if main chat append fails.
          }
        }
        try {
          await dependencies.deliver?.({
            botId: task.botId,
            class: "routine_result",
            dedupeKey: requestId,
            title: task.name?.trim() || "Routine",
            // The Mac banner keeps the (redacted) failure detail;
            // phones swap in the fixed line for a failed row.
            body: outcome.error ?? outcome.output,
            status: outcome.result === "error" ? "failed" : "succeeded",
            routineTask: task,
            requestId,
            ...(task.chatId !== undefined ? { chatId: task.chatId } : {}),
          });
        } catch {
          // The run is durable. Keep its fire receipt so startup can retry the
          // idempotent delivery handoff without re-running the Bot.
          dependencies.broadcast({ taskId: task.id, botId: task.botId, run });
          return run;
        }
      }
      if (durableFire(trigger) && !outcome.uncertain) {
        try {
          await dependencies.store.settleRoutineFire(task.id, requestId);
        } catch (settleError) {
          dependencies.onRecordRunError?.(task.id, settleError);
        }
      }
      dependencies.broadcast({ taskId: task.id, botId: task.botId, run });
      return run;
    },
  };
}

export type BotRoutineExecutor = ReturnType<typeof createBotRoutineExecutor>;

// ---------------------------------------------------------------------------
// Routine management (Bot profile + IPC)
// ---------------------------------------------------------------------------

export interface BotRoutine {
  id: string;
  botId: string;
  name: string;
  prompt: string;
  /** Null only for a stored routine whose schedule became unreadable. */
  schedule: BotRoutineSchedule | null;
  timezone: string;
  label: string;
  enabled: boolean;
  nextRunAt?: number;
  lastRunAt?: number;
  lastResult?: ScheduledRunResult;
  lastError?: string;
  /** A claimed fire still being reconciled or handed to delivery. */
  pendingFireCount: number;
  /** The next scheduled fire is late enough to indicate a stopped scheduler. */
  overdueSince?: number;
  /** The Bot set this one-time routine for itself (`wake_up`); the person can only cancel it. */
  wakeUp?: { setAt: number };
  /** Person-approved strictly read-only connector action slugs allowed unattended on this routine. */
  approvedReadActions?: string[];
  updatedAt: number;
}

export interface BotRoutineCreateInput {
  botId: string;
  name: string;
  schedule: BotRoutineSchedule;
  prompt: string;
  timezone?: string;
  /** Optional person-approved read-only connector action slugs for unattended runs. */
  approvedReadActions?: string[];
  /**
   * Main-only (never parsed from IPC or Remote): the Bot proposal being
   * accepted. Creating twice with the same id returns the first routine.
   */
  sourceProposalId?: string;
  /** Main-only (never parsed from IPC or Remote): the Bot's own wake-up (`wake_up`). */
  wakeUp?: ScheduledTask["wakeUp"];
  /** Main-only (never parsed from IPC or Remote): false adds it paused (a Template's routine). */
  enabled?: boolean;
  /** Main-only (never parsed from IPC or Remote): true when written directly by the Bot's `routines` tool without person review. */
  modelAuthoredPrompt?: boolean;
}

export interface BotRoutineUpdateInput {
  botId: string;
  id: string;
  expectedUpdatedAt: number;
  name?: string;
  schedule?: BotRoutineSchedule;
  prompt?: string;
  timezone?: string;
  enabled?: boolean;
  /** Optional person-approved read-only connector action slugs (`[]` clears existing). */
  approvedReadActions?: string[];
}

export interface BotRoutineDeleteInput {
  botId: string;
  id: string;
  expectedUpdatedAt?: number;
}

/** Run now, from the "skipped while paused" notice. */
export interface BotRoutineRunNowInput {
  botId: string;
  routineId: string;
  expectedUpdatedAt?: number;
}

function invalid(label: string): never {
  throw new Error(`Invalid ${label}.`);
}

function record(
  value: unknown,
  required: readonly string[],
  optional: readonly string[],
  label: string,
) {
  if (!value || typeof value !== "object" || Array.isArray(value)) invalid(label);
  const fields = value as Record<string, unknown>;
  const allowed = new Set([...required, ...optional]);
  for (const key of Object.keys(fields)) if (!allowed.has(key)) invalid(label);
  for (const key of required) if (!(key in fields)) invalid(label);
  return fields;
}

export function parseBotRoutineBotId(value: unknown): string {
  if (!isPathSafeBotCapabilityId(value, BOT_LIMITS.idChars)) invalid("Bot id");
  return value;
}

function routineId(value: unknown): string {
  if (typeof value !== "string" || !/^[A-Za-z0-9._:-]{1,160}$/u.test(value)) invalid("routine id");
  return value;
}

function text(value: unknown, label: string, limit: number): string {
  if (typeof value !== "string" || !value.trim() || [...value].length > limit) invalid(label);
  return value.trim();
}

function timezone(value: unknown): string | undefined {
  if (value === undefined) return undefined;
  return text(value, "routine timezone", 120);
}

export function parseBotRoutineCreate(value: unknown): BotRoutineCreateInput {
  const fields = record(
    value,
    ["botId", "name", "schedule", "prompt"],
    ["timezone", "approvedReadActions"],
    "routine",
  );
  const zone = timezone(fields.timezone);
  const approvedReadActions =
    fields.approvedReadActions !== undefined
      ? (parseBotRoutineApprovedReadActions(fields.approvedReadActions) ?? [])
      : undefined;
  return {
    botId: parseBotRoutineBotId(fields.botId),
    name: text(fields.name, "routine name", BOT_ROUTINE_NAME_LIMIT),
    schedule: parseBotRoutineSchedule(fields.schedule),
    prompt: text(fields.prompt, "routine message", BOT_ROUTINE_PROMPT_LIMIT),
    ...(zone ? { timezone: zone } : {}),
    ...(approvedReadActions && approvedReadActions.length > 0 ? { approvedReadActions } : {}),
  };
}

export function parseBotRoutineUpdate(value: unknown): BotRoutineUpdateInput {
  const fields = record(
    value,
    ["botId", "id", "expectedUpdatedAt"],
    ["name", "schedule", "prompt", "timezone", "enabled", "approvedReadActions"],
    "routine update",
  );
  if (
    typeof fields.expectedUpdatedAt !== "number" ||
    !Number.isSafeInteger(fields.expectedUpdatedAt) ||
    fields.expectedUpdatedAt < 0
  ) {
    invalid("routine revision");
  }
  if (fields.enabled !== undefined && typeof fields.enabled !== "boolean")
    invalid("routine update");
  const zone = timezone(fields.timezone);
  const approvedReadActions =
    fields.approvedReadActions !== undefined
      ? (parseBotRoutineApprovedReadActions(fields.approvedReadActions) ?? [])
      : undefined;
  return {
    botId: parseBotRoutineBotId(fields.botId),
    id: routineId(fields.id),
    expectedUpdatedAt: fields.expectedUpdatedAt,
    ...(fields.name !== undefined
      ? { name: text(fields.name, "routine name", BOT_ROUTINE_NAME_LIMIT) }
      : {}),
    ...(fields.schedule !== undefined
      ? { schedule: parseBotRoutineSchedule(fields.schedule) }
      : {}),
    ...(fields.prompt !== undefined
      ? { prompt: text(fields.prompt, "routine message", BOT_ROUTINE_PROMPT_LIMIT) }
      : {}),
    ...(zone ? { timezone: zone } : {}),
    ...(fields.enabled !== undefined ? { enabled: fields.enabled } : {}),
    ...(approvedReadActions !== undefined ? { approvedReadActions } : {}),
  };
}

export function parseBotRoutineRunNow(value: unknown): BotRoutineRunNowInput {
  const fields = record(value, ["botId", "routineId"], ["expectedUpdatedAt"], "routine run");
  if (
    fields.expectedUpdatedAt !== undefined &&
    (typeof fields.expectedUpdatedAt !== "number" ||
      !Number.isSafeInteger(fields.expectedUpdatedAt) ||
      fields.expectedUpdatedAt < 0)
  ) {
    invalid("routine revision");
  }
  return {
    botId: parseBotRoutineBotId(fields.botId),
    routineId: routineId(fields.routineId),
    ...(fields.expectedUpdatedAt !== undefined
      ? { expectedUpdatedAt: fields.expectedUpdatedAt as number }
      : {}),
  };
}

export function parseBotRoutineDelete(value: unknown): BotRoutineDeleteInput {
  const fields = record(value, ["botId", "id"], ["expectedUpdatedAt"], "routine removal");
  if (
    fields.expectedUpdatedAt !== undefined &&
    (typeof fields.expectedUpdatedAt !== "number" ||
      !Number.isSafeInteger(fields.expectedUpdatedAt) ||
      fields.expectedUpdatedAt < 0)
  ) {
    invalid("routine revision");
  }
  return {
    botId: parseBotRoutineBotId(fields.botId),
    id: routineId(fields.id),
    ...(fields.expectedUpdatedAt !== undefined
      ? { expectedUpdatedAt: fields.expectedUpdatedAt as number }
      : {}),
  };
}

export interface BotRoutineServiceDependencies {
  store: {
    list(): Promise<ScheduledTask[]>;
    get(id: string): Promise<ScheduledTask | undefined>;
  };
  service: {
    save(
      input: ScheduledTaskInput,
      options?: { expectedUpdatedAt?: number },
    ): Promise<ScheduledTask>;
    remove(id: string, options?: { expectedUpdatedAt?: number }): Promise<void>;
    runNow(
      id: string,
      options?: { runId?: string; expectedUpdatedAt?: number },
    ): Promise<ScheduledRun>;
  };
  botExists(botId: string): Promise<boolean>;
  /** Whether the person paused the Bot; throws when that can't be read, so Run now refuses. */
  isPaused?(botId: string): Promise<boolean>;
  defaultTimezone(): string;
  notifyChanged(payload: { botId: string; routineId: string; removed?: boolean }): void;
  /** A routine was deleted: forget what belonged to it alone (its notes). */
  routineDeleted?(botId: string, routineId: string): Promise<void>;
  /** The person turned a routine back on (its "Paused" card is answered). */
  routineResumed?(botId: string, routineId: string): Promise<void>;
  now?: () => number;
}

function yearIn(timestamp: number, zone: string): number | undefined {
  try {
    const year = new Intl.DateTimeFormat("en-US", { timeZone: zone, year: "numeric" })
      .formatToParts(new Date(timestamp))
      .find((part) => part.type === "year")?.value;
    return year ? Number(year) : undefined;
  } catch {
    return undefined;
  }
}

/** The friendly schedule label ("Every day at 9:00 AM") as the host shows it in `zone`. */
export function botRoutineLabel(schedule: BotRoutineSchedule, zone: string, now: number): string {
  return formatBotRoutineLabel(schedule, { currentYear: yearIn(now, zone) });
}

export function projectBotRoutine(
  task: ScheduledTask & { botId: string },
  now: number,
): BotRoutine {
  const schedule = task.routineSchedule ?? null;
  return {
    id: task.id,
    botId: task.botId,
    name: task.name,
    prompt: task.prompt ?? "",
    schedule,
    timezone: task.timezone,
    label: schedule
      ? formatBotRoutineLabel(schedule, { currentYear: yearIn(now, task.timezone) })
      : "Needs attention",
    enabled: task.enabled,
    ...(task.nextRunAt !== undefined ? { nextRunAt: task.nextRunAt } : {}),
    ...(task.lastRunAt !== undefined ? { lastRunAt: task.lastRunAt } : {}),
    ...(task.lastResult !== undefined ? { lastResult: task.lastResult } : {}),
    ...(task.lastError !== undefined ? { lastError: task.lastError } : {}),
    // A queued retry is not a fire waiting to finish.
    pendingFireCount: task.pendingRoutineFires?.filter((fire) => !fire.retry).length ?? 0,
    ...(task.enabled && task.nextRunAt !== undefined && task.nextRunAt < now - 15 * 60_000
      ? { overdueSince: task.nextRunAt }
      : {}),
    ...(task.wakeUp ? { wakeUp: { setAt: task.wakeUp.setAt } } : {}),
    ...(task.approvedReadActions?.length
      ? { approvedReadActions: [...task.approvedReadActions] }
      : {}),
    updatedAt: task.updatedAt,
  };
}

/**
 * A wake-up that already fired (or was skipped) and has nothing left to
 * settle. It is kept for the 7-day catch-up window but left out of lists.
 */
export function isSpentBotWakeUp(task: ScheduledTask): boolean {
  return (
    task.wakeUp !== undefined &&
    !task.enabled &&
    task.lastRunAt !== undefined &&
    (task.pendingRoutineFires?.length ?? 0) === 0
  );
}

function isBotRoutine(task: ScheduledTask | undefined): task is ScheduledTask & { botId: string } {
  return typeof task?.botId === "string";
}

export function createBotRoutineService(dependencies: BotRoutineServiceDependencies) {
  const now = dependencies.now ?? Date.now;

  const owned = async (botId: string, id: string) => {
    const task = await dependencies.store.get(id);
    if (!isBotRoutine(task) || task.botId !== botId)
      throw new Error("This routine no longer exists.");
    return task;
  };

  const requireBot = async (botId: string) => {
    if (!(await dependencies.botExists(botId))) throw new Error("This Bot no longer exists.");
  };

  const findBySourceProposal = async (
    botId: string,
    proposalId: string,
  ): Promise<BotRoutine | undefined> => {
    const task = (await dependencies.store.list()).find(
      (candidate): candidate is ScheduledTask & { botId: string } =>
        candidate.botId === botId && candidate.sourceProposalId === proposalId,
    );
    return task ? projectBotRoutine(task, now()) : undefined;
  };

  return {
    async list(botId: string): Promise<BotRoutine[]> {
      const at = now();
      return (await dependencies.store.list())
        .filter(
          (task): task is ScheduledTask & { botId: string } =>
            task.botId === botId && !isSpentBotWakeUp(task),
        )
        .sort((a, b) => a.createdAt - b.createdAt)
        .map((task) => projectBotRoutine(task, at));
    },

    /** The routine a Bot proposal created when the person accepted it, if it still exists. */
    findBySourceProposal,

    async create(input: BotRoutineCreateInput): Promise<BotRoutine> {
      await requireBot(input.botId);
      if (input.sourceProposalId !== undefined) {
        const accepted = await findBySourceProposal(input.botId, input.sourceProposalId);
        if (accepted) return accepted;
      }
      const task = await dependencies.service.save({
        name: input.name,
        mode: "llm",
        cron: "",
        timezone: input.timezone ?? dependencies.defaultTimezone(),
        prompt: input.prompt,
        permission: "read-only",
        botId: input.botId,
        routineSchedule: input.schedule,
        ...(input.sourceProposalId !== undefined
          ? { sourceProposalId: input.sourceProposalId }
          : {}),
        ...(input.wakeUp !== undefined ? { wakeUp: input.wakeUp } : {}),
        ...(input.enabled === false ? { enabled: false } : {}),
        ...(input.modelAuthoredPrompt === true ? { modelAuthoredPrompt: true } : {}),
        ...(input.approvedReadActions !== undefined
          ? { approvedReadActions: input.approvedReadActions }
          : {}),
        notify: true,
      });
      dependencies.notifyChanged({ botId: input.botId, routineId: task.id });
      return projectBotRoutine(task as ScheduledTask & { botId: string }, now());
    },

    async update(input: BotRoutineUpdateInput): Promise<BotRoutine> {
      await requireBot(input.botId);
      const existing = await owned(input.botId, input.id);
      if (existing.updatedAt !== input.expectedUpdatedAt) {
        throw new Error("This routine changed. Refresh it before trying again.");
      }
      const task = await dependencies.service.save(
        {
          id: existing.id,
          name: input.name ?? existing.name,
          mode: "llm",
          cron: existing.cron,
          timezone: input.timezone ?? existing.timezone,
          prompt: input.prompt ?? existing.prompt,
          permission: "read-only",
          botId: existing.botId,
          routineSchedule: input.schedule ?? existing.routineSchedule,
          ...(input.enabled !== undefined ? { enabled: input.enabled } : {}),
          // A person editing the prompt in UI/IPC/Remote takes ownership of the prompt text.
          ...(input.prompt !== undefined ? { modelAuthoredPrompt: false } : {}),
          ...(input.approvedReadActions !== undefined
            ? { approvedReadActions: input.approvedReadActions }
            : {}),
        },
        { expectedUpdatedAt: existing.updatedAt },
      );
      if (!existing.enabled && task.enabled)
        await dependencies.routineResumed?.(input.botId, task.id).catch(() => undefined);
      dependencies.notifyChanged({ botId: input.botId, routineId: task.id });
      return projectBotRoutine(task as ScheduledTask & { botId: string }, now());
    },

    /** Turn a routine off (the Bot's `routines` tool may only reduce activity). */
    async pause(botId: string, id: string): Promise<BotRoutine> {
      await requireBot(botId);
      const existing = await owned(botId, id);
      if (!existing.enabled) return projectBotRoutine(existing, now());
      const task = await dependencies.service.save(
        {
          id: existing.id,
          name: existing.name,
          mode: "llm",
          cron: existing.cron,
          timezone: existing.timezone,
          prompt: existing.prompt,
          permission: "read-only",
          botId: existing.botId,
          routineSchedule: existing.routineSchedule,
          enabled: false,
        },
        { expectedUpdatedAt: existing.updatedAt },
      );
      dependencies.notifyChanged({ botId, routineId: task.id });
      return projectBotRoutine(task as ScheduledTask & { botId: string }, now());
    },

    /** Turn a paused routine on (optionally updating its name, prompt, or schedule). */
    async enable(
      botId: string,
      id: string,
      patch?: { name?: string; prompt?: string; schedule?: BotRoutineSchedule },
    ): Promise<BotRoutine> {
      await requireBot(botId);
      const existing = await owned(botId, id);
      if (existing.wakeUp !== undefined) {
        throw new Error("Wake-ups cannot be enabled or edited as routines.");
      }
      const promptRewritten = patch?.prompt !== undefined && patch.prompt !== existing.prompt;
      const task = await dependencies.service.save(
        {
          id: existing.id,
          name: patch?.name ?? existing.name,
          mode: "llm",
          cron: existing.cron,
          timezone: existing.timezone,
          prompt: patch?.prompt ?? existing.prompt,
          permission: "read-only",
          botId: existing.botId,
          routineSchedule: patch?.schedule ?? existing.routineSchedule,
          enabled: true,
          ...(promptRewritten ? { approvedReadActions: [], modelAuthoredPrompt: true } : {}),
        },
        { expectedUpdatedAt: existing.updatedAt },
      );
      if (!existing.enabled && task.enabled && dependencies.routineResumed) {
        // Defer outside the calling Bot tool task so issue status appends never
        // re-enter the active session runtime lock and deadlock the turn.
        void Promise.resolve()
          .then(() => dependencies.routineResumed?.(botId, task.id))
          .catch(() => undefined);
      }
      dependencies.notifyChanged({ botId, routineId: task.id });
      return projectBotRoutine(task as ScheduledTask & { botId: string }, now());
    },

    /** Update an existing routine directly without requiring a separate client CAS token. */
    async updateDirect(
      botId: string,
      id: string,
      patch: { name?: string; prompt?: string; schedule?: BotRoutineSchedule; enabled?: boolean },
    ): Promise<BotRoutine> {
      await requireBot(botId);
      const existing = await owned(botId, id);
      if (existing.wakeUp !== undefined) {
        throw new Error("Wake-ups cannot be enabled or edited as routines.");
      }
      const promptRewritten = patch.prompt !== undefined && patch.prompt !== existing.prompt;
      const task = await dependencies.service.save(
        {
          id: existing.id,
          name: patch.name ?? existing.name,
          mode: "llm",
          cron: existing.cron,
          timezone: existing.timezone,
          prompt: patch.prompt ?? existing.prompt,
          permission: "read-only",
          botId: existing.botId,
          routineSchedule: patch.schedule ?? existing.routineSchedule,
          ...(patch.enabled !== undefined ? { enabled: patch.enabled } : {}),
          ...(promptRewritten ? { approvedReadActions: [], modelAuthoredPrompt: true } : {}),
        },
        { expectedUpdatedAt: existing.updatedAt },
      );
      if (!existing.enabled && task.enabled && dependencies.routineResumed) {
        void Promise.resolve()
          .then(() => dependencies.routineResumed?.(botId, task.id))
          .catch(() => undefined);
      }
      dependencies.notifyChanged({ botId, routineId: task.id });
      return projectBotRoutine(task as ScheduledTask & { botId: string }, now());
    },

    /**
     * Start one manual run of the Bot's own routine and return its run id at
     * once. The run itself reports like any routine run (its turn, notifications
     * and run record). A paused Bot refuses it: the person's own Run now is
     * never recorded as a fire the pause skipped.
     */
    async runNow(input: BotRoutineRunNowInput): Promise<{ runId: string }> {
      await requireBot(input.botId);
      const existing = await owned(input.botId, input.routineId);
      if (await dependencies.isPaused?.(input.botId))
        throw new Error("This Bot is paused. Resume it to continue.");
      // Checked here: the scheduler checks it only once the run is under way,
      // after this call has already answered with a run id.
      if (input.expectedUpdatedAt !== undefined && existing.updatedAt !== input.expectedUpdatedAt) {
        throw new Error("This routine changed. Refresh it before trying again.");
      }
      const runId = randomUUID();
      // Throws at once when the routine is already running.
      const completion = dependencies.service.runNow(existing.id, {
        runId,
        ...(input.expectedUpdatedAt !== undefined
          ? { expectedUpdatedAt: input.expectedUpdatedAt }
          : {}),
      });
      void completion.catch(() => undefined);
      return { runId };
    },

    /**
     * `cleanup: "background"` (main-only) returns once the routine is gone and
     * lets what belonged to it settle afterwards. A Bot's own tool needs it:
     * that settlement appends to the Bot's chat, which waits for the tool's
     * turn to end, so awaiting it inside the tool could never finish.
     */
    async delete(
      input: BotRoutineDeleteInput,
      options: { cleanup?: "await" | "background" } = {},
    ): Promise<void> {
      const existing = await owned(input.botId, input.id);
      await dependencies.service.remove(existing.id, {
        expectedUpdatedAt: input.expectedUpdatedAt ?? existing.updatedAt,
      });
      const cleanup = dependencies.routineDeleted?.(input.botId, existing.id);
      if (options.cleanup === "background") void cleanup?.catch(() => undefined);
      else await cleanup;
      dependencies.notifyChanged({ botId: input.botId, routineId: existing.id, removed: true });
    },

    /**
     * Deletes every routine a Bot owns, cancelling any live run first. Called
     * by Bot deletion; safe to repeat. Returns the removed routine ids.
     */
    async deleteRoutinesForBot(botId: string): Promise<string[]> {
      const removed: string[] = [];
      for (const task of await dependencies.store.list()) {
        if (task.botId !== botId) continue;
        try {
          await dependencies.service.remove(task.id);
        } catch (error) {
          // A concurrent removal already finished the job.
          if (await dependencies.store.get(task.id)) throw error;
          continue;
        }
        removed.push(task.id);
        dependencies.notifyChanged({ botId, routineId: task.id, removed: true });
      }
      return removed;
    },
  };
}

export type BotRoutineService = ReturnType<typeof createBotRoutineService>;

// ---------------------------------------------------------------------------
// Catch-up after a paused Bot resumes (spec 2026-10-09 §11.2)
// ---------------------------------------------------------------------------

export interface BotRoutineCatchUpDependencies {
  store: {
    list(): Promise<ScheduledTask[]>;
    /** Newest first. */
    runs(taskId: string): Promise<ScheduledRun[]>;
  };
  scheduler: {
    catchUp(
      id: string,
      missed: { runId: string; at: number; routineTiming?: BotRoutineTiming },
    ): Promise<ScheduledRun> | undefined;
  };
  now?: () => number;
}

/**
 * Re-runs, once, the newest fire each enabled routine skipped while its Bot
 * was paused, including a one-time routine spent by that fire. The run
 * records are the only state: a routine qualifies when
 * its newest run is a `bot_paused` skip less than 7 days old, so several
 * misses coalesce into one, and a later run of any kind ends the catch-up.
 */
export function createBotRoutineCatchUp(dependencies: BotRoutineCatchUpDependencies) {
  const now = dependencies.now ?? Date.now;
  return {
    async catchUp(
      botId: string,
    ): Promise<Array<{ taskId: string; completion: Promise<ScheduledRun> }>> {
      const dispatched: Array<{ taskId: string; completion: Promise<ScheduledRun> }> = [];
      for (const task of await dependencies.store.list()) {
        if (task.botId !== botId || (!task.enabled && task.routineSchedule?.kind !== "once"))
          continue;
        const [newest] = await dependencies.store.runs(task.id);
        if (newest?.result !== "skipped" || newest.reason !== "bot_paused") continue;
        if (now() - newest.startedAt >= BOT_ROUTINE_CATCH_UP_WINDOW_MS) continue;
        const completion = dependencies.scheduler.catchUp(task.id, {
          runId: newest.id,
          at: newest.routineTiming?.scheduledFor ?? newest.startedAt,
          ...(newest.routineTiming ? { routineTiming: newest.routineTiming } : {}),
        });
        if (completion) dispatched.push({ taskId: task.id, completion });
      }
      return dispatched;
    },
  };
}

/**
 * Watches Bot session states and calls `catchUp` when a Bot leaves the
 * paused state (Resume or Dismiss), or the first time a Bot is seen running
 * normally (its pause may predate this listener). Ordinary idle and running
 * changes never catch up; `catchUp` itself is safe to repeat.
 */
export function createBotRoutineCatchUpTrigger(catchUp: (botId: string) => void) {
  const last = new Map<string, string>();
  return (botId: string, state: { kind: string }): void => {
    // Another process holding Bots says nothing about this Bot's pause.
    if (state.kind === "unavailable") return;
    const previous = last.get(botId);
    last.set(botId, state.kind);
    // A person-paused Bot is held like an interrupted one: nothing catches up
    // until it runs again. Its own `paused_by_person` skips never catch up.
    if (state.kind === "interrupted" || state.kind === "paused") return;
    if (previous !== undefined && previous !== "interrupted" && previous !== "paused") return;
    catchUp(botId);
  };
}

// ---------------------------------------------------------------------------
// Skipped while paused (plan §7.1, decision 4a)
// ---------------------------------------------------------------------------

/**
 * The routines of `botId` that fired while it was paused (since `since`),
 * with how many fires each skipped, for the notice written on unpause. The
 * run records are the only state; routines with no such skip are left out.
 */
export async function countSkippedWhilePaused(
  store: { list(): Promise<ScheduledTask[]>; runs(id: string): Promise<ScheduledRun[]> },
  botId: string,
  since: number,
): Promise<{ routineId: string; name: string; count: number }[]> {
  const skipped: { routineId: string; name: string; count: number }[] = [];
  const tasks = (await store.list())
    .filter((task) => task.botId === botId)
    .sort((a, b) => a.createdAt - b.createdAt);
  for (const task of tasks) {
    let count = 0;
    for (const run of await store.runs(task.id)) {
      if (run.startedAt < since) continue;
      if (run.result === "skipped" && run.reason === "paused_by_person") count += 1;
    }
    if (count > 0)
      skipped.push({ routineId: task.id, name: task.name?.trim() || "Routine", count });
  }
  return skipped;
}
