import { randomUUID } from "node:crypto";
import { HEARTBEAT_MS } from "./contract.js";
import { DurableJobService } from "./service.js";

/** Event-driven wake + lease deadline scheduler; no renderer, Remote or Pi singleton imports. */
export class DurableJobWorker {
  readonly owner = randomUUID();
  private timer?: ReturnType<typeof setTimeout>;
  private started = false;
  private stopping = false;
  private ticking = false;
  private removeStoreListener?: () => void;
  /**
   * Every unsettled attempt; stop() waits on these, a later tick never does. A cancel releases
   * the lease at once, so a job can be reclaimed while its earlier attempt is still settling.
   */
  private active = new Set<{ jobId: string; controller: AbortController; done: Promise<void> }>();
  constructor(
    private readonly service: DurableJobService,
    private readonly onError: (error: unknown) => void,
  ) {}

  start(): void {
    if (this.started) return;
    this.started = true;
    this.stopping = false;
    this.removeStoreListener = this.service.store.onChange(() => {
      this.wake();
    });
    this.wake();
  }

  /** Schedule an immediate claim pass when active or retrying jobs change state. */
  wake(): void {
    if (!this.started || this.stopping) return;
    this.schedule(0);
  }

  private schedule(overrideDelayMs?: number): void {
    if (!this.started || this.stopping) return;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    let delayMs: number;
    if (overrideDelayMs !== undefined) {
      delayMs = Math.max(0, overrideDelayMs);
    } else {
      let wake: { now: number; wakeAt: number | null };
      try {
        wake = this.service.store.nextWakeState();
      } catch (error) {
        this.onError(error);
        return;
      }
      if (wake.wakeAt === null) return;
      delayMs = Math.max(0, Math.min(60_000, wake.wakeAt - wake.now));
    }
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.pump();
    }, delayMs);
    this.timer.unref?.();
  }

  private async pump(): Promise<void> {
    if (!this.started || this.stopping || this.ticking) return;
    this.ticking = true;
    try {
      await this.tick();
    } catch (error) {
      this.onError(error);
    } finally {
      this.ticking = false;
      this.schedule();
    }
  }

  /**
   * Claim what the store admits now and resolve once those jobs settle.
   * Claiming is synchronous, so a later tick claims more while earlier jobs
   * still run; only the store's transactional cap limits concurrency.
   */
  async tick(): Promise<void> {
    if (this.stopping) return;
    const claimed: Promise<void>[] = [];
    // Store admission is transactional across workers, including the global cap.
    for (let index = 0; index < 16 && !this.stopping; index++) {
      let claim;
      try {
        claim = this.service.store.claim(this.owner);
      } catch (error) {
        this.onError(error);
        break;
      }
      if (!claim) break;
      const jobId = claim.job.id;
      const controller = new AbortController();
      const heartbeat = setInterval(() => {
        try {
          this.service.store.heartbeat(claim.lease);
        } catch {
          controller.abort();
        }
      }, HEARTBEAT_MS);
      const entry: { jobId: string; controller: AbortController; done: Promise<void> } = {
        jobId,
        controller,
        done: this.service
          .run(claim.lease, controller.signal)
          .catch(this.onError)
          .finally(() => {
            clearInterval(heartbeat);
            this.active.delete(entry);
            this.schedule();
          }),
      };
      this.active.add(entry);
      claimed.push(entry.done);
    }
    if (this.started && !this.stopping) {
      this.schedule();
    }
    await Promise.all(claimed);
  }
  /** Call after a committed control to promptly abort its exact old attempt. */
  notifyControl(jobId: string): void {
    for (const entry of this.active) if (entry.jobId === jobId) entry.controller.abort();
  }

  /** Bounded shutdown; false retains live reservations until runtime settlement. */
  async stop(timeoutMs = 2_000): Promise<boolean> {
    if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 0 || timeoutMs > 30_000)
      throw new Error("Invalid job shutdown deadline.");
    this.started = false;
    this.stopping = true;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    this.removeStoreListener?.();
    this.removeStoreListener = undefined;
    const running = [...this.active.values()];
    for (const { controller } of running) controller.abort();
    if (running.length === 0) return true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        Promise.all(running.map(({ done }) => done)).then(() => true),
        new Promise<false>((resolve) => {
          timer = setTimeout(() => resolve(false), timeoutMs);
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
  }
}
