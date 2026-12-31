import assert from "node:assert/strict";
import test from "node:test";
import {
  createAssistantMessageEventStream,
  type AssistantMessage,
  type AssistantMessageEvent,
} from "@earendil-works/pi-ai";
import { BOT_REPLY_SILENCE_MS, withBotReplySilenceLimit } from "./bot-reply-silence.js";

const flush = () => new Promise<void>((resolve) => setImmediate(resolve));

function message(
  content: AssistantMessage["content"],
  stopReason: AssistantMessage["stopReason"] = "pending",
): AssistantMessage {
  return {
    role: "assistant",
    content,
    api: "anthropic-messages",
    provider: "anthropic",
    model: "test-model",
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason,
    timestamp: Date.now(),
  } as AssistantMessage;
}

function setup() {
  const source = createAssistantMessageEventStream();
  const timers: { fn: () => void; ms: number; cancelled: boolean }[] = [];
  const silenced: AssistantMessage[] = [];
  let sourceSignal!: AbortSignal;
  const outer = new AbortController();
  const output = withBotReplySilenceLimit(
    outer.signal,
    (signal) => {
      sourceSignal = signal;
      return source;
    },
    {
      setTimer: (fn, ms) => {
        const timer = { fn, ms, cancelled: false };
        timers.push(timer);
        return {
          cancel: () => {
            timer.cancelled = true;
          },
        };
      },
      onSilenced: (m) => silenced.push(m),
    },
  );
  const seen: AssistantMessageEvent[] = [];
  const reading = (async () => {
    for await (const event of output) seen.push(event);
  })();
  const live = () => timers.filter((timer) => !timer.cancelled);
  const send = async (event: AssistantMessageEvent) => {
    source.push(event);
    await flush();
  };
  return { source, output, seen, reading, live, send, silenced, outer, signal: () => sourceSignal };
}

const words = message([{ type: "text", text: "Here's where things stand." }]);

test("a reply that goes quiet after its words ends as finished, keeps its text, and cancels the stuck request", async () => {
  const h = setup();
  await h.send({ type: "start", partial: message([]) });
  assert.deepEqual(h.live(), [], "nothing is timed before the first words");
  await h.send({
    type: "text_delta",
    contentIndex: 0,
    delta: "Here's where things stand.",
    partial: words,
  });
  assert.equal(h.live().length, 1);
  assert.equal(h.live()[0]!.ms, BOT_REPLY_SILENCE_MS);
  h.live()[0]!.fn();
  await h.reading;
  const last = h.seen[h.seen.length - 1]!;
  assert.equal(last.type, "done");
  const result = await h.output.result();
  assert.equal(result.stopReason, "stop");
  assert.deepEqual(result.content, words.content, "the words the person saw are the reply");
  assert.equal(h.signal().aborted, true, "the stuck request is cancelled");
  assert.equal(h.silenced.length, 1);
  // A late event from the cancelled request changes nothing.
  h.source.push({ type: "text_delta", contentIndex: 0, delta: " more", partial: words });
  assert.equal(h.seen.length, 3);
});

test("a custom setTimer takes precedence over timerOptions", async () => {
  const source = createAssistantMessageEventStream();
  let customTimerCalls = 0;
  let timerOptionsCalls = 0;
  const output = withBotReplySilenceLimit(undefined, () => source, {
    setTimer: (_fn, ms) => {
      customTimerCalls += 1;
      assert.equal(ms, BOT_REPLY_SILENCE_MS);
      return { cancel: () => undefined };
    },
    timerOptions: {
      setTimeout: () => {
        timerOptionsCalls += 1;
        return { cancel: () => undefined };
      },
    },
  });
  const reading = (async () => {
    for await (const _event of output) {
      // drain
    }
  })();
  source.push({
    type: "text_delta",
    contentIndex: 0,
    delta: "Here's where things stand.",
    partial: words,
  });
  await flush();
  assert.equal(customTimerCalls, 1);
  assert.equal(timerOptionsCalls, 0, "timerOptions is ignored when setTimer is supplied");
  const done = message(words.content, "stop");
  source.push({ type: "done", reason: "stop", message: done });
  source.end();
  await reading;
});

test("a reply that finishes on its own passes through untouched and leaves no timer", async () => {
  const h = setup();
  await h.send({ type: "text_delta", contentIndex: 0, delta: "Done.", partial: words });
  const done = message(words.content, "stop");
  await h.send({ type: "done", reason: "stop", message: done });
  h.source.end();
  await h.reading;
  assert.deepEqual(h.live(), []);
  assert.equal((await h.output.result()).stopReason, "stop");
  assert.equal(h.signal().aborted, false);
  assert.deepEqual(h.silenced, []);
});

