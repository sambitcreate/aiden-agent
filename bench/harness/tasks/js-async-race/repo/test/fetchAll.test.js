import { test } from "node:test";
import assert from "node:assert/strict";
import { fetchAll } from "../src/fetchAll.js";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
test("order", async () => {
  const out = await fetchAll(
    [30, 10, 20],
    async (ms) => {
      await sleep(ms);
      return ms;
    },
    3,
  );
  assert.deepEqual(out, [30, 10, 20]);
});
