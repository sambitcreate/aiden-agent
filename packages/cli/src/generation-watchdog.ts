/** Provider/tool silence is bounded independently from the total generation lifetime. */
const INACTIVITY_MS = 5 * 60 * 1000;
const MAX_DURATION_MS = 6 * 60 * 60 * 1000;

export function createGenerationWatchdog(expired: (reason: "inactive" | "deadline") => void) {
  let disposed = false;
  let idle: ReturnType<typeof setTimeout> | undefined;
  const deadlineRef: { current?: ReturnType<typeof setTimeout> } = {};
  let holds = 0;
  const dispose = () => {
    disposed = true;
    clearTimeout(idle);
    clearTimeout(deadlineRef.current);
  };
  const expire = (reason: "inactive" | "deadline") => {
    if (disposed) return;
    dispose();
    expired(reason);
  };
  const armIdle = () => {
    clearTimeout(idle);
    idle = setTimeout(() => expire("inactive"), INACTIVITY_MS);
    idle.unref?.();
  };
  const startIdle = () => {
    if (!disposed && holds === 0) armIdle();
  };
  startIdle();
  deadlineRef.current = setTimeout(() => expire("deadline"), MAX_DURATION_MS);
  deadlineRef.current.unref?.();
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
      clearTimeout(idle);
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
