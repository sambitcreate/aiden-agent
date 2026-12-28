// Bounded-concurrency async array mapper.
// Pure and Electron-free so both desktop main services and the headless CLI can use it.

export interface MapWithConcurrencyOptions {
  signal?: AbortSignal;
  shouldStop?: () => boolean;
}

export function clampConcurrency(value: number | undefined, fallback: number): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return fallback;
  return Math.max(1, Math.floor(value));
}

function normalizeConcurrency(concurrency: number, itemCount: number): number {
  if (!Number.isFinite(concurrency)) {
    return concurrency > 0 ? itemCount : 1;
  }
  return Math.max(1, Math.floor(concurrency));
}

/**
 * Run an async mapper over `items` with at most `concurrency` operations in
 * flight, preserving input index order. When `signal?.aborted` or
 * `shouldStop?.()` becomes true, workers stop picking up new items and leave
 * unstarted slots `undefined`.
 */
export function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  mapper: (item: T, index: number) => Promise<R>,
): Promise<R[]>;
export function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  mapper: (item: T, index: number) => Promise<R>,
  options: MapWithConcurrencyOptions | (() => boolean),
): Promise<Array<R | undefined>>;
export async function mapWithConcurrency<T, R>(
  items: readonly T[],
  concurrency: number,
  mapper: (item: T, index: number) => Promise<R>,
  optionsOrShouldStop?: MapWithConcurrencyOptions | (() => boolean),
): Promise<Array<R | undefined>> {
  const results = Array.from({ length: items.length }, (): R | undefined => undefined);
  if (items.length === 0) return results;

  const limit = Math.min(normalizeConcurrency(concurrency, items.length), items.length);
  const options =
    typeof optionsOrShouldStop === "function"
      ? { shouldStop: optionsOrShouldStop }
      : optionsOrShouldStop;
  const isStopped = () => Boolean(options?.signal?.aborted || options?.shouldStop?.());
  let nextIndex = 0;
  let failed = false;

  async function runWorker(): Promise<void> {
    while (!failed) {
      if (isStopped()) return;
      const index = nextIndex;
      if (index >= items.length) return;
      nextIndex = index + 1;
      try {
        results[index] = await mapper(items[index]!, index);
      } catch (error) {
        failed = true;
        throw error;
      }
    }
  }

  await Promise.all(Array.from({ length: limit }, () => runWorker()));
  return results;
}
