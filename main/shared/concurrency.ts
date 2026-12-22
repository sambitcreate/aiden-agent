// Bounded-concurrency async array mapper.
// Pure and Electron-free so both desktop main services and the headless CLI can use it.

export function clampConcurrency(value: number | undefined, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  return Math.max(1, Math.floor(value));
}

/**
 * Run an async mapper over `items` with at most `concurrency` operations in
 * flight, preserving input index order. When `shouldStop` returns true, workers
 * stop picking up new items and leave unstarted slots `undefined`.
 */
export function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T, index: number) => Promise<R>,
): Promise<R[]>;
export function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T, index: number) => Promise<R>,
  shouldStop: () => boolean,
): Promise<Array<R | undefined>>;
export function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T, index: number) => Promise<R>,
  shouldStop?: () => boolean,
): Promise<Array<R | undefined>>;
export async function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  worker: (item: T, index: number) => Promise<R>,
  shouldStop?: () => boolean,
): Promise<Array<R | undefined>> {
  if (items.length === 0) return [];
  const results = new Array<R | undefined>(items.length).fill(undefined);
  const limit = Math.min(clampConcurrency(concurrency, 1), items.length);
  let nextIndex = 0;
  async function runWorker(): Promise<void> {
    while (true) {
      if (shouldStop?.()) return;
      const index = nextIndex;
      if (index >= items.length) return;
      nextIndex = index + 1;
      results[index] = await worker(items[index]!, index);
    }
  }
  await Promise.all(Array.from({ length: limit }, () => runWorker()));
  return results;
}
