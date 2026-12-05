import assert from "node:assert/strict";
import test from "node:test";
import {
  CLOUD_CHUNK_MAX_SECONDS,
  CLOUD_CHUNK_MIN_SECONDS,
  isRetryableCloudFailure,
  planCloudChunks,
  transcribeCloudChunks,
} from "./cloud-transcription-chunks.js";

const RATE = 1_000; // A low rate keeps the fixtures small; the planner scales with it.

/** Loud audio with silent gaps (in seconds) at the given offsets. */
function speech(seconds: number, pauses: Array<[number, number]> = []): Float32Array {
  const samples = new Float32Array(seconds * RATE);
  for (let index = 0; index < samples.length; index += 1)
    samples[index] = index % 2 === 0 ? 0.5 : -0.5;
  for (const [from, to] of pauses) samples.fill(0, from * RATE, to * RATE);
  return samples;
}

function covers(chunks: Array<{ start: number; end: number }>, total: number) {
  assert.equal(chunks[0]!.start, 0);
  assert.equal(chunks[chunks.length - 1]!.end, total);
  for (let index = 1; index < chunks.length; index += 1)
    assert.equal(chunks[index]!.start, chunks[index - 1]!.end);
}

test("a minute or less is one chunk, and silence-free audio is cut at the maximum length", () => {
  assert.deepEqual(planCloudChunks(speech(60), RATE), [{ start: 0, end: 60 * RATE }]);
  assert.deepEqual(planCloudChunks(new Float32Array(0), RATE), []);
  const chunks = planCloudChunks(speech(200), RATE);
  covers(chunks, 200 * RATE);
  for (const chunk of chunks.slice(0, -1)) {
    const seconds = (chunk.end - chunk.start) / RATE;
    assert.ok(
      seconds >= CLOUD_CHUNK_MIN_SECONDS && seconds <= CLOUD_CHUNK_MAX_SECONDS,
      `chunk of ${seconds} s`,
    );
  }
});

test("cuts land inside pauses between 45 and 90 seconds into each chunk", () => {
  const chunks = planCloudChunks(
    speech(180, [
      [30, 31],
      [70, 71],
      [140, 141],
    ]),
    RATE,
  );
  covers(chunks, 180 * RATE);
  // The pause at 30 s is too early; 70 s and then 140 s are the cuts.
  assert.equal(chunks.length, 3);
  assert.ok(chunks[0]!.end > 70 * RATE && chunks[0]!.end < 71 * RATE);
  assert.ok(chunks[1]!.end > 140 * RATE && chunks[1]!.end < 141 * RATE);
});

test("a cut never leaves a tiny final chunk", () => {
  const chunks = planCloudChunks(speech(95, [[88, 89]]), RATE);
  covers(chunks, 95 * RATE);
  assert.ok((chunks[chunks.length - 1]!.end - chunks[chunks.length - 1]!.start) / RATE >= 10);
});

test("chunks run at most three at a time and their texts join in order", async () => {
  let inFlight = 0;
  let peak = 0;
  const text = await transcribeCloudChunks(7, async (index) => {
    inFlight += 1;
    peak = Math.max(peak, inFlight);
    await new Promise((resolve) => setTimeout(resolve, 7 - index));
    inFlight -= 1;
    return index === 3 ? "  " : ` part ${index} `;
  });
  assert.equal(peak, 3);
  assert.equal(text, "part 0 part 1 part 2 part 4 part 5 part 6");
});

test("a rate-limited chunk is retried once; a second failure or a final error rejects and stops the rest", async () => {
  const attempts: Array<[number, number]> = [];
  const text = await transcribeCloudChunks(2, async (index, attempt) => {
    attempts.push([index, attempt]);
    if (index === 1 && attempt === 0)
      throw new Error("Transcription failed: 429 Too Many Requests");
    return `t${index}`;
  });
  assert.equal(text, "t0 t1");
  assert.deepEqual(
    attempts.filter(([index]) => index === 1),
    [
      [1, 0],
      [1, 1],
    ],
  );

  const started: number[] = [];
  await assert.rejects(
    transcribeCloudChunks(
      6,
      async (index, _attempt, signal) => {
        started.push(index);
        if (index === 0) throw new Error("Transcription failed: 400 Bad Request");
        await new Promise((resolve) => setTimeout(resolve, 5));
        signal.throwIfAborted();
        return "late";
      },
      { concurrency: 2 },
    ),
    /400 Bad Request/,
  );
  assert.ok(!started.includes(5), "no new chunk starts after a final failure");

  let tries = 0;
  await assert.rejects(
    transcribeCloudChunks(1, async () => {
      tries += 1;
      throw new Error("Transcription failed: 503 Service Unavailable");
    }),
    /503/,
  );
  assert.equal(tries, 2);
});

test("cancelling the caller's signal stops chunked transcription", async () => {
  const controller = new AbortController();
  const run = transcribeCloudChunks(
    3,
    (_index, _attempt, signal) =>
      new Promise<string>((_resolve, reject) =>
        signal.addEventListener("abort", () => reject(signal.reason)),
      ),
    { signal: controller.signal },
  );
  controller.abort(new DOMException("Cancelled", "AbortError"));
  await assert.rejects(run, { name: "AbortError" });
});

test("only rate limits, server errors and network failures are worth a retry", () => {
  assert.equal(
    isRetryableCloudFailure(new Error("Transcription failed: 429 Too Many Requests")),
    true,
  );
  assert.equal(
    isRetryableCloudFailure(
      new Error(
        "Error invoking remote method 'voice:transcribe': Error: Transcription failed: 502 Bad Gateway",
      ),
    ),
    true,
  );
  assert.equal(isRetryableCloudFailure(new TypeError("fetch failed")), true);
  assert.equal(isRetryableCloudFailure(new Error("Transcription failed: 401 Unauthorized")), false);
  assert.equal(
    isRetryableCloudFailure(new Error("Voice transcription timed out after 120 s.")),
    false,
  );
  assert.equal(isRetryableCloudFailure(new DOMException("aborted", "AbortError")), false);
  assert.equal(isRetryableCloudFailure("fetch failed"), false);
});
