// Stuck-run watchdog (spec §5 S4). A running Bot turn that makes no progress
// for 10 minutes is stuck, unless it is waiting on the person (a hand-off, an
// approval, a question card, a computer give-back). A request waiting out a
// provider's usage limit counts as progress, so the 10 minutes start again
// when the limit clears.
//
// - A routine run is stopped and recorded as `stalled`, so routine recovery
//   retries it in the same conversation, which keeps the partial work. The
//   stop targets only that one input and preserves queued follow-ups, which
//   then run. A routine turn a person steered into (mixed inputs), or one with
//   the person's messages queued behind it, is not stopped and is treated as
//   attended; a refused stop is not retried while that run is still current.
// - A run the person started is never stopped on its own, and the watchdog
//   never asks about it: the chat's status line already shows the time and
//   says when a reply is taking longer than usual, and Stop is in the
//   composer. A card and a banner every 10 minutes only interrupted people.
// - Time the computer spent asleep is not a stall: on wake every running Bot
//   gets a fresh window, since no run can make progress while suspended. The
//   wake is noticed from the system's resume event, or from a gap of more than
//   two intervals between checks, since the timer can't fire while suspended.

import { isTimerOverrun } from "../awake-timer.js";

export const BOT_RUN_STALL_MS = 10 * 60_000;
export const BOT_RUN_WATCHDOG_INTERVAL_MS = 60_000;
/**
 * A gap longer than two check intervals between passes means the computer
 * slept, so every running run gets a fresh window even without a system resume
 * event. This is deliberately wider than the shared awake-timer 2 s jitter
 * threshold: a single late 60 s tick under CPU load must not be mistaken for
 * suspend and reset every run's stall clock.
 */
export const BOT_RUN_WATCHDOG_SLEEP_GAP_MS = 2 * BOT_RUN_WATCHDOG_INTERVAL_MS;

/** What the watchdog's stop attempt did to the stalled run. */
export type BotStallStopResult = "stopped" | "skipped" | "mixed_inputs";

export interface BotRunWatchdogDependencies {
  running(): string[];
  lastProgressAt(botId: string): number | undefined;
  runKind(botId: string): "routine" | "attended" | null;
  isWaitingOnPerson(botId: string): boolean;
  /** A request of this Bot's is held back until a provider's usage limit clears (not one already sent). */
  isWaitingOnUsageLimit?(botId: string): boolean;
  /** The current run's identity; a refused stop is remembered only for this run. */
  runIdentity?(botId: string): string | undefined;
  stopForStall(botId: string): Promise<BotStallStopResult | void>;
  now(): number;
  setInterval(fn: () => void, ms: number): { cancel(): void };
  onError?(botId: string, error: unknown): void;
}

export interface BotRunWatchdog {
  /** Another full window before this Bot's run is looked at again. */
  snooze(botId: string): void;
  /** Restart every running Bot's window; call it when the computer wakes from sleep. */
  resume(): void;
  /** Arm the interval while at least one run is active. */
  noteRunStarted(): void;
  /** Disarm the interval and reset sleep-gap tracking when no runs remain. */
  noteRunEnded(): void;
  /** One pass, for tests and for the interval. */
  check(): Promise<void>;
  dispose(): void;
}