test("a tool call being written is never cut off, however quiet", async () => {
  const h = setup();
  await h.send({ type: "text_delta", contentIndex: 0, delta: "Let me check.", partial: words });
  await h.send({
    type: "toolcall_start",
    contentIndex: 1,
    partial: message([
      ...words.content,
      { type: "toolCall", id: "t1", name: "read", arguments: {} },
    ]),
  });
  assert.deepEqual(h.live(), [], "the quiet timer stops once a tool call is in flight");
  h.outer.abort();
  assert.equal(h.signal().aborted, true, "the person's Stop still reaches the request");
});

test("a 5-minute clock jump during a 2-minute silence window does not emit stop on wake, while 2 awake minutes still end the reply", async () => {
  const source = createAssistantMessageEventStream();
  let now = 1_000;
  let monotonic = 1_000;
  const scheduled: { fn: () => void; ms: number; cancelled: boolean }[] = [];
  const silenced: AssistantMessage[] = [];
  let sourceSignal!: AbortSignal;
  const output = withBotReplySilenceLimit(
    undefined,
    (signal) => {
      sourceSignal = signal;
      return source;
    },
    {
      timerOptions: {
        now: () => now,
        monotonicNow: () => monotonic,
        setTimeout: (fn, ms) => {
          const entry = { fn, ms, cancelled: false };
          scheduled.push(entry);
          return {
            cancel() {
              entry.cancelled = true;
            },
          };
        },
      },
      onSilenced: (m) => silenced.push(m),
    },
  );
  const seen: AssistantMessageEvent[] = [];
  const reading = (async () => {
    for await (const event of output) seen.push(event);
  })();
  const live = () => scheduled.filter((entry) => !entry.cancelled);
  const fireNext = (wallElapsedMs?: number, monotonicElapsedMs?: number) => {
    const entry = live()[0];
    assert.ok(entry, "expected an active silence timer slice");
    entry.cancelled = true;
    const wallAdvance = wallElapsedMs ?? entry.ms;
    now += wallAdvance;
    monotonic += monotonicElapsedMs ?? wallAdvance;
    entry.fn();
  };

  source.push({
    type: "text_delta",
    contentIndex: 0,
    delta: "Here's where things stand.",
    partial: words,
  });
  await flush();
  assert.equal(live().length, 1);

  // Laptop sleeps for 5 minutes during the 2-minute silence window: wall clock
  // jumps, monotonic clock pauses.
  fireNext(5 * 60_000, 0);
  await flush();
  assert.equal(silenced.length, 0, "sleep jump must not silence the reply on wake");
  assert.equal(sourceSignal.aborted, false);
  assert.equal(
    seen.some((event) => event.type === "done"),
    false,
    "stopReason stop must not be emitted on wake",
  );
  assert.equal(live().length, 1);

  // Stay silent for a full 2 awake minutes after wake.
  let awakeElapsed = 0;
  while (awakeElapsed < BOT_REPLY_SILENCE_MS) {
    const nextMs = live()[0]!.ms;
    fireNext(nextMs);
    awakeElapsed += nextMs;
  }
  await reading;
  const result = await output.result();
  assert.equal(result.stopReason, "stop");
  assert.equal(sourceSignal.aborted, true);
  assert.equal(silenced.length, 1);
});

test("a 2-minute reply-silence budget still counts when every timer slice fires 5s late", async () => {
  const source = createAssistantMessageEventStream();
  let now = 1_000;
  let monotonic = 1_000;
  const scheduled: { fn: () => void; ms: number; cancelled: boolean }[] = [];
  const silenced: AssistantMessage[] = [];
  const output = withBotReplySilenceLimit(undefined, () => source, {
    timerOptions: {
      now: () => now,
      monotonicNow: () => monotonic,
      setTimeout: (fn, ms) => {
        const entry = { fn, ms, cancelled: false };
        scheduled.push(entry);
        return {
          cancel() {
            entry.cancelled = true;
          },
        };
      },
    },
    onSilenced: (m) => silenced.push(m),
  });
  const reading = (async () => {
    for await (const _event of output) {
      // drain
    }
  })();
  const live = () => scheduled.filter((entry) => !entry.cancelled);

  source.push({
    type: "text_delta",
    contentIndex: 0,
    delta: "Here's where things stand.",
    partial: words,
  });
  await flush();

  let slices = 0;
  while (silenced.length === 0 && slices < 20) {
    const entry = live()[0];
    assert.ok(entry, "expected an active silence timer slice");
    entry.cancelled = true;
    const lateElapsed = entry.ms + 5_000;
    now += lateElapsed;
    monotonic += lateElapsed;
    entry.fn();
    await flush();
    slices += 1;
  }
  await reading;
  assert.equal(silenced.length, 1, "sustained lateness must still end the silent reply");
  assert.equal(slices, 6, "120s / 20s late-awake slices ends on the sixth slice");
});
