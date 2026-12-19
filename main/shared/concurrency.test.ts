import assert from "node:assert/strict";
import test from "node:test";
import { clampConcurrency, mapWithConcurrency } from "./concurrency.js";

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

test("mapWithConcurrency returns an empty array for empty input without calling worker", async () => {
  let called = 0;
  const results: number[] = await mapWithConcurrency([], 4, async (item: number) => {
    called += 1;
    return item * 2;
  });
  assert.deepEqual(results, []);
  assert.equal(called, 0);
});

test("mapWithConcurrency preserves input index order and passes (item, index)", async () => {
  const items = ["a", "b", "c", "d"];
  const delays = [30, 5, 20, 1];
  const results: string[] = await mapWithConcurrency(items, 4, async (item, index) => {
    await new Promise((resolve) => setTimeout(resolve, delays[index]));
    return `${index}:${item}`;
  });
  assert.deepEqual(results, ["0:a", "1:b", "2:c", "3:d"]);
});

test("mapWithConcurrency enforces the maximum concurrency cap", async () => {
  let inFlight = 0;
  let maxInFlight = 0;
  const items = [1, 2, 3, 4, 5, 6, 7, 8];

  const results = await mapWithConcurrency(items, 3, async (item) => {
    inFlight += 1;
    maxInFlight = Math.max(maxInFlight, inFlight);
    await new Promise((resolve) => setTimeout(resolve, 10));
    inFlight -= 1;
    return item * 10;
  });

  assert.equal(maxInFlight, 3);
  assert.deepEqual(results, [10, 20, 30, 40, 50, 60, 70, 80]);
});

test("mapWithConcurrency clamps invalid concurrency limits to at least 1", async () => {
  for (const invalidLimit of [0, -3, 0.2, Number.NaN, Number.POSITIVE_INFINITY]) {
    let inFlight = 0;
    let maxInFlight = 0;
    const results = await mapWithConcurrency([1, 2, 3], invalidLimit, async (item) => {
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      await new Promise((resolve) => setTimeout(resolve, 5));
      inFlight -= 1;
      return item + 1;
    });
    assert.equal(maxInFlight, 1);
    assert.deepEqual(results, [2, 3, 4]);
  }
});

test("mapWithConcurrency propagates worker rejections", async () => {
  const boom = new Error("worker failed");
  await assert.rejects(
    mapWithConcurrency([1, 2, 3, 4], 2, async (item) => {
      if (item === 3) throw boom;
      return item;
    }),
    boom,
  );
});

test("mapWithConcurrency stops starting new items when shouldStop returns true", async () => {
  const started: number[] = [];
  let stop = false;

  const results: Array<number | undefined> = await mapWithConcurrency(
    [0, 1, 2, 3, 4],
    1,
    async (item) => {
      started.push(item);
      if (item === 1) stop = true;
      return item * 10;
    },
    () => stop,
  );

  assert.deepEqual(started, [0, 1]);
  assert.deepEqual(results, [0, 10, undefined, undefined, undefined]);
});
