// Online-aware wake coordinator for scheduled routines after OS sleep.
//
// When a machine wakes from overnight sleep, Wi-Fi or Tailscale frequently
// takes a few seconds to reconnect. Running overdue catch-up routines at T+0
// causes avoidable transient network failures. This coordinator waits for two
// consecutive online reads (capped at a bounded deadline) before invoking the
// scheduler's overdue resume scan.

export interface ScheduleResumeWakeOptions {
  /** Called once the host is online (or the deadline elapses) after resume. */
  onReady: () => void | Promise<void>;
  /** Returns true when network connectivity appears available. */
  isOnline: () => boolean;
  /** Interval between consecutive connectivity probes (default 2s). */
  pollMs?: number;
  /** Consecutive online reads required before firing (default 2). */
  onlineReads?: number;
  /** Maximum wait before firing anyway (default 120s). */
  maxWaitMs?: number;
  now?: () => number;
}

export interface ScheduleResumeWake {
  /** Called on OS suspend to cancel any pending post-wake probe. */
  suspend(): void;
  /** Called on OS resume / unlock to wait for connectivity, then run catch-up. */
  resume(): void;
  /** Cancel timers on app shutdown. */
  dispose(): void;
}

export function createScheduleResumeWake(options: ScheduleResumeWakeOptions): ScheduleResumeWake {
  const pollMs = Math.max(10, options.pollMs ?? 2_000);
  const requiredReads = Math.max(1, options.onlineReads ?? 2);
  const maxWaitMs = Math.max(0, options.maxWaitMs ?? 120_000);
  const now = options.now ?? Date.now;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let generation = 0;
  let disposed = false;

  function clear(): void {
    generation += 1;
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function safeOnline(): boolean {
    try {
      return options.isOnline() === true;
    } catch {
      return true;
    }
  }

  function startProbe(): void {
    if (disposed) return;
    clear();
    const token = generation;
    const deadline = now() + maxWaitMs;
    let consecutive = 0;

    const step = () => {
      if (disposed || token !== generation) return;
      consecutive = safeOnline() ? consecutive + 1 : 0;
      if (consecutive >= requiredReads || now() >= deadline) {
        timer = undefined;
        void Promise.resolve(options.onReady()).catch(() => undefined);
        return;
      }
      timer = setTimeout(step, pollMs);
      timer.unref?.();
    };

    step();
  }

  return {
    suspend(): void {
      clear();
    },
    resume(): void {
      startProbe();
    },
    dispose(): void {
      disposed = true;
      clear();
    },
  };
}
