/**
 * Shared process-wide counting semaphore that bounds concurrent open file and
 * directory descriptors across all skill and Claude plugin discovery callers.
 */

export const SKILL_DISCOVERY_OPEN_FILE_PERMITS = 64;

export interface OpenFileSemaphoreStats {
  readonly permits: number;
  readonly inFlight: number;
  readonly peakInFlight: number;
  readonly acquisitions: number;
}

class CountingSemaphore {
  private readonly capacity: number;
  private active = 0;
  private peak = 0;
  private totalAcquisitions = 0;
  private readonly waiters: Array<() => void> = [];

  constructor(permits: number) {
    if (!Number.isFinite(permits) || permits < 1) {
      throw new RangeError(`Semaphore permits must be a positive finite number, got ${permits}`);
    }
    this.capacity = Math.floor(permits);
  }

  snapshot(): OpenFileSemaphoreStats {
    return {
      permits: this.capacity,
      inFlight: this.active,
      peakInFlight: this.peak,
      acquisitions: this.totalAcquisitions,
    };
  }

  async acquire(): Promise<void> {
    if (this.active < this.capacity) {
      this.active += 1;
      this.totalAcquisitions += 1;
      if (this.active > this.peak) this.peak = this.active;
      return;
    }
    await new Promise<void>((resolve) => {
      this.waiters.push(resolve);
    });
  }

  release(): void {
    const next = this.waiters.shift();
    if (next) {
      // Hand the permit directly to the next queued waiter so `active` stays at
      // capacity and newly arriving callers cannot barge past the ceiling.
      this.totalAcquisitions += 1;
      next();
      return;
    }
    if (this.active > 0) {
      this.active -= 1;
    }
  }

  async run<T>(fn: () => Promise<T>): Promise<T> {
    await this.acquire();
    try {
      return await fn();
    } finally {
      this.release();
    }
  }
}

let activeOpenFileSemaphore = new CountingSemaphore(SKILL_DISCOVERY_OPEN_FILE_PERMITS);

/**
 * Run an operation that opens a file or directory descriptor while holding one
 * permit from the shared skill-discovery open-file semaphore. Callers must close
 * their descriptor before returning and must not nest another permit acquisition
 * inside `fn`.
 */
export function withSkillDiscoveryOpenFilePermit<T>(fn: () => Promise<T>): Promise<T> {
  return activeOpenFileSemaphore.run(fn);
}

/**
 * Test-only seam to temporarily swap the module-level open-file semaphore with
 * a custom permit ceiling and inspect in-flight/peak counts.
 */
export async function withSkillDiscoveryOpenFileSemaphoreForTest<T>(
  permits: number,
  fn: (getStats: () => OpenFileSemaphoreStats) => Promise<T>,
): Promise<T> {
  const previous = activeOpenFileSemaphore;
  const scoped = new CountingSemaphore(permits);
  activeOpenFileSemaphore = scoped;
  try {
    return await fn(() => scoped.snapshot());
  } finally {
    activeOpenFileSemaphore = previous;
  }
}
