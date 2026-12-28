import assert from "node:assert/strict";
import test from "node:test";
import { clampConcurrency, mapWithConcurrency } from "./concurrency.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("clampConcurrency clamps positive, zero, negative, fractional, and non-finite inputs", () => {
  assert.equal(clampConcurrency(4, 1), 4);
  assert.equal(clampConcurrency(3.9, 1), 3);
  assert.equal(clampConcurrency(0.5, 8), 1);
  assert.equal(clampConcurrency(0, 8), 1);
  assert.equal(clampConcurrency(-5, 8), 1);
  assert.equal(clampConcurrency(Number.NaN, 8), 8);
  assert.equal(clampConcurrency(Number.POSITIVE_INFINITY, 8), 8);
  assert.equal(clampConcurrency(Number.NEGATIVE_INFINITY, 8), 8);
  assert.equal(clampConcurrency(undefined, 8), 8);
});

test("mapWithConcurrency returns empty array for empty input", async () => {
  let called = 0;
  const result: number[] = await mapWithConcurrency([], 4, async () => {
    called += 1;
    return 1;
  });
  assert.deepEqual(result, []);
  assert.equal(called, 0);
});

test("mapWithConcurrency enforces concurrency cap and preserves input index order", async () => {
  const items = [0, 1, 2, 3, 4, 5, 6];
  const gates = items.map(() => deferred<string>());
  let inFlight = 0;
  let maxInFlight = 0;
  const started: number[] = [];

  const pending = mapWithConcurrency(items, 4, async (item, index) => {
    assert.equal(item, index);
    started.push(item);
    inFlight += 1;
    maxInFlight = Math.max(maxInFlight, inFlight);
    try {
      return await gates[item]!.promise;
    } finally {
      inFlight -= 1;
    }
  });

  // First 4 items should start immediately and no more until one finishes.
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [0, 1, 2, 3]);
  assert.equal(inFlight, 4);
  assert.equal(maxInFlight, 4);

  // Resolve out of order: 3, then 1, then 0, then 2, then the rest in reverse.
  gates[3]!.resolve("r3");
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [0, 1, 2, 3, 4]);
  assert.equal(maxInFlight, 4);

  gates[1]!.resolve("r1");
  gates[0]!.resolve("r0");
  gates[2]!.resolve("r2");
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [0, 1, 2, 3, 4, 5, 6]);
  assert.equal(maxInFlight, 4);

  gates[6]!.resolve("r6");
  gates[5]!.resolve("r5");
  gates[4]!.resolve("r4");

  const results: string[] = await pending;
  assert.deepEqual(results, ["r0", "r1", "r2", "r3", "r4", "r5", "r6"]);
});

test("mapWithConcurrency normalizes non-positive, fractional, and non-finite concurrency values", async () => {
  for (const serialLimit of [0, -3, 0.2, Number.NaN, Number.NEGATIVE_INFINITY]) {
    let maxInFlight = 0;
    let inFlight = 0;

    const serialResult = await mapWithConcurrency([1, 2, 3], serialLimit, async (n) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((resolve) => setTimeout(resolve, 5));
      inFlight -= 1;
      return n * 2;
    });
    assert.deepEqual(serialResult, [2, 4, 6]);
    assert.equal(maxInFlight, 1);
  }

  const unboundedResult = await mapWithConcurrency(
    [1, 2, 3],
    Number.POSITIVE_INFINITY,
    async (n) => n + 1,
  );
  assert.deepEqual(unboundedResult, [2, 3, 4]);
});

test("mapWithConcurrency propagates errors and stops scheduling new items", async () => {
  const started: number[] = [];
  const gates = [deferred<void>(), deferred<void>()];

  const pending = mapWithConcurrency([0, 1, 2, 3, 4], 2, async (item) => {
    started.push(item);
    if (item === 0) {
      await gates[0]!.promise;
      throw new Error("boom-0");
    }
    if (item === 1) {
      await gates[1]!.promise;
      return "ok-1";
    }
    return `ok-${item}`;
  });

  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [0, 1]);

  gates[0]!.resolve();
  gates[1]!.resolve();

  await assert.rejects(pending, /boom-0/u);
  assert.deepEqual(started, [0, 1]);
});

test("mapWithConcurrency stops picking up new items when AbortSignal aborts", async () => {
  const controller = new AbortController();
  const started: number[] = [];
  const gates = [deferred<string>(), deferred<string>()];

  const pending = mapWithConcurrency(
    [0, 1, 2, 3, 4],
    2,
    async (item) => {
      started.push(item);
      if (item < 2) {
        return await gates[item]!.promise;
      }
      return `r${item}`;
    },
    { signal: controller.signal },
  );

  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(started, [0, 1]);

  controller.abort();
  gates[0]!.resolve("r0");
  gates[1]!.resolve("r1");

  const results = await pending;
  assert.deepEqual(started, [0, 1]);
  assert.deepEqual(results, ["r0", "r1", undefined, undefined, undefined]);
});

test("mapWithConcurrency skips all items when already aborted or shouldStop returns true", async () => {
  const controller = new AbortController();
  controller.abort();
  let calls = 0;

  const abortedResults = await mapWithConcurrency(
    [1, 2, 3],
    2,
    async (n) => {
      calls += 1;
      return n;
    },
    { signal: controller.signal },
  );
  assert.equal(calls, 0);
  assert.deepEqual(abortedResults, [undefined, undefined, undefined]);

  let stop = false;
  const started: number[] = [];
  const stoppedResults = await mapWithConcurrency(
    [0, 1, 2, 3],
    1,
    async (n) => {
      started.push(n);
      if (n === 1) stop = true;
      return `v${n}`;
    },
    { shouldStop: () => stop },
  );
  assert.deepEqual(started, [0, 1]);
  assert.deepEqual(stoppedResults, ["v0", "v1", undefined, undefined]);

  let stopFn = false;
  const startedConcurrent: number[] = [];
  const gates = [deferred<number>(), deferred<number>()];
  const pendingConcurrent: Promise<Array<number | undefined>> = mapWithConcurrency(
    [0, 1, 2, 3, 4],
    2,
    async (n) => {
      startedConcurrent.push(n);
      if (n < 2) {
        return await gates[n]!.promise;
      }
      return n * 10;
    },
    () => stopFn,
  );
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(startedConcurrent, [0, 1]);

  stopFn = true;
  gates[0]!.resolve(0);
  gates[1]!.resolve(10);

  const fnStoppedResults = await pendingConcurrent;
  assert.deepEqual(startedConcurrent, [0, 1]);
  assert.deepEqual(fnStoppedResults, [0, 10, undefined, undefined, undefined]);
});
