import assert from "node:assert/strict";
import { test } from "node:test";
import { createPostTurnSettlementQueue } from "./post-turn-settlement-queue.js";

test("post-turn settlement queue serializes tasks per chatId while allowing cross-chat concurrency", async () => {
  const queue = createPostTurnSettlementQueue({ sleep: async () => undefined });
  const order: string[] = [];

  let releaseFirstChatA!: () => void;
  const firstChatAGate = new Promise<void>((resolve) => {
    releaseFirstChatA = resolve;
  });

  let chatBStarted!: () => void;
  const chatBStartedPromise = new Promise<void>((resolve) => {
    chatBStarted = resolve;
  });

  queue.enqueue("chat-a", "a-1", async () => {
    order.push("a-1:start");
    await firstChatAGate;
    order.push("a-1:end");
  });
  queue.enqueue("chat-a", "a-2", async () => {
    order.push("a-2:start");
    order.push("a-2:end");
  });
  queue.enqueue("chat-b", "b-1", async () => {
    order.push("b-1:start");
    chatBStarted();
    order.push("b-1:end");
  });

  await chatBStartedPromise;
  // chat-b should proceed without waiting for chat-a, while a-2 waits for a-1.
  assert.ok(order.includes("b-1:start"));
  assert.ok(!order.includes("a-2:start"));

  releaseFirstChatA();
  await queue.flushAll();

  assert.equal(order.indexOf("a-1:end") < order.indexOf("a-2:start"), true);
  assert.equal(queue.pendingCount(), 0);
});

test("post-turn settlement queue retries transient failures with exponential backoff up to maxRetries", async () => {
  const sleeps: number[] = [];
  const retries: Array<{ attempt: number; delayMs: number; label: string }> = [];
  const exhausted: string[] = [];

  const queue = createPostTurnSettlementQueue({
    maxRetries: 5,
    baseDelayMs: 100,
    maxDelayMs: 5_000,
    sleep: async (ms) => {
      sleeps.push(ms);
    },
    onRetry: (ctx) => {
      retries.push({ attempt: ctx.attempt, delayMs: ctx.delayMs, label: ctx.label });
    },
    onExhausted: (ctx) => {
      exhausted.push(ctx.label);
    },
  });

  let attempts = 0;
  queue.enqueue("chat-retry", "flaky-commit", async () => {
    attempts += 1;
    if (attempts < 4) {
      throw new Error(`transient-${attempts}`);
    }
  });

  await queue.drainChat("chat-retry");

  assert.equal(attempts, 4);
  assert.deepEqual(sleeps, [100, 200, 400]);
  assert.deepEqual(retries, [
    { attempt: 1, delayMs: 100, label: "flaky-commit" },
    { attempt: 2, delayMs: 200, label: "flaky-commit" },
    { attempt: 3, delayMs: 400, label: "flaky-commit" },
  ]);
  assert.deepEqual(exhausted, []);
});

test("post-turn settlement queue reports exhaustion after 5 retries and continues subsequent tasks", async () => {
  const sleeps: number[] = [];
  const exhausted: Array<{ chatId: string; label: string; attempts: number }> = [];
  const executed: string[] = [];

  const queue = createPostTurnSettlementQueue({
    maxRetries: 5,
    baseDelayMs: 100,
    maxDelayMs: 5_000,
    sleep: async (ms) => {
      sleeps.push(ms);
    },
    onExhausted: (ctx) => {
      exhausted.push({ chatId: ctx.chatId, label: ctx.label, attempts: ctx.attempts });
    },
  });

  queue.enqueue("chat-fail", "always-fails", async () => {
    throw new Error("permanent failure");
  });
  queue.enqueue("chat-fail", "next-task", async () => {
    executed.push("next-task");
  });

  await queue.drainChat("chat-fail");

  // 1 initial attempt + 5 retries = 6 total attempts, 5 backoff sleeps.
  assert.deepEqual(sleeps, [100, 200, 400, 800, 1_600]);
  assert.deepEqual(exhausted, [{ chatId: "chat-fail", label: "always-fails", attempts: 6 }]);
  assert.deepEqual(executed, ["next-task"]);
  assert.equal(queue.pendingCount("chat-fail"), 0);
});

test("drainChat expedites pending retry backoff so deletion/transfer/shutdown does not stall", async () => {
  let attempt = 0;
  let abortedWait = false;

  const queue = createPostTurnSettlementQueue({
    maxRetries: 3,
    baseDelayMs: 30_000,
    sleep: (ms, signal) =>
      new Promise<void>((resolve) => {
        if (signal?.aborted) {
          abortedWait = true;
          resolve();
          return;
        }
        const timer = setTimeout(resolve, ms);
        signal?.addEventListener(
          "abort",
          () => {
            abortedWait = true;
            clearTimeout(timer);
            resolve();
          },
          { once: true },
        );
      }),
  });

  let firstAttemptFailed!: () => void;
  const failedOnce = new Promise<void>((resolve) => {
    firstAttemptFailed = resolve;
  });

  queue.enqueue("chat-drain", "delayed-retry", async () => {
    attempt += 1;
    if (attempt === 1) {
      firstAttemptFailed();
      throw new Error("retry me");
    }
  });

  await failedOnce;
  const start = Date.now();
  await queue.drainChat("chat-drain");
  const elapsed = Date.now() - start;

  assert.equal(abortedWait, true);
  assert.equal(attempt, 2);
  assert.ok(elapsed < 5_000, `expected expedited drain, took ${elapsed}ms`);
});

test("drainChat enforces a bounded deadline on hung tasks and cleans up waiters cleanly", async () => {
  const queue = createPostTurnSettlementQueue({ sleep: async () => undefined });
  let releaseHung!: () => void;
  const hungGate = new Promise<void>((resolve) => {
    releaseHung = resolve;
  });

  queue.enqueue("chat-hung", "hung-task", async () => {
    await hungGate;
  });

  const drainedBeforeRelease = await queue.drainChat("chat-hung", 25);
  assert.equal(drainedBeforeRelease, false);
  assert.equal(queue.pendingCount("chat-hung"), 1);

  releaseHung();
  const drainedAfterRelease = await queue.drainChat("chat-hung", 1_000);
  assert.equal(drainedAfterRelease, true);
  assert.equal(queue.pendingCount("chat-hung"), 0);
});

test("drainChat expedites multiple consecutive retry sleeps while actively draining", async () => {
  let attempts = 0;
  let abortedCount = 0;
  const queue = createPostTurnSettlementQueue({
    maxRetries: 3,
    baseDelayMs: 30_000,
    sleep: (ms, signal) =>
      new Promise<void>((resolve) => {
        if (signal?.aborted) {
          abortedCount += 1;
          resolve();
          return;
        }
        const timer = setTimeout(resolve, ms);
        signal?.addEventListener(
          "abort",
          () => {
            abortedCount += 1;
            clearTimeout(timer);
            resolve();
          },
          { once: true },
        );
      }),
  });

  queue.enqueue("chat-multi-retry", "flaky", async () => {
    attempts += 1;
    if (attempts < 4) throw new Error(`fail-${attempts}`);
  });

  const start = Date.now();
  const drained = await queue.drainChat("chat-multi-retry", 1_000);
  const elapsed = Date.now() - start;

  assert.equal(drained, true);
  assert.equal(attempts, 4);
  assert.equal(abortedCount, 3);
  assert.ok(elapsed < 500, `expected immediate retry during drain, took ${elapsed}ms`);
});
