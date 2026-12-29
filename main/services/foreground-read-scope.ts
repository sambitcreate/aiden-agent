/** A failed close cannot establish that the descriptor was released. */
export class ForegroundReadCleanupError extends Error {
  constructor(
    message: string,
    readonly cause: unknown,
  ) {
    super(message);
  }
}

export const DEFAULT_FOREGROUND_READ_LIMIT = 16;
export const READ_FILE_TIMEOUT_MS = 60_000;

export interface ForegroundReadRunOptions {
  /** Stable owner key (e.g. `bot:<id>`, `chat:<id>`, `workspace:<id>`) for stuck-read fencing. */
  ownerKey?: string;
}

interface QueuedForegroundRead {
  start(): void;
  rejectBusy(): void;
}

/**
 * Cancellation settles the caller, but cannot cancel an issued kernel syscall.
 * Keep a bounded owner until its original operation and all cleanup settle.
 */
export class ForegroundReadOperations {
  private active = 0;
  private quarantined = 0;
  private readonly waiters: QueuedForegroundRead[] = [];
  private readonly stalledByOwner = new Map<string, number>();

  constructor(private readonly limit = DEFAULT_FOREGROUND_READ_LIMIT) {}

  private drain(): void {
    while (this.active < this.limit && this.waiters.length > 0) {
      const next = this.waiters.shift()!;
      next.start();
    }
  }

  private rejectAllWaitersBusy(): void {
    while (this.waiters.length > 0) {
      this.waiters.shift()!.rejectBusy();
    }
  }

  run<T>(
    signal: AbortSignal | undefined,
    durationMs: number | undefined,
    operation: (signal: AbortSignal) => Promise<T>,
    timeoutResult: () => T,
    options?: ForegroundReadRunOptions,
  ): Promise<T> {
    if (signal?.aborted) return Promise.reject(signal.reason);
    const ownerKey = options?.ownerKey?.trim() || undefined;
    if (ownerKey && (this.stalledByOwner.get(ownerKey) ?? 0) > 0) {
      return Promise.reject(
        new Error(
          "A previous file read for this owner is still stalled; wait for it to finish before retrying.",
        ),
      );
    }
    if (this.quarantined >= this.limit) {
      return Promise.reject(new Error("Filesystem operations are busy; try again shortly."));
    }
    const controller = new AbortController();
    return new Promise<T>((resolve, reject) => {
      let settled = false;
      let started = false;
      let operationDone = false;
      let countedAsStalled = false;
      let waiter: QueuedForegroundRead | undefined;
      const removeWaiter = () => {
        if (!waiter) return;
        const index = this.waiters.indexOf(waiter);
        if (index !== -1) this.waiters.splice(index, 1);
        waiter = undefined;
      };
      const markStalled = () => {
        if (!ownerKey || !started || operationDone || countedAsStalled) return;
        countedAsStalled = true;
        this.stalledByOwner.set(ownerKey, (this.stalledByOwner.get(ownerKey) ?? 0) + 1);
      };
      const releaseStalled = () => {
        if (!ownerKey || !countedAsStalled) return;
        countedAsStalled = false;
        const next = (this.stalledByOwner.get(ownerKey) ?? 0) - 1;
        if (next <= 0) this.stalledByOwner.delete(ownerKey);
        else this.stalledByOwner.set(ownerKey, next);
      };
      const finish = (outcome: { result: T } | { error: unknown }) => {
        if (settled) return;
        settled = true;
        removeWaiter();
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        if ("error" in outcome) reject(outcome.error);
        else resolve(outcome.result);
      };
      const abort = () => {
        markStalled();
        controller.abort(signal?.reason);
        finish({ error: controller.signal.reason });
      };
      const timer =
        durationMs === undefined
          ? undefined
          : setTimeout(() => {
              markStalled();
              let outcome: { result: T } | { error: unknown };
              let abortReason: unknown = new Error("File search deadline reached.");
              try {
                outcome = { result: timeoutResult() };
              } catch (error) {
                outcome = { error };
                abortReason = error;
              }
              controller.abort(abortReason);
              finish(outcome);
            }, durationMs);
      signal?.addEventListener("abort", abort, { once: true });
      if (signal?.aborted) {
        abort();
        return;
      }
      const start = () => {
        waiter = undefined;
        if (settled) return;
        if (ownerKey && (this.stalledByOwner.get(ownerKey) ?? 0) > 0) {
          finish({
            error: new Error(
              "A previous file read for this owner is still stalled; wait for it to finish before retrying.",
            ),
          });
          return;
        }
        started = true;
        this.active++;
        // Both handlers remain installed after caller settlement. Late failures
        // are observed and never produce a second result or release capacity early.
        void Promise.resolve()
          .then(() => {
            controller.signal.throwIfAborted();
            return operation(controller.signal);
          })
          .then(
            (result) => {
              operationDone = true;
              this.active--;
              releaseStalled();
              this.drain();
              finish({ result });
            },
            (error: unknown) => {
              if (error instanceof ForegroundReadCleanupError) {
                markStalled();
                operationDone = true;
                this.quarantined++;
                if (this.quarantined >= this.limit) this.rejectAllWaitersBusy();
              } else {
                operationDone = true;
                this.active--;
                releaseStalled();
                this.drain();
              }
              finish({ error });
            },
          );
      };
      if (this.active < this.limit) {
        start();
      } else {
        waiter = {
          start,
          rejectBusy: () =>
            finish({ error: new Error("Filesystem operations are busy; try again shortly.") }),
        };
        this.waiters.push(waiter);
      }
    });
  }
}

export const sharedForegroundReads = new ForegroundReadOperations();

export async function closeForegroundResource(resource: { close(): Promise<void> }): Promise<void> {
  try {
    await resource.close();
  } catch (error) {
    throw new ForegroundReadCleanupError(
      "Filesystem cleanup failed; capacity remains reserved.",
      error,
    );
  }
}
