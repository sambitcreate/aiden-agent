import assert from "node:assert/strict";
import test from "node:test";
import { HighlightEngine, splitHighlightedHtmlLines } from "./syntax-highlight-engine.js";
import {
  HIGHLIGHT_CACHE_LIMIT,
  HIGHLIGHT_WORKER_IDLE_TTL_MS,
  HighlightWorkerPool,
  MAX_TOKENIZE_LINE_LENGTH,
  SUPPORTED_HIGHLIGHT_LANGUAGES,
  computeHighlightWorkerPoolSize,
  resolveHighlightLanguage,
  resolveHighlightLanguageForPath,
  type HighlightWorkerLike,
  type HighlightWorkerRequest,
  type HighlightWorkerResponse,
} from "./syntax-highlight.js";

function createInProcessWorker(engine = new HighlightEngine()): {
  worker: HighlightWorkerLike;
  requests: HighlightWorkerRequest[];
  terminated: () => boolean;
} {
  const requests: HighlightWorkerRequest[] = [];
  let isTerminated = false;
  const worker: HighlightWorkerLike = {
    onmessage: null,
    onerror: null,
    postMessage(request) {
      requests.push(request);
      void engine.handleRequest(request).then((response) => {
        if (!isTerminated) {
          worker.onmessage?.({ data: response });
        }
      });
    },
    terminate() {
      isTerminated = true;
    },
  };
  return { worker, requests, terminated: () => isTerminated };
}

test("common fence labels and file paths resolve to supported grammars", () => {
  assert.equal(SUPPORTED_HIGHLIGHT_LANGUAGES.length, 39);
  assert.equal(resolveHighlightLanguage("TSX"), "typescript");
  assert.equal(resolveHighlightLanguage(" sh "), "bash");
  assert.equal(resolveHighlightLanguage("html"), "xml");
  assert.equal(resolveHighlightLanguage("c++"), "cpp");
  assert.equal(resolveHighlightLanguage("python"), "python");

  assert.equal(resolveHighlightLanguageForPath("src/app.tsx"), "typescript");
  assert.equal(resolveHighlightLanguageForPath("scripts/build.py"), "python");
  assert.equal(resolveHighlightLanguageForPath("docker/Dockerfile"), "dockerfile");
  assert.equal(resolveHighlightLanguageForPath("Dockerfile.prod"), "dockerfile");
  assert.equal(resolveHighlightLanguageForPath("Makefile"), "makefile");
  assert.equal(resolveHighlightLanguageForPath("README.md"), "markdown");
  assert.equal(resolveHighlightLanguageForPath("styles/theme.scss"), "scss");
  assert.equal(resolveHighlightLanguageForPath("unknown.xyz"), undefined);
  assert.equal(resolveHighlightLanguageForPath(undefined), undefined);
});

test("unlabeled and unknown fences stay plain text", async () => {
  assert.equal(resolveHighlightLanguage(undefined), undefined);
  assert.equal(resolveHighlightLanguage(""), undefined);
  assert.equal(resolveHighlightLanguage("brainfuck"), undefined);
  assert.equal(resolveHighlightLanguage("__proto__"), undefined);

  const pool = new HighlightWorkerPool({
    workerFactory: () => createInProcessWorker().worker,
  });
  assert.equal(await pool.highlightBlock("+++[>+<-]", "brainfuck"), null);
  assert.equal(pool.getWorkerCount(), 0, "unsupported languages never spawn workers");
});

test("worker pool sizing scales with hardwareConcurrency clamped between 2 and 6", () => {
  assert.equal(computeHighlightWorkerPoolSize(1), 2);
  assert.equal(computeHighlightWorkerPoolSize(2), 2);
  assert.equal(computeHighlightWorkerPoolSize(4), 2);
  assert.equal(computeHighlightWorkerPoolSize(6), 3);
  assert.equal(computeHighlightWorkerPoolSize(8), 4);
  assert.equal(computeHighlightWorkerPoolSize(10), 5);
  assert.equal(computeHighlightWorkerPoolSize(12), 6);
  assert.equal(computeHighlightWorkerPoolSize(32), 6);
});

