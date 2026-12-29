import { test } from "node:test";
import assert from "node:assert/strict";
import { fetchAll } from "./src/fetchAll.js";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
test("order", async () => {
  const out = await fetchAll(
    [50, 5, 30, 1, 20],
    async (ms) => {
      await sleep(ms);
      return ms * 2;
    },
    2,
  );
  assert.deepEqual(out, [100, 10, 60, 2, 40]);
});
test("limit", async () => {
  let cur = 0,
    max = 0;
  await fetchAll(
    Array.from({ length: 20 }, (_, i) => i),
    async () => {
      cur++;
      max = Math.max(max, cur);
      await sleep(5);
      cur--;
    },
    3,
  );
  assert.equal(max, 3);
});
test("rejects", async () => {
  await assert.rejects(
    fetchAll(
      [1, 2, 3],
      async (x) => {
        await sleep(5);
        if (x === 2) throw new Error("boom");
        return x;
      },
      2,
    ),
    /boom/,
  );
});
test("empty", async () => assert.deepEqual(await fetchAll([], async (x) => x), []));
