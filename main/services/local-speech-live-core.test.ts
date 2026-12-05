import assert from "node:assert/strict";
import test from "node:test";
import {
  containsSpeech,
  finishStreamOrBatch,
  LivePreviewManager,
  LivePreviewSession,
  STREAM_IDLE_MS,
  StreamingLiveSession,
  type LivePreviewOwner,
  type LiveStreamDriver,
  type LiveTranscriptSnapshot,
} from "./local-speech-live-core.js";

const RATE = 16_000;

/** A manual clock and timer queue, so decode pacing is deterministic. */
function fakeTime() {
  let now = 0;
  const timers: Array<{ at: number; callback: () => void; cancelled: boolean }> = [];
  return {
    now: () => now,
    schedule(callback: () => void, ms: number) {
      const timer = { at: now + ms, callback, cancelled: false };
      timers.push(timer);
      return () => {
        timer.cancelled = true;
      };
    },
    advance(ms: number) {
      now += ms;
      for (const timer of timers.splice(0)) {
        if (timer.cancelled) continue;
        if (timer.at <= now) timer.callback();
        else timers.push(timer);
      }
    },
  };
}

/** Decodes that the test resolves one at a time, recording each request's length. */
function fakeDecoder() {
  const pending: Array<{
    samples: number;
    resolve: (text: string) => void;
    reject: (error: Error) => void;
  }> = [];
  const lengths: number[] = [];
  return {
    decode: (pcm: Int16Array) =>
      new Promise<string>((resolve, reject) => {
        lengths.push(pcm.length);
        pending.push({ samples: pcm.length, resolve, reject });
      }),
    lengths,
    inFlight: () => pending.length,
    async answer(text: string) {
      const next = pending.shift();
      assert.ok(next, "a decode is in flight");
      next.resolve(text);
      await settle();
    },
    async fail(error: Error) {
      pending.shift()?.reject(error);
      await settle();
    },
  };
}

const settle = () => new Promise((resolve) => setImmediate(resolve));

/** Syllable-like bursts: 160 ms of tone, then a 40 ms gap, as speech has between sounds. */
const speech = (ms: number) => {
  const pcm = new Int16Array((RATE * ms) / 1_000);
  for (let index = 0; index < pcm.length; index += 1) {
    pcm[index] = index % 3_200 < 2_560 ? Math.round(6_000 * Math.sin(index / 7)) : 0;
  }
  return pcm;
};
const silence = (ms: number) => new Int16Array((RATE * ms) / 1_000);

/** Feeds audio in 100 ms chunks, the recorder's chunk size, advancing the clock as it goes. */
function feed(
  session: LivePreviewSession,
  time: ReturnType<typeof fakeTime>,
  pcm: Int16Array,
): void {
  for (let offset = 0; offset < pcm.length; offset += 1_600) {
    session.push(pcm.subarray(offset, offset + 1_600));
    time.advance(100);
  }
}

function newSession(decoder = fakeDecoder(), time = fakeTime()) {
  const snapshots: LiveTranscriptSnapshot[] = [];
  const failures: unknown[] = [];
  const session = new LivePreviewSession({
    decode: decoder.decode,
    publish: (snapshot) => snapshots.push(snapshot),
    onFailure: (error) => failures.push(error),
    now: time.now,
    schedule: time.schedule,
  });
  return { session, decoder, time, snapshots, failures };
}

test("words appear while speaking, and words two decodes agree on are committed", async () => {
  const { session, decoder, time, snapshots } = newSession();
  feed(session, time, speech(400));
  assert.equal(decoder.inFlight(), 1, "the first decode starts once there is speech to decode");
  await decoder.answer("hello");
  feed(session, time, speech(500));
  await decoder.answer("Hello world.");
  feed(session, time, speech(500));
  await decoder.answer("hello world how are");

  assert.deepEqual(snapshots, [
    { committed: "", tentative: "hello" },
    { committed: "Hello", tentative: "world." },
    { committed: "hello world", tentative: "how are" },
  ]);
});

