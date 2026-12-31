// Shared awake-time timer utility for desktop and CLI runtimes.
//
// Plain `setTimeout` counts OS sleep/suspend time toward its deadline, so
// closing a laptop lid during an active turn or scheduled run causes watchdogs
// to fire immediately on wake. This module slices long timeouts into bounded
// intervals and measures awake time with a monotonic clock so suspended time
// does not consume awake timeout budgets.
//
// The monotonic clock (`performance.now()`) is the source of truth for awake
// elapsed time. It keeps advancing while the process is awake even when a
// timer fires late because the event loop is blocked, the CPU is throttled, or
// the wall clock steps (NTP), and pauses during OS suspend on macOS and Linux.
// That prevents sustained lateness from stalling a budget while still
// excluding suspend. Wall-clock elapsed time is used only to recognize early
// or mocked timer firing; when a caller injects only a wall clock for tests,
// an overrun beyond `overrunThresholdMs` credits just the requested slice so
// every fired slice makes progress instead of being discarded wholesale.
//
// Zero Electron dependencies: imported by both `main/services/bot-runtime/`
// and `packages/cli/src/`.

/** Maximum wall-clock duration of each underlying timer slice. */
export const DEFAULT_AWAKE_TIMER_SLICE_MS = 15_000;

/** Positive wall-clock overrun above this threshold is treated as OS sleep by the wall-only fallback. */
export const DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS = 2_000;

export interface AwakeTimerHandle {
  cancel(): void;
}

export interface AwakeTimerClock {
  /** Wall-clock milliseconds. Defaults to `Date.now()`. */
  now?(): number;
  /**
   * Monotonic milliseconds that pause while the OS is suspended (for example
   * `performance.now()`). Defaults to `performance.now()` when `now` is not
   * overridden; an injected `now` without `monotonicNow` uses the wall-only
   * fallback below.
   */
  monotonicNow?(): number;
  setTimeout?(fn: () => void, ms: number): AwakeTimerHandle;
}

export interface AwakeTimeoutOptions extends AwakeTimerClock {
  /** Maximum duration of each underlying timer slice. Defaults to 15_000 ms. */
  sliceMs?: number;
  /**
   * Wall-only fallback: a positive overrun above this threshold credits only
   * the requested slice instead of the whole wall jump. Ignored when a
   * monotonic clock is in use. Defaults to 2_000 ms.
   */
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

function defaultMonotonicNow(): number {
  if (typeof performance !== "undefined" && typeof performance.now === "function") {
    return performance.now();
  }
  return Number(process.hrtime.bigint()) / 1_000_000;
}

function defaultSetTimeout(fn: () => void, ms: number): AwakeTimerHandle {
  const timer = setTimeout(fn, ms);
  timer.unref?.();
  return { cancel: () => clearTimeout(timer) };
}

/**
 * Awake elapsed time from wall and monotonic clocks. Monotonic time counts
 * awake time directly: event-loop lateness and NTP wall steps still consume the
 * budget, while OS suspend (where the monotonic clock pauses) does not. When a
 * timer fires early or under mocked timers that do not advance either clock,
 * credit the requested slice.
 */
function monotonicAwakeElapsedMs(
  wallElapsedMs: number,
  monotonicElapsedMs: number,
  requestedMs: number,
): number {
  const wall = Number.isFinite(wallElapsedMs) ? wallElapsedMs : 0;
  const monotonic = Number.isFinite(monotonicElapsedMs) ? Math.max(0, monotonicElapsedMs) : 0;
  if (wall < requestedMs) return Math.max(monotonic, requestedMs);
  return monotonic;
}

/**
 * Wall-only fallback when the caller injected `now` without `monotonicNow`:
 * normal jitter counts actual elapsed time, but an overrun beyond the threshold
 * credits only the requested slice so sustained lateness still makes progress
 * (and a suspend-sized jump cannot discard the whole slice without bound).
 */
function wallOnlyAwakeElapsedMs(
  wallElapsedMs: number,
  requestedMs: number,
  overrunThresholdMs: number,
): number {
  const wall = Number.isFinite(wallElapsedMs) ? Math.max(0, wallElapsedMs) : 0;
  if (wall < requestedMs) return requestedMs;
  if (isTimerOverrun(wall, requestedMs, overrunThresholdMs)) return requestedMs;
  return wall;
}

/**
 * Schedule `fn` to run after `durationMs` of awake time.
 *
 * Long durations are sliced into bounded intervals (`sliceMs`). On each tick,
 * awake time is measured with the monotonic clock so positive wall-clock
 * overruns from OS suspend are excluded, while late timer firing from a loaded
 * or throttled process still advances the remaining awake budget. A fired
 * slice therefore always makes progress unless the process was genuinely
 * suspended.
 */
export function setAwakeTimeout(
  fn: () => void,
  durationMs: number,
  options: AwakeTimeoutOptions = {},
): AwakeTimerHandle {
  const wallNow = options.now ?? Date.now;
  const wallOnly = options.now !== undefined && options.monotonicNow === undefined;
  const monotonicNow = options.monotonicNow ?? defaultMonotonicNow;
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
    const startedWallAt = wallNow();
    const startedMonotonicAt = wallOnly ? 0 : monotonicNow();
    const handle = schedule(() => {
      active = undefined;
      if (cancelled) return;
      const wallElapsedMs = wallNow() - startedWallAt;
      const awakeElapsedMs = wallOnly
        ? wallOnlyAwakeElapsedMs(wallElapsedMs, requestedMs, overrunThresholdMs)
        : monotonicAwakeElapsedMs(wallElapsedMs, monotonicNow() - startedMonotonicAt, requestedMs);
      remainingMs = Math.max(0, remainingMs - awakeElapsedMs);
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
