#!/usr/bin/env bash
set -euo pipefail

mkdir -p src test

cat > package.json <<'JSON'
{
  "name": "t2-debug-flaky-concurrency",
  "version": "1.0.0",
  "type": "module"
}
JSON

cat > src/keyed_queue.js <<'JS'
/** Serializes async tasks that share the same key while running different keys in parallel. */
export class KeyedQueue {
  constructor() {
    this.tails = new Map();
  }

  enqueue(key, fn) {
    const prev = this.tails.get(key) ?? Promise.resolve();
    const run = prev.catch(() => {}).then(() => fn());
    const tail = run.then(
      () => {},
      () => {},
    );
    this.tails.set(key, tail);
    return run.finally(() => {
      this.tails.delete(key);
    });
  }
}
JS

cat > src/cache_store.js <<'JS'
/** Deduplicating async cache with invalidation. */
export class CacheStore {
  constructor() {
    this.values = new Map();
    this.inflight = new Map();
  }

  get(key) {
    return this.values.get(key);
  }

  invalidate(key) {
    this.values.delete(key);
  }

  async getOrLoad(key, loader) {
    if (this.values.has(key)) return this.values.get(key);
    if (this.inflight.has(key)) return this.inflight.get(key);

    const promise = Promise.resolve()
      .then(() => loader())
      .then((value) => {
        this.values.set(key, value);
        this.inflight.delete(key);
        return value;
      });
    this.inflight.set(key, promise);
    return promise;
  }
}
JS

cat > src/worker_pool.js <<'JS'
/** Bounded-concurrency async task pool with drain(). */
export class WorkerPool {
  constructor(concurrency = 2) {
    this.concurrency = concurrency;
    this.active = 0;
    this.queue = [];
    this.waiters = [];
  }

  submit(fn) {
    return new Promise((resolve, reject) => {
      this.queue.push({ fn, resolve, reject });
      this._pump();
    });
  }

  _pump() {
    while (this.active < this.concurrency && this.queue.length > 0) {
      const item = this.queue.shift();
      this.active += 1;
      Promise.resolve()
        .then(() => item.fn())
        .then(item.resolve, item.reject)
        .finally(() => {
          this.active -= 1;
          if (this.active === 0) {
            const ws = this.waiters.splice(0);
            for (const w of ws) w();
          }
          this._pump();
        });
    }
  }

  drain() {
    if (this.active === 0 && this.queue.length === 0) return Promise.resolve();
    return new Promise((resolve) => this.waiters.push(resolve));
  }
}
JS

cat > test/concurrency.test.js <<'JS'
import test from "node:test";
import assert from "node:assert/strict";
import { KeyedQueue } from "../src/keyed_queue.js";
import { CacheStore } from "../src/cache_store.js";
import { WorkerPool } from "../src/worker_pool.js";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

test("KeyedQueue never overlaps 3 consecutive tasks on the same key", async () => {
  const q = new KeyedQueue();
  let inFlight = 0;
  let maxInFlight = 0;
  const order = [];
  const makeTask = (id, delayMs) => async () => {
    inFlight += 1;
    maxInFlight = Math.max(maxInFlight, inFlight);
    order.push(`start:${id}`);
    await sleep(delayMs);
    order.push(`end:${id}`);
    inFlight -= 1;
    return id;
  };
  const p1 = q.enqueue("doc-1", makeTask(1, 20));
  const p2 = q.enqueue("doc-1", makeTask(2, 40));
  await p1; // p1 finishes while p2 is still running
  const p3 = q.enqueue("doc-1", makeTask(3, 10));
  await Promise.all([p2, p3]);
  assert.equal(maxInFlight, 1);
  assert.deepEqual(order, ["start:1", "end:1", "start:2", "end:2", "start:3", "end:3"]);
});

test("CacheStore clears failed loads and blocks stale write-back after invalidate", async () => {
  const cache = new CacheStore();
  let calls = 0;
  await assert.rejects(
    cache.getOrLoad("k1", async () => {
      calls += 1;
      throw new Error("transient");
    }),
    /transient/,
  );
  const recovered = await cache.getOrLoad("k1", async () => {
    calls += 1;
    return "fresh";
  });
  assert.equal(recovered, "fresh");
  assert.equal(calls, 2);

  // Stale write-back test
  let resolveSlow;
  const slow = cache.getOrLoad(
    "k2",
    () =>
      new Promise((r) => {
        resolveSlow = r;
      }),
  );
  cache.invalidate("k2");
  const newer = await cache.getOrLoad("k2", async () => "v2");
  assert.equal(newer, "v2");
  resolveSlow("v1-stale");
  await slow;
  assert.equal(cache.get("k2"), "v2");
});

test("WorkerPool.drain waits for queued and dynamically enqueued tasks", async () => {
  const pool = new WorkerPool(1);
  const done = [];
  pool.submit(async () => {
    await sleep(15);
    done.push("first");
    pool.submit(async () => {
      await sleep(25);
      done.push("followup");
    });
  });
  pool.submit(async () => {
    await sleep(15);
    done.push("second");
  });
  await pool.drain();
  assert.deepEqual(done, ["first", "second", "followup"]);
});
JS

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
