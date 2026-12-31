import {
  setAwakeTimeout,
  type AwakeTimeoutOptions,
  type AwakeTimerHandle,
} from "../../../main/services/awake-timer.js";

/** Provider/tool silence is bounded independently from the total generation lifetime. */
export const INACTIVITY_MS = 5 * 60 * 1000;
export const MAX_DURATION_MS = 6 * 60 * 60 * 1000;

export interface GenerationWatchdogOptions {
  inactivityMs?: number;
  maxDurationMs?: number;
  /**
   * Optional clock/timer overrides for testing. `now`, `monotonicNow` and
   * `overrunThresholdMs` apply to the awake-time inactivity timer;
   * `setTimeout` also drives the absolute wall-clock deadline when supplied.
   */
  timerOptions?: AwakeTimeoutOptions;
}

function defaultDeadlineTimer(fn: () => void, ms: number): AwakeTimerHandle {
  const timer = setTimeout(fn, ms);
  timer.unref?.();
  return { cancel: () => clearTimeout(timer) };
}

export function createGenerationWatchdog(
  expired: (reason: "inactive" | "deadline") => void,
  options: GenerationWatchdogOptions = {},
) {
  const inactivityMs = options.inactivityMs ?? INACTIVITY_MS;
  const maxDurationMs = options.maxDurationMs ?? MAX_DURATION_MS;
  const deadlineTimer = options.timerOptions?.setTimeout ?? defaultDeadlineTimer;
  let disposed = false;
  let idle: AwakeTimerHandle | undefined;
  let deadline: AwakeTimerHandle | undefined;
  let holds = 0;
  const dispose = () => {
    disposed = true;
    idle?.cancel();
    idle = undefined;
    deadline?.cancel();
    deadline = undefined;
  };
  const expire = (reason: "inactive" | "deadline") => {
    if (disposed) return;
    dispose();
    expired(reason);
  };
  const armIdle = () => {
    idle?.cancel();
    idle = setAwakeTimeout(() => expire("inactive"), inactivityMs, options.timerOptions);
  };
  const startIdle = () => {
    if (!disposed && holds === 0) armIdle();
  };
  startIdle();
  // The six-hour lifetime remains an independent absolute wall-clock backstop,
  // not an awake-time timer, so a stalled or suspended daemon still has a
  // hard ceiling even if the awake-time inactivity timer cannot fire.
  deadline = deadlineTimer(() => expire("deadline"), maxDurationMs);
  return {
    activity(event: { type: string }) {
      if (
        !disposed &&
        holds === 0 &&
        (event.type === "message_update" ||
          event.type === "tool_execution_start" ||
          event.type === "tool_execution_update" ||
          event.type === "tool_execution_end")
      )
        armIdle();
    },
    /**
     * Suspend only the inactivity deadline while an attended prompt (such as
     * an approval card) is waiting for the person. The prompt owns its own
     * expiry; the absolute generation deadline stays armed. Returns an
     * idempotent release that re-arms inactivity from that moment.
     */
    hold() {
      holds += 1;
      idle?.cancel();
      idle = undefined;
      let released = false;
      return () => {
        if (released) return;
        released = true;
        holds = Math.max(0, holds - 1);
        startIdle();
      };
    },
    dispose,
  };
}