test("worker engine highlights lazily, escapes markup, and loads embedded grammars", async () => {
  const engine = new HighlightEngine();
  const tsHtml = await engine.highlightBlock("const answer: number = 42;", "typescript");
  assert.match(tsHtml, /<span class="hljs-keyword">const<\/span>/u);
  assert.match(tsHtml, /<span class="hljs-number">42<\/span>/u);

  const escaped = await engine.highlightBlock("<script>alert(1)</script>", "xml");
  assert.doesNotMatch(escaped, /<script>/u);
  assert.match(escaped, /&lt;/u);

  const embedded = await engine.highlightBlock("<script>const x = 1;</script>", "xml");
  assert.match(embedded, /<span class="hljs-keyword">const<\/span>/u);
});

test("lines exceeding 1,000 characters bypass tokenization and render safely as escaped plain text", async () => {
  const engine = new HighlightEngine();
  const longLine = `const x = "${"a".repeat(MAX_TOKENIZE_LINE_LENGTH + 50)}<script>";`;
  const lines = ["const ok = 1;", longLine, "const after = 2;"];

  const htmlLines = await engine.highlightLines(lines, "typescript");
  assert.equal(htmlLines.length, 3);
  assert.match(htmlLines[0]!, /<span class="hljs-keyword">const<\/span>/u);
  assert.doesNotMatch(htmlLines[1]!, /hljs-/u, "oversized line is not tokenized");
  assert.match(htmlLines[1]!, /&lt;script&gt;/u, "oversized line HTML is escaped");
  assert.match(htmlLines[2]!, /<span class="hljs-keyword">const<\/span>/u);

  const blockHtml = await engine.highlightBlock(lines.join("\n"), "typescript");
  const blockLines = blockHtml.split("\n");
  assert.equal(blockLines.length, 3);
  assert.doesNotMatch(blockLines[1]!, /hljs-/u);
});

test("incremental highlighting preserves multi-line continuation state across batches", async () => {
  const engine = new HighlightEngine();

  const step1 = await engine.highlightIncremental(["/* start comment"], "typescript", null);
  assert.equal(step1.htmlLines.length, 1);
  assert.match(step1.htmlLines[0]!, /hljs-comment/u);
  assert.ok(step1.continuation, "open block comment produces continuation state");

  const step2 = await engine.highlightIncremental(
    ["still inside comment"],
    "typescript",
    step1.continuation,
  );
  assert.equal(step2.htmlLines.length, 1);
  assert.match(step2.htmlLines[0]!, /hljs-comment/u, "continuation keeps comment scope active");
  assert.ok(step2.continuation);

  const step3 = await engine.highlightIncremental(
    ["end comment */", "const done = 1;"],
    "typescript",
    step2.continuation,
  );
  assert.equal(step3.htmlLines.length, 2);
  assert.match(step3.htmlLines[0]!, /hljs-comment/u);
  assert.match(step3.htmlLines[1]!, /<span class="hljs-keyword">const<\/span>/u);
  assert.equal(step3.continuation, null, "closing block comment resets continuation to root");
});

test("splitHighlightedHtmlLines balances span tags across newlines", () => {
  const lines = splitHighlightedHtmlLines('<span class="hljs-comment">/* a\nb\nc */</span>');
  assert.deepEqual(lines, [
    '<span class="hljs-comment">/* a</span>',
    '<span class="hljs-comment">b</span>',
    '<span class="hljs-comment">c */</span>',
  ]);
});