export function createBotRunWatchdog(dependencies: BotRunWatchdogDependencies): BotRunWatchdog {
  /** Per Bot: progress before this time is already handled (snoozed or flagged). */
  const handledUntil = new Map<string, number>();
  const declined = new Map<string, string>();
  const acting = new Set<string>();
  let lastCheckAt: number | undefined;
  let stopped = false;
  let timer: { cancel(): void } | undefined;

  function syncTimer(): void {
    const active = dependencies.running().length > 0;
    if (stopped || !active) {
      timer?.cancel();
      timer = undefined;
      lastCheckAt = undefined;
      return;
    }
    if (!timer) {
      lastCheckAt = dependencies.now();
      timer = dependencies.setInterval(() => void check(), BOT_RUN_WATCHDOG_INTERVAL_MS);
    }
  }

  async function check(): Promise<void> {
    const now = dependencies.now();
    // The interval can't fire while the computer sleeps: a long gap means it
    // just woke, whether or not the system reported the resume.
    if (
      lastCheckAt !== undefined &&
      isTimerOverrun(
        now - lastCheckAt,
        BOT_RUN_WATCHDOG_INTERVAL_MS,
        BOT_RUN_WATCHDOG_SLEEP_GAP_MS - BOT_RUN_WATCHDOG_INTERVAL_MS,
      )
    ) {
      resume();
    }
    lastCheckAt = now;
    const running = new Set(dependencies.running());
    for (const botId of handledUntil.keys()) if (!running.has(botId)) handledUntil.delete(botId);
    for (const botId of declined.keys()) if (!running.has(botId)) declined.delete(botId);
    for (const botId of running) {
      if (acting.has(botId) || dependencies.isWaitingOnPerson(botId)) continue;
      if (dependencies.isWaitingOnUsageLimit?.(botId)) {
        handledUntil.set(botId, now);
        continue;
      }
      const progress = Math.max(
        dependencies.lastProgressAt(botId) ?? now,
        handledUntil.get(botId) ?? 0,
      );
      if (now - progress < BOT_RUN_STALL_MS) continue;
      // Only an unattended routine run is acted on; an unknown run never is.
      if (dependencies.runKind(botId) !== "routine") continue;
      const identity = dependencies.runIdentity?.(botId);
      if (identity !== undefined) {
        if (declined.get(botId) !== identity) declined.delete(botId);
        if (declined.get(botId) === identity) continue;
      }
      acting.add(botId);
      try {
        const result = await dependencies.stopForStall(botId);
        if (result === "mixed_inputs" && identity !== undefined) declined.set(botId, identity);
      } catch (error) {
        dependencies.onError?.(botId, error);
      } finally {
        acting.delete(botId);
      }
    }
  }

  function resume(): void {
    const now = dependencies.now();
    for (const botId of dependencies.running()) handledUntil.set(botId, now);
  }

  async function runCheck(): Promise<void> {
    await check();
    syncTimer();
  }

  syncTimer();
  return {
    snooze(botId) {
      handledUntil.set(botId, dependencies.now());
    },
    resume,
    noteRunStarted: syncTimer,
    noteRunEnded: syncTimer,
    check: runCheck,
    dispose: () => {
      stopped = true;
      syncTimer();
    },
  };
}

/**
 * Which Bots' current runs the watchdog stopped, keyed to the exact submission.
 * The routine executor consumes the matching mark to record the run as
 * `stalled` rather than as an ordinary stop. A stop that the person won, or
 * that was refused (mixed inputs, uncertain, already finished), settles its
 * mark false so a deliberate Stop or another exit is never reported as stalled;
 * consuming awaits that decision because the interrupted routine can reach the
 * executor before the serialized stop call returns.
 */
export function createBotRunStalls() {
  const stalled = new Map<string, { submissionId: string; committed: Promise<boolean> }>();
  return {
    mark(
      botId: string,
      submissionId: string,
      committed: Promise<boolean> = Promise.resolve(true),
    ): void {
      stalled.set(botId, { submissionId, committed });
    },
    consume(botId: string, submissionId: string): Promise<boolean> {
      const mark = stalled.get(botId);
      if (mark?.submissionId !== submissionId) return Promise.resolve(false);
      stalled.delete(botId);
      return mark.committed;
    },
    clear(botId: string, submissionId: string): void {
      if (stalled.get(botId)?.submissionId === submissionId) stalled.delete(botId);
    },
  };
}

/**
 * Coordinate one watchdog stop: mark before the serialized stop so the routine
 * executor can classify the interruption, and settle the mark false unless this
 * call actually stopped the exact submission. A successful stop may immediately
 * leave a preserved follow-up running under a new submission id; that is still
 * a stall stop, not a failed one.
 */
export async function stopBotRunForStall(options: {
  botId: string;
  submissionId: string;
  stalls: ReturnType<typeof createBotRunStalls>;
  stop(expectedSubmissionId: string): Promise<import("./bot-session-service.js").BotStopOutcome>;
}): Promise<BotStallStopResult> {
  const { botId, submissionId, stalls } = options;
  let decide!: (committed: boolean) => void;
  const committed = new Promise<boolean>((resolve) => {
    decide = resolve;
  });
  stalls.mark(botId, submissionId, committed);
  try {
    const outcome = await options.stop(submissionId);
    const stopped = outcome === "stopped";
    if (!stopped) stalls.clear(botId, submissionId);
    decide(stopped);
    if (stopped) return "stopped";
    return outcome === "mixed_inputs" ? "mixed_inputs" : "skipped";
  } catch (error) {
    stalls.clear(botId, submissionId);
    decide(false);
    throw error;
  }
}

export const botRunStalls = createBotRunStalls();
