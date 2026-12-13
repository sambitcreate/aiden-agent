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
  /** Optional clock/timer overrides for the awake-time timers (for testing). */
  timerOptions?: AwakeTimeoutOptions;
}

export function createGenerationWatchdog(
  expired: (reason: "inactive" | "deadline") => void,
  options: GenerationWatchdogOptions = {},
) {
  const inactivityMs = options.inactivityMs ?? INACTIVITY_MS;
  const maxDurationMs = options.maxDurationMs ?? MAX_DURATION_MS;
  let disposed = false;
  let idle: AwakeTimerHandle | undefined;
  let deadline: AwakeTimerHandle | undefined;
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
  armIdle();
  deadline = setAwakeTimeout(() => expire("deadline"), maxDurationMs, options.timerOptions);
  return {
    activity(event: { type: string }) {
      if (
        !disposed &&
        (event.type === "message_update" ||
          event.type === "tool_execution_start" ||
          event.type === "tool_execution_update" ||
          event.type === "tool_execution_end")
      )
        armIdle();
    },
    dispose,
  };
}