test("reference-counted worker pool terminates idle workers after 120s and cancels teardown on re-acquire", async () => {
  const scheduled: { callback: () => void; ms: number; cleared: boolean }[] = [];
  const terminatedFlags: (() => boolean)[] = [];

  const pool = new HighlightWorkerPool({
    hardwareConcurrency: 8, // poolSize = 4
    idleTtlMs: HIGHLIGHT_WORKER_IDLE_TTL_MS,
    workerFactory: () => {
      const created = createInProcessWorker();
      terminatedFlags.push(created.terminated);
      return created.worker;
    },
    setTimeoutFn: (callback, ms) => {
      const entry = { callback, ms, cleared: false };
      scheduled.push(entry);
      return entry as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimeoutFn: (handle) => {
      (handle as unknown as { cleared: boolean }).cleared = true;
    },
  });

  assert.equal(pool.poolSize, 4);
  const releaseA = pool.acquire();
  const releaseB = pool.acquire();
  assert.equal(pool.getConsumerCount(), 2);

  await Promise.all([
    pool.highlightBlock("const a = 1;", "ts"),
    pool.highlightBlock("const b = 2;", "ts"),
    pool.highlightBlock("const c = 3;", "ts"),
    pool.highlightBlock("const d = 4;", "ts"),
  ]);
  assert.equal(pool.getWorkerCount(), 4);

  // Releasing one consumer keeps the pool alive with no teardown scheduled.
  releaseA();
  assert.equal(pool.getConsumerCount(), 1);
  assert.equal(scheduled.length, 0);

  // Releasing the last consumer schedules the 120s idle teardown.
  releaseB();
  assert.equal(pool.getConsumerCount(), 0);
  assert.equal(scheduled.length, 1);
  assert.equal(scheduled[0]!.ms, 120_000);

  // Re-acquiring before 120s cancels the pending teardown and keeps warm workers.
  const releaseC = pool.acquire();
  assert.equal(scheduled[0]!.cleared, true);
  assert.equal(pool.getWorkerCount(), 4);

  // Releasing again schedules a new 120s timer; firing it terminates all workers.
  releaseC();
  assert.equal(scheduled.length, 2);
  scheduled[1]!.callback();
  assert.equal(pool.getWorkerCount(), 0);
  assert.equal(terminatedFlags.length, 4);
  assert.ok(terminatedFlags.every((isDead) => isDead()));
});

test("bounded 512-entry LRU cache serves repeat hits and evicts least-recently-used entries", async () => {
  let dispatches = 0;
  const pool = new HighlightWorkerPool({
    hardwareConcurrency: 4,
    cacheLimit: 3,
    workerFactory: () => {
      const worker: HighlightWorkerLike = {
        onmessage: null,
        onerror: null,
        postMessage(request) {
          dispatches += 1;
          queueMicrotask(() => {
            if (request.kind === "block") {
              worker.onmessage?.({
                data: { id: request.id, ok: true, kind: "block", html: `<b>${request.code}</b>` },
              });
            }
          });
        },
        terminate() {},
      };
      return worker;
    },
  });

  assert.equal(HIGHLIGHT_CACHE_LIMIT, 512);
  assert.equal(await pool.highlightBlock("a", "ts"), "<b>a</b>");
  assert.equal(await pool.highlightBlock("b", "ts"), "<b>b</b>");
  assert.equal(await pool.highlightBlock("c", "ts"), "<b>c</b>");
  assert.equal(dispatches, 3);
  assert.equal(pool.getCacheSize(), 3);

  // Touch "a" so "b" becomes the least-recently-used entry.
  assert.equal(await pool.highlightBlock("a", "ts"), "<b>a</b>");
  assert.equal(dispatches, 3, "cache hit avoids worker dispatch");

  // Inserting "d" evicts "b" while retaining "a" and "c".
  assert.equal(await pool.highlightBlock("d", "ts"), "<b>d</b>");
  assert.equal(dispatches, 4);
  assert.equal(pool.getCacheSize(), 3);

  assert.equal(await pool.highlightBlock("a", "ts"), "<b>a</b>");
  assert.equal(dispatches, 4, "recently touched entry stays cached");

  assert.equal(await pool.highlightBlock("b", "ts"), "<b>b</b>");
  assert.equal(dispatches, 5, "evicted LRU entry re-dispatches to worker");

  pool.terminateAll();
});

test("stale-request cancellation discards delayed worker replies", async () => {
  const pendingReplies = new Map<number, (response: HighlightWorkerResponse) => void>();
  const pool = new HighlightWorkerPool({
    hardwareConcurrency: 4,
    workerFactory: () => {
      const worker: HighlightWorkerLike = {
        onmessage: null,
        onerror: null,
        postMessage(request) {
          pendingReplies.set(request.id, (response) => {
            worker.onmessage?.({ data: response });
          });
        },
        terminate() {},
      };
      return worker;
    },
  });

  const staleId = pool.allocateRequestId();
  const freshId = pool.allocateRequestId();

  const stalePromise = pool.highlightBlock("const old = 1;", "ts", staleId);
  const freshPromise = pool.highlightBlock("const fresh = 2;", "ts", freshId);

  // Cancel the stale request before its worker reply arrives.
  pool.cancelRequest(staleId);
  assert.equal(await stalePromise, null);

  // Late reply for the cancelled request is ignored cleanly.
  pendingReplies.get(staleId)?.({
    id: staleId,
    ok: true,
    kind: "block",
    html: "<span>stale</span>",
  });
  pendingReplies.get(freshId)?.({
    id: freshId,
    ok: true,
    kind: "block",
    html: "<span>fresh</span>",
  });

  assert.equal(await freshPromise, "<span>fresh</span>");
  assert.equal(pool.getCacheSize(), 1, "cancelled stale reply never enters cache");

  pool.terminateAll();
});

test("grammar load failures and worker creation failures fall back cleanly to plain text", async () => {
  // Worker factory throws -> pool returns null without rejecting.
  const brokenPool = new HighlightWorkerPool({
    workerFactory: () => {
      throw new Error("CSP blocked worker");
    },
  });
  assert.equal(await brokenPool.highlightBlock("const x = 1;", "ts"), null);
  assert.equal(await brokenPool.highlightLines(["const x = 1;"], "ts"), null);
  assert.equal(await brokenPool.highlightIncremental(["const x = 1;"], "ts", null), null);

  // Grammar loader fails once -> engine returns ok: false, then retries cleanly.
  let attempts = 0;
  const flakyEngine = new HighlightEngine({
    grammarLoaders: {
      rust: async () => {
        attempts += 1;
        if (attempts === 1) throw new Error("chunk failed");
        return import("highlight.js/lib/languages/rust");
      },
    },
  });
  const first = await flakyEngine.handleRequest({
    id: 1,
    kind: "block",
    code: "fn main() {}",
    language: "rust",
  });
  assert.equal(first.ok, false);

  const retry = await flakyEngine.handleRequest({
    id: 2,
    kind: "block",
    code: "fn main() {}",
    language: "rust",
  });
  assert.equal(retry.ok, true);
  if (retry.ok && retry.kind === "block") {
    assert.match(retry.html, /hljs-keyword/u);
  }
});

test("cancelling during async worker creation skips dispatch and schedules idle teardown when unowned", async () => {
  const scheduled: { callback: () => void; ms: number; cleared: boolean }[] = [];
  let resolveWorker!: (worker: HighlightWorkerLike) => void;
  const workerPromise = new Promise<HighlightWorkerLike>((resolve) => {
    resolveWorker = resolve;
  });
  const created = createInProcessWorker();

  const pool = new HighlightWorkerPool({
    hardwareConcurrency: 4,
    idleTtlMs: HIGHLIGHT_WORKER_IDLE_TTL_MS,
    workerFactory: () => workerPromise,
    setTimeoutFn: (callback, ms) => {
      const entry = { callback, ms, cleared: false };
      scheduled.push(entry);
      return entry as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimeoutFn: (handle) => {
      (handle as unknown as { cleared: boolean }).cleared = true;
    },
  });

  const requestId = pool.allocateRequestId();
  const pending = pool.highlightBlock("const cancelled = 1;", "ts", requestId);

  // Cancel while the worker factory promise is still unresolved.
  pool.cancelRequest(requestId);
  resolveWorker(created.worker);

  assert.equal(await pending, null);
  assert.equal(created.requests.length, 0, "cancelled request is never posted to worker");
  assert.equal(scheduled.length, 1, "idle teardown is scheduled once cancelled dispatch settles");
  scheduled[0]!.callback();
  assert.equal(pool.getWorkerCount(), 0);
  assert.equal(created.terminated(), true);
});
