import assert from "node:assert/strict";
import test from "node:test";
import {
  COMMAND_OUTPUT_APPEND_INTERVAL_MS,
  COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS,
  CommandOutputHub,
  MAX_FINISHED_COMMANDS,
  MAX_LIVE_COMMANDS,
  MAX_PENDING_APPEND_BYTES,
} from "./command-output-hub.js";
import type { CommandOutputFrame } from "../../renderer/shared/command-output.js";

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("unsubscribed running commands buffer bounded tails and emit zero frames", async () => {
  const hub = new CommandOutputHub({ appendIntervalMs: 15, overflowBackoffMs: 60 });
  try {
    hub.begin("stream-1", "call-1", "doc-1");
    hub.append("stream-1", "call-1", "line 1\n");
    hub.append("stream-1", "call-1", "line 2\n");
    assert.deepEqual(hub.stats(), { liveCount: 1, finishedCount: 0, subscriberCount: 0 });
    await sleep(30);
    assert.deepEqual(hub.stats(), { liveCount: 1, finishedCount: 0, subscriberCount: 0 });
  } finally {
    hub.dispose();
  }
});

test("subscribing delivers immediate bounded replace frame then coalesces appends on interval", async () => {
  const hub = new CommandOutputHub({ appendIntervalMs: 25, overflowBackoffMs: 100 });
  try {
    const frames: CommandOutputFrame[] = [];
    hub.begin("stream-1", "call-1", "doc-1");
    hub.append("stream-1", "call-1", "initial line\n");

    const snapshot = hub.subscribe("stream-1", "call-1", {
      id: "doc-1",
      send: (frame) => frames.push(frame),
    });

    assert.equal(snapshot?.text, "initial line\n");
    assert.equal(snapshot?.finished, false);
    assert.equal(frames.length, 1);
    assert.deepEqual(frames[0], {
      streamId: "stream-1",
      toolCallId: "call-1",
      kind: "replace",
      text: "initial line\n",
      truncated: false,
      finished: false,
    });

    // Two writes within one interval coalesce into a single append frame.
    hub.append("stream-1", "call-1", "chunk A\n");
    hub.append("stream-1", "call-1", "chunk B\n");
    assert.equal(frames.length, 1);

    await sleep(50);
    assert.equal(frames.length, 2);
    assert.deepEqual(frames[1], {
      streamId: "stream-1",
      toolCallId: "call-1",
      kind: "append",
      text: "chunk A\nchunk B\n",
      truncated: false,
      finished: false,
    });

    // Finishing flushes pending bytes immediately with finished: true.
    hub.append("stream-1", "call-1", "final line\n");
    hub.finish("stream-1", "call-1", 0);
    assert.equal(frames.length, 3);
    assert.deepEqual(frames[2], {
      streamId: "stream-1",
      toolCallId: "call-1",
      kind: "append",
      text: "final line\n",
      truncated: false,
      finished: true,
      exitCode: 0,
    });
    assert.deepEqual(hub.stats(), { liveCount: 0, finishedCount: 1, subscriberCount: 0 });
  } finally {
    hub.dispose();
  }
});

test("flooding above 16 KiB triggers replace frame with truncated: true and applies 500 ms backoff", async () => {
  // Verify defaults match spec constants.
  assert.equal(COMMAND_OUTPUT_APPEND_INTERVAL_MS, 100);
  assert.equal(MAX_PENDING_APPEND_BYTES, 16 * 1024);
  assert.equal(COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS, 500);

  const hub = new CommandOutputHub({
    appendIntervalMs: 20,
    overflowBackoffMs: 120,
    maxPendingAppendBytes: 16 * 1024,
    maxTailBytes: 32 * 1024,
  });
  try {
    const frames: CommandOutputFrame[] = [];
    hub.begin("stream-flood", "call-1", "doc-1");
    hub.subscribe("stream-flood", "call-1", {
      id: "doc-1",
      send: (frame) => frames.push(frame),
    });
    assert.equal(frames.length, 1); // initial empty replace

    // Flood 20 KiB (> 16 KiB) in one tick.
    const flood = "x".repeat(20 * 1024);
    hub.append("stream-flood", "call-1", flood);

    await sleep(45);
    assert.equal(frames.length, 2);
    assert.equal(frames[1]!.kind, "replace");
    assert.equal(frames[1]!.truncated, true);
    assert.equal(frames[1]!.finished, false);
    assert.equal(frames[1]!.text.length, 20 * 1024);

    // Next write after overflow replace must wait for backoff (120 ms), NOT appendIntervalMs (20 ms).
    hub.append("stream-flood", "call-1", "after-flood\n");
    await sleep(50);
    assert.equal(frames.length, 2, "must still be in overflow backoff window");

    await sleep(100);
    assert.equal(frames.length, 3);
    assert.equal(frames[2]!.kind, "append");
    assert.equal(frames[2]!.text, "after-flood\n");
  } finally {
    hub.dispose();
  }
});

