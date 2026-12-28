import test from "node:test";
import assert from "node:assert/strict";
import { KeyedQueue } from "./src/keyed_queue.js";
import { CacheStore } from "./src/cache_store.js";
import { WorkerPool } from "./src/worker_pool.js";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

test("KeyedQueue handles errors without blocking subsequent tasks or leaking map entries", async () => {
  const q = new KeyedQueue();
  let running = 0;
  let overlap = false;
  const p1 = q.enqueue("k", async () => {
    running++;
    await sleep(15);
    running--;
    throw new Error("boom");
  });
  const p2 = q.enqueue("k", async () => {
    running++;
    if (running > 1) overlap = true;
    await sleep(30);
    running--;
    return "ok2";
  });
  await assert.rejects(p1, /boom/);
  const p3 = q.enqueue("k", async () => {
    running++;
    if (running > 1) overlap = true;
    await sleep(10);
    running--;
    return "ok3";
  });
  assert.deepEqual(await Promise.all([p2, p3]), ["ok2", "ok3"]);
  assert.equal(overlap, false);
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(q.tails.size, 0);
});

test("CacheStore stale load cannot populate cache when invalidated without replacement", async () => {
  const cache = new CacheStore();
  let finish;
  const deferred = new Promise((r) => {
    finish = r;
  });
  const p = cache.getOrLoad("x", () => deferred);
  await Promise.resolve();
  cache.invalidate("x");
  finish("old");
  await p;
  assert.equal(cache.get("x"), undefined);
});

test("WorkerPool.drain resolves after rejected tasks and never exceeds concurrency", async () => {
  const pool = new WorkerPool(2);
  let active = 0;
  let maxActive = 0;
  const settled = [];
  const tasks = [];
  for (let i = 0; i < 6; i++) {
    tasks.push(
      pool
        .submit(async () => {
          active++;
          maxActive = Math.max(maxActive, active);
          await sleep(15);
          active--;
          if (i === 2) throw new Error("fail-2");
          settled.push(i);
        })
        .catch(() => settled.push("err-2")),
    );
  }
  await pool.drain();
  await Promise.all(tasks);
  assert.equal(maxActive, 2);
  assert.equal(settled.length, 6);
});
