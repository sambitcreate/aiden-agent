export type SubagentDeployment = "hosted" | "local";
export type SubagentConcurrencyLane = "foreground" | "background";

export const MAX_QUEUED_SUBAGENT_CHILDREN = 32;
export const DEFAULT_BACKGROUND_HOSTED_CONCURRENCY = 4;

export interface SubagentConcurrencyLimits extends Record<SubagentDeployment, number> {
  backgroundHosted?: number;
}

interface Waiter {
  deployment: SubagentDeployment;
  lane: SubagentConcurrencyLane;
  signal?: AbortSignal;
  resolve(release: () => void): void;
  reject(error: Error): void;
  onAbort?: () => void;
}

/**
 * App-wide subagent concurrency gate.
 * Foreground keeps `{ hosted: 2, local: 1 }`; background gets bounded hosted
 * parallelism while sharing the single `local: 1` slot with foreground priority.
 */
export class SubagentConcurrencyGate {
  private readonly limits: {
    foregroundHosted: number;
    backgroundHosted: number;
    local: number;
  };
  private readonly active = {
    foregroundHosted: 0,
    backgroundHosted: 0,
    local: 0,
  };
  private readonly queue: Waiter[] = [];
  private closed = false;

  constructor(
    limits: SubagentConcurrencyLimits = {
      hosted: 2,
      local: 1,
      backgroundHosted: DEFAULT_BACKGROUND_HOSTED_CONCURRENCY,
    },
    private readonly maxQueued = MAX_QUEUED_SUBAGENT_CHILDREN,
  ) {
    if (!Number.isInteger(maxQueued) || maxQueued < 1 || maxQueued > 1_024) {
      throw new Error("Invalid subagent concurrency queue limit.");
    }
    if (
      !Number.isFinite(limits.hosted) ||
      limits.hosted < 1 ||
      !Number.isFinite(limits.local) ||
      limits.local < 1 ||
      (limits.backgroundHosted !== undefined &&
        (!Number.isFinite(limits.backgroundHosted) || limits.backgroundHosted < 1))
    ) {
      throw new Error("Invalid subagent concurrency slot limit.");
    }
    const foregroundHosted = Math.max(
      1,
      Math.min(MAX_QUEUED_SUBAGENT_CHILDREN, Math.floor(limits.hosted)),
    );
    const local = Math.max(1, Math.min(MAX_QUEUED_SUBAGENT_CHILDREN, Math.floor(limits.local)));
    const backgroundHosted = Math.max(
      1,
      Math.min(
        MAX_QUEUED_SUBAGENT_CHILDREN,
        Math.floor(
          limits.backgroundHosted ??
            Math.max(DEFAULT_BACKGROUND_HOSTED_CONCURRENCY, foregroundHosted),
        ),
      ),
    );
    this.limits = { foregroundHosted, backgroundHosted, local };
  }

  get activeCount(): number {
    return this.active.foregroundHosted + this.active.backgroundHosted + this.active.local;
  }

  get queuedCount(): number {
    return this.queue.length;
  }

  private hasSlot(waiter: Waiter): boolean {
    if (waiter.deployment === "local") return this.active.local < this.limits.local;
    return waiter.lane === "background"
      ? this.active.backgroundHosted < this.limits.backgroundHosted
      : this.active.foregroundHosted < this.limits.foregroundHosted;
  }

  private claimSlot(waiter: Waiter): () => void {
    if (waiter.deployment === "local") {
      this.active.local += 1;
    } else if (waiter.lane === "background") {
      this.active.backgroundHosted += 1;
    } else {
      this.active.foregroundHosted += 1;
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      if (waiter.deployment === "local") {
        this.active.local -= 1;
      } else if (waiter.lane === "background") {
        this.active.backgroundHosted -= 1;
      } else {
        this.active.foregroundHosted -= 1;
      }
      this.dispatch();
    };
  }

  private dispatchLane(lane: SubagentConcurrencyLane): void {
    for (let index = 0; index < this.queue.length; ) {
      const waiter = this.queue[index];
      if (!waiter) break;
      if (waiter.lane !== lane || !this.hasSlot(waiter)) {
        index += 1;
        continue;
      }
      this.queue.splice(index, 1);
      if (waiter.onAbort) waiter.signal?.removeEventListener("abort", waiter.onAbort);
      const release = this.claimSlot(waiter);
      waiter.resolve(release);
    }
  }

  private dispatch(): void {
    // Foreground always gets priority over background for shared `local: 1`.
    this.dispatchLane("foreground");
    this.dispatchLane("background");
  }

  acquire(
    deployment: SubagentDeployment,
    signal?: AbortSignal,
    lane: SubagentConcurrencyLane = "foreground",
  ): Promise<() => void> {
    if (this.closed) return Promise.reject(new Error("Subagent concurrency gate is closed."));
    if (signal?.aborted) {
      return Promise.reject(
        signal.reason instanceof Error ? signal.reason : new Error("Subagent task cancelled."),
      );
    }
    if (this.queue.length >= this.maxQueued) {
      return Promise.reject(new Error("The app-wide subagent queue limit was reached."));
    }
    return new Promise<() => void>((resolve, reject) => {
      const waiter: Waiter = { deployment, lane, signal, resolve, reject };
      const onAbort = () => {
        const index = this.queue.indexOf(waiter);
        if (index >= 0) this.queue.splice(index, 1);
        reject(
          signal?.reason instanceof Error ? signal.reason : new Error("Subagent task cancelled."),
        );
      };
      waiter.onAbort = onAbort;
      signal?.addEventListener("abort", onAbort, { once: true });
      this.queue.push(waiter);
      if (this.closed) {
        const index = this.queue.indexOf(waiter);
        if (index >= 0) this.queue.splice(index, 1);
        signal?.removeEventListener("abort", onAbort);
        reject(new Error("Subagent concurrency gate is closed."));
        return;
      }
      if (signal?.aborted) {
        onAbort();
        return;
      }
      this.dispatch();
    });
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    const error = new Error("Subagent concurrency gate is closed.");
    for (const waiter of this.queue.splice(0)) {
      if (waiter.onAbort) waiter.signal?.removeEventListener("abort", waiter.onAbort);
      waiter.reject(error);
    }
  }
}
