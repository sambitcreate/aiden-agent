// Shared awake-time timer utility for desktop and CLI runtimes.
//
// Plain `setTimeout` counts OS sleep/suspend time toward its deadline, so
// closing a laptop lid during an active turn or scheduled run causes watchdogs
// to fire immediately on wake. This module slices long timeouts into bounded
// intervals and detects positive wall-clock overruns above a small jitter
// threshold so suspended time does not consume awake timeout budgets.
//
// Zero Electron dependencies: imported by both `main/services/bot-runtime/`
// and `packages/cli/src/`.

/** Maximum wall-clock duration of each underlying timer slice. */
export const DEFAULT_AWAKE_TIMER_SLICE_MS = 15_000;

/** Positive wall-clock overrun above this threshold is treated as OS sleep. */
export const DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS = 2_000;

export interface AwakeTimerHandle {
  cancel(): void;
}

export interface AwakeTimerClock {
  now?(): number;
  setTimeout?(fn: () => void, ms: number): AwakeTimerHandle;
}

export interface AwakeTimeoutOptions extends AwakeTimerClock {
  /** Maximum wall-clock duration of each underlying timer slice. Defaults to 15_000 ms. */
  sliceMs?: number;
  /** Positive wall-clock overrun above this threshold is treated as OS sleep and excluded. Defaults to 2_000 ms. */
  overrunThresholdMs?: number;
}

/**
 * Returns the positive overrun in milliseconds when `elapsedMs` exceeds
 * `expectedMs + thresholdMs`, or `0` when within normal jitter.
 */
export function detectTimerOverrun(
  elapsedMs: number,
  expectedMs: number,
  thresholdMs: number = DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS,
): number {
  const overrunMs = elapsedMs - expectedMs;
  return overrunMs > thresholdMs ? overrunMs : 0;
}

/** Returns true when wall-clock elapsed time indicates OS sleep/suspend overrun. */
export function isTimerOverrun(
  elapsedMs: number,
  expectedMs: number,
  thresholdMs: number = DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS,
): boolean {
  return detectTimerOverrun(elapsedMs, expectedMs, thresholdMs) > 0;
}

function defaultSetTimeout(fn: () => void, ms: number): AwakeTimerHandle {
  const timer = setTimeout(fn, ms);
  timer.unref?.();
  return { cancel: () => clearTimeout(timer) };
}

/**
 * Schedule `fn` to run after `durationMs` of awake time.
 *
 * Long durations are sliced into bounded intervals (`sliceMs`). On each tick,
 * actual wall-clock elapsed time is compared against the requested slice:
 * positive overruns beyond `overrunThresholdMs` are excluded from the
 * remaining awake budget so OS sleep does not prematurely expire the timer.
 */
export function setAwakeTimeout(
  fn: () => void,
  durationMs: number,
  options: AwakeTimeoutOptions = {},
): AwakeTimerHandle {
  const now = options.now ?? Date.now;
  const schedule = options.setTimeout ?? defaultSetTimeout;
  const sliceMs = Math.max(1, options.sliceMs ?? DEFAULT_AWAKE_TIMER_SLICE_MS);
  const overrunThresholdMs = Math.max(
    0,
    options.overrunThresholdMs ?? DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS,
  );

  let remainingMs = Number.isFinite(durationMs) ? Math.max(0, durationMs) : 0;
  let cancelled = false;
  let active: AwakeTimerHandle | undefined;

  const arm = () => {
    if (cancelled) return;
    const requestedMs = Math.min(remainingMs, sliceMs);
    const startedAt = now();
    const handle = schedule(() => {
      active = undefined;
      if (cancelled) return;
      const elapsedMs = now() - startedAt;
      if (!isTimerOverrun(elapsedMs, requestedMs, overrunThresholdMs)) {
        // Count actual elapsed time when slightly late within jitter; count the
        // requested slice when firing slightly early or under mocked setTimeout
        // with an unmocked Date clock.
        const awakeMs = elapsedMs > requestedMs ? elapsedMs : requestedMs;
        remainingMs = Math.max(0, remainingMs - awakeMs);
      }
      if (remainingMs <= 0) {
        cancelled = true;
        fn();
        return;
      }
      arm();
    }, requestedMs);
    if (cancelled) {
      handle.cancel();
    } else {
      active = handle;
    }
  };

  arm();

  return {
    cancel() {
      cancelled = true;
      active?.cancel();
      active = undefined;
    },
  };
}