test("LRU eviction caps hold at most 64 live commands and 16 finished commands", () => {
  assert.equal(MAX_LIVE_COMMANDS, 64);
  assert.equal(MAX_FINISHED_COMMANDS, 16);

  const hub = new CommandOutputHub();
  try {
    for (let i = 1; i <= 80; i += 1) {
      hub.begin("stream-lru", `call-${i}`, "doc-1");
      hub.append("stream-lru", `call-${i}`, `output-${i}\n`);
    }
    assert.equal(hub.stats().liveCount, 64);
    // Oldest live command (call-1) was evicted; newest (call-80) is retained.
    assert.equal(
      hub.subscribe("stream-lru", "call-1", { id: "doc-1", send: () => undefined }),
      null,
    );
    hub.unsubscribe("stream-lru", "call-1", "doc-1");
    assert.equal(
      hub.subscribe("stream-lru", "call-80", { id: "doc-1", send: () => undefined })?.text,
      "output-80\n",
    );
    hub.unsubscribe("stream-lru", "call-80", "doc-1");

    // Finish 24 commands and verify finished cache is capped at 16.
    for (let i = 17; i <= 40; i += 1) {
      hub.finish("stream-lru", `call-${i}`, 0);
    }
    assert.equal(hub.stats().finishedCount, 16);
    assert.equal(
      hub.subscribe("stream-lru", "call-17", { id: "doc-1", send: () => undefined }),
      null,
    );
    hub.unsubscribe("stream-lru", "call-17", "doc-1");
    const recentFinished = hub.subscribe("stream-lru", "call-40", {
      id: "doc-1",
      send: () => undefined,
    });
    assert.equal(recentFinished?.text, "output-40\n");
    assert.equal(recentFinished?.finished, true);
  } finally {
    hub.dispose();
  }
});

test("closing a subscribed window removes its subscriber and clears timers", async () => {
  const hub = new CommandOutputHub({ appendIntervalMs: 30 });
  try {
    const frames: CommandOutputFrame[] = [];
    let invalidateWindow: (() => void) | undefined;
    hub.begin("stream-close", "call-1", "doc-window-1");
    hub.subscribe("stream-close", "call-1", {
      id: "doc-window-1",
      send: (frame) => frames.push(frame),
      onInvalidated: (listener) => {
        invalidateWindow = listener;
        return () => {
          invalidateWindow = undefined;
        };
      },
    });
    assert.equal(hub.stats().subscriberCount, 1);

    // Queue a chunk so a timer is armed, then close the window before it fires.
    hub.append("stream-close", "call-1", "pending before close\n");
    invalidateWindow?.();
    assert.equal(hub.stats().subscriberCount, 0);

    await sleep(60);
    // Only the initial replace frame should have been sent; the armed timer was cleared.
    assert.equal(frames.length, 1);
  } finally {
    hub.dispose();
  }
});

test("rebindOwner and releaseStream clean up old window subscribers and timers", async () => {
  const hub = new CommandOutputHub({ appendIntervalMs: 30 });
  try {
    const oldFrames: CommandOutputFrame[] = [];
    hub.begin("stream-handoff", "call-1", "doc-old");
    hub.subscribe("stream-handoff", "call-1", {
      id: "doc-old",
      send: (frame) => oldFrames.push(frame),
    });
    hub.append("stream-handoff", "call-1", "before handoff\n");
    hub.rebindOwner("stream-handoff", "doc-old", "doc-new");
    assert.equal(hub.stats().subscriberCount, 0);
    assert.equal(hub.ownerDocumentIdFor("stream-handoff", "call-1"), "doc-new");

    await sleep(50);
    assert.equal(oldFrames.length, 1);

    const newFrames: CommandOutputFrame[] = [];
    hub.subscribe("stream-handoff", "call-1", {
      id: "doc-new",
      send: (frame) => newFrames.push(frame),
    });
    hub.releaseStream("stream-handoff");
    assert.equal(hub.stats().liveCount, 0);
    assert.equal(hub.stats().subscriberCount, 0);
    assert.equal(newFrames[newFrames.length - 1]?.finished, true);
  } finally {
    hub.dispose();
  }
});