test("only one decode runs at a time, and a slow decode spaces out the next", async () => {
  const { session, decoder, time } = newSession();
  feed(session, time, speech(400)); // the first decode starts at 200 ms
  feed(session, time, speech(1_000));
  assert.equal(decoder.inFlight(), 1, "audio arriving during a decode never queues a second");
  time.advance(600);
  await decoder.answer("one"); // took 1.8 s, so the next may start 2.7 s after the first did
  assert.equal(decoder.inFlight(), 0);
  time.advance(800);
  assert.equal(decoder.inFlight(), 0);
  time.advance(100);
  assert.equal(decoder.inFlight(), 1);
  assert.ok(
    decoder.lengths[1]! > decoder.lengths[0]!,
    "the next decode covers the audio that arrived meanwhile",
  );
});

test("silence alone is never decoded", async () => {
  const { session, decoder, time, snapshots } = newSession();
  feed(session, time, silence(3_000));
  time.advance(1_000);
  assert.equal(decoder.lengths.length, 0);
  assert.deepEqual(snapshots, []);
});

test("a pause ends a phrase: its words stay, and later decodes cover only the new phrase", async () => {
  const { session, decoder, time, snapshots } = newSession();
  feed(session, time, speech(1_000));
  await decoder.answer("first");
  feed(session, time, silence(400));
  await decoder.answer("first phrase");
  feed(session, time, silence(700));
  // The pause ends the phrase with one decode of the phrase itself.
  const phraseLength = decoder.lengths[decoder.lengths.length - 1]!;
  assert.ok(phraseLength < RATE * 2.1, String(phraseLength));
  await decoder.answer("First phrase.");
  feed(session, time, speech(800));
  await decoder.answer("second");

  const newPhraseDecode = decoder.lengths[decoder.lengths.length - 1]!;
  assert.ok(
    newPhraseDecode < RATE * 1.5,
    `the new phrase alone is decoded, not ${newPhraseDecode} samples`,
  );
  assert.deepEqual(snapshots[snapshots.length - 1], {
    committed: "First phrase.",
    tentative: "second",
  });
});

test("a long phrase without pauses is split, so no decode grows past 20 seconds", async () => {
  const { session, decoder, time } = newSession();
  for (let second = 0; second < 45; second += 1) {
    feed(session, time, speech(1_000));
    while (decoder.inFlight() > 0) await decoder.answer(`word${second}`);
  }
  assert.ok(Math.max(...decoder.lengths) <= RATE * 20, String(Math.max(...decoder.lengths)));
});

test("stopping discards a decode in flight and starts no more", async () => {
  const { session, decoder, time, snapshots } = newSession();
  feed(session, time, speech(400));
  session.stop();
  await decoder.answer("too late");
  feed(session, time, speech(2_000));
  time.advance(2_000);
  assert.deepEqual(snapshots, []);
  assert.equal(decoder.lengths.length, 1);
  assert.equal(session.active, false);
});

test("a failed decode ends the preview and reports why", async () => {
  const { session, decoder, time, failures } = newSession();
  feed(session, time, speech(400));
  await decoder.fail(new Error("model missing"));
  feed(session, time, speech(2_000));
  assert.equal(decoder.lengths.length, 1);
  assert.equal((failures[0] as Error).message, "model missing");
  assert.equal(session.active, false);
});

function owner(id: number, documentId = "doc") {
  const sent: Array<{ sessionId: string } & LiveTranscriptSnapshot> = [];
  const listeners = new Set<() => void>();
  const value: LivePreviewOwner = {
    id,
    documentId,
    send: (_channel, payload) => sent.push(payload),
    onInvalidated: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  return {
    value,
    sent,
    invalidate: () => [...listeners].forEach((listener) => listener()),
    listeners,
  };
}

function newManager(supported = new Set(["parakeet-v3-metal"])) {
  const decodes: Array<{ samples: number; modelId: string }> = [];
  let ids = 0;
  const manager = new LivePreviewManager({
    supportsLivePreview: (modelId) => supported.has(modelId),
    decode: async (pcm, modelId) => {
      decodes.push({ samples: pcm.length, modelId });
      return "hello";
    },
    newId: () => `live-${(ids += 1)}`,
    schedule: () => () => {},
  });
  return { manager, decodes };
}

test("a model too slow to preview gets no session, so dictation simply waits for the final text", () => {
  const { manager } = newManager();
  assert.equal(manager.start(owner(1).value, "whisper-turbo"), null);
  assert.equal(manager.size, 0);
});

test("a preview publishes its words to the document that started it, tagged with its session", async () => {
  const { manager, decodes } = newManager();
  const mine = owner(1);
  const session = manager.start(mine.value, "parakeet-v3-metal");
  assert.ok(session);
  manager.push(mine.value, session.sessionId, speech(400));
  await settle();
  assert.deepEqual(decodes, [{ samples: 6_400, modelId: "parakeet-v3-metal" }]);
  assert.deepEqual(mine.sent, [
    { sessionId: session.sessionId, committed: "", tentative: "hello" },
  ]);
});

test("another document cannot feed or stop someone else's preview", async () => {
  const { manager, decodes } = newManager();
  const mine = owner(1);
  const other = owner(2);
  const session = manager.start(mine.value, "parakeet-v3-metal")!;
  manager.push(other.value, session.sessionId, speech(400));
  manager.stop(other.value, session.sessionId);
  await settle();
  assert.equal(decodes.length, 0);
  assert.equal(manager.size, 1);
});

test("one preview per document: a new start, a final transcription, or a reload ends the last one", () => {
  const { manager } = newManager();
  const mine = owner(1);
  const first = manager.start(mine.value, "parakeet-v3-metal")!;
  const second = manager.start(mine.value, "parakeet-v3-metal")!;
  assert.notEqual(first.sessionId, second.sessionId);
  assert.equal(manager.size, 1);

  manager.stopOwner(mine.value);
  assert.equal(manager.size, 0);

  manager.start(mine.value, "parakeet-v3-metal");
  mine.invalidate();
  assert.equal(manager.size, 0);
  assert.equal(mine.listeners.size, 0, "ended sessions stop listening for invalidation");
});

/** A stream driver the test answers step by step. */
function fakeStream(options: { startFails?: boolean } = {}) {
  const feeds: Array<{
    pcm: Int16Array;
    resolve: (snapshot: LiveTranscriptSnapshot) => void;
    reject: (error: Error) => void;
  }> = [];
  const fed: number[] = [];
  let started!: { resolve: () => void; reject: (error: Error) => void };
  let finalized: { resolve: (text: string) => void; reject: (error: Error) => void } | null = null;
  let cancels = 0;
  const driver: LiveStreamDriver = {
    start: () =>
      new Promise<void>((resolve, reject) => {
        started = { resolve, reject };
        if (options.startFails) reject(new Error("no worker"));
      }),
    feed: (pcm) =>
      new Promise((resolve, reject) => {
        fed.push(pcm.length);
        feeds.push({ pcm, resolve, reject });
      }),
    finalize: () =>
      new Promise((resolve, reject) => {
        finalized = { resolve, reject };
      }),
    cancel: () => {
      cancels += 1;
    },
  };
  return {
    driver,
    fed,
    inFlight: () => feeds.length,
    cancels: () => cancels,
    async open() {
      started.resolve();
      await settle();
    },
    async answer(snapshot: LiveTranscriptSnapshot) {
      const next = feeds.shift();
      assert.ok(next, "a feed is in flight");
      next.resolve(snapshot);
      await settle();
    },
    async failFeed(error: Error) {
      feeds.shift()?.reject(error);
      await settle();
    },
    /** Answers every feed (including ones that queue meanwhile) until none is in flight. */
    async drain(snapshot: LiveTranscriptSnapshot = { committed: "", tentative: "" }) {
      while (feeds.length > 0) await this.answer(snapshot);
    },
    finalizing: () => finalized !== null,
    async finalize(text: string) {
      assert.ok(finalized, "finalize was called");
      finalized.resolve(text);
      await settle();
    },
    async failFinalize(error: Error) {
      finalized?.reject(error);
      await settle();
    },
  };
}

function streamingSession(stream = fakeStream()) {
  const snapshots: LiveTranscriptSnapshot[] = [];
  const failures: unknown[] = [];
  const session = new StreamingLiveSession({
    driver: stream.driver,
    publish: (snapshot) => snapshots.push(snapshot),
    onFailure: (error) => failures.push(error),
    schedule: () => () => {},
  });
  return { session, stream, snapshots, failures };
}

function concat(...parts: Int16Array[]): Int16Array {
  const out = new Int16Array(parts.reduce((total, part) => total + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

test("a stream feeds audio one chunk at a time and shows its committed and tentative words", async () => {
  const { session, stream, snapshots } = streamingSession();
  const first = speech(100);
  session.push(first);
  assert.equal(stream.inFlight(), 0, "audio waits until the stream is open");
  await stream.open();
  assert.deepEqual(stream.fed, [1_600]);
  session.push(speech(100));
  session.push(speech(100));
  assert.equal(stream.inFlight(), 1, "never two feeds at once");
  await stream.answer({ committed: "", tentative: "hello" });
  assert.deepEqual(stream.fed, [1_600, 3_200], "audio that queued meanwhile goes in one feed");
  await stream.answer({ committed: "hello", tentative: "world" });
  assert.deepEqual(snapshots, [
    { committed: "", tentative: "hello" },
    { committed: "hello", tentative: "world" },
  ]);
});

test("stopping the recording feeds the unsent tail, then the stream's final text is the dictation", async () => {
  const { session, stream } = streamingSession();
  await stream.open();
  const recording = concat(speech(300), speech(500));
  session.push(recording.subarray(0, 4_800));
  await stream.drain();
  const result = session.finish(recording);
  await settle();
  assert.deepEqual(
    stream.fed,
    [4_800, recording.length - 4_800],
    "the audio main had not seen is fed before finalizing",
  );
  await stream.drain();
  assert.equal(stream.finalizing(), true);
  await stream.finalize(" Hello world. ");
  assert.equal(await result, "Hello world.");
  assert.equal(stream.cancels(), 0);
});

test("the stream is decoded in batch instead when it failed, saw other audio, or heard nothing in speech", async () => {
  // A feed failure while recording.
  const failed = streamingSession();
  await failed.stream.open();
  failed.session.push(speech(200));
  await failed.stream.failFeed(new Error("worker crashed"));
  assert.equal((failed.failures[0] as Error).message, "worker crashed");
  assert.equal(await failed.session.finish(speech(200)), null);

  // The final recording is not the audio the stream was fed.
  const mismatched = streamingSession();
  await mismatched.stream.open();
  mismatched.session.push(speech(200));
  await mismatched.stream.drain();
  const other = speech(400);
  other[10] = 1;
  assert.equal(await mismatched.session.finish(other), null);
  assert.equal(mismatched.stream.cancels(), 1);

  // Empty text although the user spoke.
  const empty = streamingSession();
  await empty.stream.open();
  const spoken = speech(1_000);
  empty.session.push(spoken);
  await empty.stream.drain();
  const result = empty.session.finish(spoken);
  await settle();
  await empty.stream.finalize("");
  assert.equal(await result, null);

  // A stream that never opened.
  const unopened = streamingSession(fakeStream({ startFails: true }));
  await settle();
  assert.equal(await unopened.session.finish(speech(200)), null);
});

test("silence that finalizes empty is an empty dictation, not a batch retry", async () => {
  const { session, stream } = streamingSession();
  await stream.open();
  const quiet = silence(1_000);
  session.push(quiet);
  await stream.drain();
  const result = session.finish(quiet);
  await settle();
  await stream.finalize("");
  assert.equal(await result, "");
});

test("cancelling the final transcription cancels the stream and is never retried in batch", async () => {
  const { session, stream } = streamingSession();
  await stream.open();
  const recording = speech(400);
  session.push(recording);
  await stream.drain();
  const controller = new AbortController();
  let batches = 0;
  const result = finishStreamOrBatch(
    session,
    recording,
    async () => {
      batches += 1;
      return "batch";
    },
    { signal: controller.signal },
  );
  await settle();
  controller.abort();
  await assert.rejects(result, (error: unknown) => (error as Error).name === "AbortError");
  assert.equal(stream.cancels(), 1);
  assert.equal(batches, 0);
});

test("a stream with no result falls back to one batch decode of the whole recording", async () => {
  const { session, stream } = streamingSession();
  await stream.open();
  const recording = speech(400);
  session.push(recording);
  await stream.drain();
  let fallbacks = 0;
  const result = finishStreamOrBatch(session, recording, async () => "from batch", {
    onFallback: () => (fallbacks += 1),
  });
  await settle();
  await stream.failFinalize(new Error("hang"));
  assert.equal(await result, "from batch");
  assert.equal(fallbacks, 1);
  assert.equal(await finishStreamOrBatch(null, recording, async () => "no stream"), "no stream");
});

test("speech detection ignores steady noise and finds words above it", () => {
  assert.equal(containsSpeech(silence(2_000)), false);
  const hum = new Int16Array(RATE * 2);
  for (let index = 0; index < hum.length; index += 1)
    hum[index] = Math.round(800 * Math.sin(index / 5));
  assert.equal(containsSpeech(hum), false, "a loud but steady hum is the noise floor");
  assert.equal(containsSpeech(concat(silence(1_000), speech(500), silence(500))), true);
  assert.equal(
    containsSpeech(concat(silence(1_000), speech(100))),
    false,
    "100 ms is too short to be speech",
  );
});

function streamingManager() {
  const streams: Array<ReturnType<typeof fakeStream>> = [];
  let ids = 0;
  const idle: Array<() => void> = [];
  const manager = new LivePreviewManager({
    supportsLivePreview: (modelId) => modelId === "parakeet-v3-metal",
    decode: async () => "preview",
    supportsStreaming: (modelId) => modelId === "parakeet-unified-en-0.6b",
    openStream: () => {
      const stream = fakeStream();
      streams.push(stream);
      return stream.driver;
    },
    newId: () => `live-${(ids += 1)}`,
    schedule: (callback, ms) => {
      if (ms === STREAM_IDLE_MS) idle.push(callback);
      return () => {};
    },
  });
  return { manager, streams, idle };
}

test("a streaming model gets a stream that its document's final transcription takes over", async () => {
  const { manager, streams } = streamingManager();
  const mine = owner(1);
  const started = manager.start(mine.value, "parakeet-unified-en-0.6b");
  assert.deepEqual(started, { sessionId: "live-1", streaming: true });
  await streams[0]!.open();
  manager.push(mine.value, started!.sessionId, speech(200));
  await streams[0]!.answer({ committed: "", tentative: "hi" });
  assert.deepEqual(mine.sent, [{ sessionId: "live-1", committed: "", tentative: "hi" }]);

  assert.equal(
    manager.takeStream(owner(2).value, "parakeet-unified-en-0.6b"),
    null,
    "another document cannot take it",
  );
  assert.equal(
    manager.takeStream(mine.value, "parakeet-v3-metal"),
    null,
    "a final decode on another model does not use it",
  );
  assert.equal(manager.size, 0, "and the mismatched final transcription ended it");
  assert.equal(streams[0]!.cancels(), 1);

  const again = manager.start(mine.value, "parakeet-unified-en-0.6b")!;
  const taken = manager.takeStream(mine.value, "parakeet-unified-en-0.6b");
  assert.ok(taken);
  assert.equal(manager.size, 0);
  mine.invalidate();
  assert.equal(streams[1]!.cancels(), 0, "the taken stream belongs to the final transcription now");
  assert.equal(again.streaming, true);
});

test("an abandoned stream is cancelled after a quiet period, so its model lease ends", () => {
  const { manager, streams, idle } = streamingManager();
  manager.start(owner(1).value, "parakeet-unified-en-0.6b");
  assert.equal(idle.length, 1);
  idle[0]!();
  assert.equal(manager.size, 0);
  assert.equal(streams[0]!.cancels(), 1);
});

test("taking a stream from a document with a re-decode preview stops the preview", () => {
  const { manager } = streamingManager();
  const mine = owner(1);
  assert.deepEqual(manager.start(mine.value, "parakeet-v3-metal"), {
    sessionId: "live-1",
    streaming: false,
  });
  assert.equal(manager.takeStream(mine.value, "parakeet-v3-metal"), null);
  assert.equal(manager.size, 0);
});
