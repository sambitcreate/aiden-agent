import assert from "node:assert/strict";
import test from "node:test";
import {
  COMMAND_OUTPUT_APPEND_INTERVAL_MS,
  COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS,
  CommandOutputHub,
  MAX_COMMAND_TAIL_BYTES,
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
      id: "doc-1:sub-1",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-1",
      send: (frame) => frames.push(frame),
    });

    assert.equal(snapshot.status, "live");
    assert.equal(snapshot.text, "initial line\n");
    assert.equal(snapshot.finished, false);
    assert.equal(frames.length, 1);
    assert.deepEqual(frames[0], {
      streamId: "stream-1",
      toolCallId: "call-1",
      subscriptionId: "sub-1",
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
      subscriptionId: "sub-1",
      kind: "append",
      text: "chunk A\nchunk B\n",
      truncated: false,
      finished: false,
    });

    // Finishing flushes pending bytes immediately with finished: true.
    hub.append("stream-1", "call-1", "final line\n");
    hub.finish("stream-1", "call-1");
    assert.equal(frames.length, 3);
    assert.deepEqual(frames[2], {
      streamId: "stream-1",
      toolCallId: "call-1",
      subscriptionId: "sub-1",
      kind: "append",
      text: "final line\n",
      truncated: false,
      finished: true,
    });
    assert.deepEqual(hub.stats(), { liveCount: 0, finishedCount: 1, subscriberCount: 0 });
  } finally {
    hub.dispose();
  }
});

test("command output redacts env secrets, tokens, URL credentials, and multiline PEM blocks BEFORE truncation and emission", async () => {
  const hub = new CommandOutputHub({
    appendIntervalMs: 15,
    maxTailBytes: 128,
  });
  try {
    const frames: CommandOutputFrame[] = [];
    hub.begin("stream-redact", "call-1", "doc-1");
    hub.subscribe("stream-redact", "call-1", {
      id: "doc-1:sub-1",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-1",
      send: (frame) => frames.push(frame),
    });

    // Multiline PEM split across chunks + oversized chunk exceeding maxTailBytes.
    hub.append("stream-redact", "call-1", "OPENAI_API_KEY=sk-proj-TOPSECRET12345678\n");
    hub.append(
      "stream-redact",
      "call-1",
      "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n",
    );
    hub.append(
      "stream-redact",
      "call-1",
      "secretBodyLineInsidePem\n-----END OPENSSH PRIVATE KEY-----\n",
    );
    hub.append(
      "stream-redact",
      "call-1",
      `${"z".repeat(140)}\nDB_PASSWORD=hunter2-never-leak\nhttps://alice:pa55@host.local?token=tok999\n`,
    );

    await sleep(40);
    const snapshot = hub.subscribe("stream-redact", "call-1", {
      id: "doc-1:sub-2",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-2",
      send: () => undefined,
    });
    const combinedFrames = frames.map((frame) => frame.text).join("");
    for (const leaked of [
      "sk-proj-TOPSECRET12345678",
      "b3BlbnNzaC1rZXktdjE",
      "secretBodyLineInsidePem",
      "hunter2-never-leak",
      "alice:pa55",
      "tok999",
    ]) {
      assert.equal(combinedFrames.includes(leaked), false, `frame leaked ${leaked}`);
      assert.equal(snapshot.text.includes(leaked), false, `snapshot leaked ${leaked}`);
    }
    assert.match(snapshot.text, /DB_PASSWORD=\[REDACTED\]/u);
    assert.match(snapshot.text, /https:\/\/\*\*\*@host\.local\?token=\*\*\*/u);
    assert.equal(snapshot.truncated, true);
    assert.ok(Buffer.byteLength(snapshot.text, "utf8") <= 128);
  } finally {
    hub.dispose();
  }
});

test("split-chunk bare token triggers retroactive redaction rewrite without leaking or faking truncation", async () => {
  const hub = new CommandOutputHub({ appendIntervalMs: 15 });
  try {
    const frames: CommandOutputFrame[] = [];
    hub.begin("stream-split", "call-1", "doc-1");
    hub.subscribe("stream-split", "call-1", {
      id: "doc-1:sub-1",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-1",
      send: (frame) => frames.push(frame),
    });

    hub.append("stream-split", "call-1", "found ghp_12345678");
    await sleep(35);
    hub.append("stream-split", "call-1", "90abcdef123456\n");
    await sleep(35);

    const lastFrame = frames[frames.length - 1]!;
    assert.equal(lastFrame.kind, "replace");
    assert.equal(lastFrame.text, "found [REDACTED]\n");
    assert.equal(lastFrame.truncated, false);
  } finally {
    hub.dispose();
  }
});

test("flooding above 16 KiB triggers replace frame with truncated: true and applies 500 ms backoff", async () => {
  // Verify defaults match spec constants.
  assert.equal(MAX_COMMAND_TAIL_BYTES, 64 * 1024);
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
      id: "doc-1:sub-1",
      ownerDocumentId: "doc-1",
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

test("multiple subscribers in the same document do not collide and clean up independently or by owner", async () => {
  const hub = new CommandOutputHub({ appendIntervalMs: 15 });
  try {
    const panelA: CommandOutputFrame[] = [];
    const panelB: CommandOutputFrame[] = [];
    hub.begin("stream-multi", "call-1", "doc-1");
    hub.append("stream-multi", "call-1", "boot\n");

    hub.subscribe("stream-multi", "call-1", {
      id: "doc-1:sub-a",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-a",
      send: (frame) => panelA.push(frame),
    });
    hub.subscribe("stream-multi", "call-1", {
      id: "doc-1:sub-b",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-b",
      send: (frame) => panelB.push(frame),
    });
    assert.equal(hub.stats().subscriberCount, 2);

    hub.append("stream-multi", "call-1", "step 1\n");
    await sleep(35);
    assert.equal(panelA.length, 2);
    assert.equal(panelB.length, 2);
    assert.equal(panelA[1]!.subscriptionId, "sub-a");
    assert.equal(panelB[1]!.subscriptionId, "sub-b");

    // Unsubscribing panel A leaves panel B streaming uninterrupted.
    assert.equal(hub.unsubscribe("stream-multi", "call-1", "doc-1:sub-a", "doc-1"), true);
    assert.equal(hub.stats().subscriberCount, 1);

    hub.append("stream-multi", "call-1", "step 2\n");
    await sleep(35);
    assert.equal(panelA.length, 2);
    assert.equal(panelB.length, 3);
    assert.equal(panelB[2]!.text, "step 2\n");

    // Document-wide cleanup removes remaining subscriptions for that owner.
    hub.unsubscribeOwner("doc-1");
    assert.equal(hub.stats().subscriberCount, 0);
  } finally {
    hub.dispose();
  }
});

test("LRU eviction notifies live subscribers explicitly and reports evicted vs unavailable without leaking", () => {
  assert.equal(MAX_LIVE_COMMANDS, 64);
  assert.equal(MAX_FINISHED_COMMANDS, 16);

  const hub = new CommandOutputHub();
  try {
    const evictedFrames: CommandOutputFrame[] = [];
    hub.begin("stream-lru", "call-1", "doc-1");
    hub.append("stream-lru", "call-1", "output-1\n");
    hub.subscribe("stream-lru", "call-1", {
      id: "doc-1:sub-1",
      ownerDocumentId: "doc-1",
      subscriptionId: "sub-1",
      send: (frame) => evictedFrames.push(frame),
    });

    for (let i = 2; i <= 80; i += 1) {
      hub.begin("stream-lru", `call-${i}`, "doc-1");
      hub.append("stream-lru", `call-${i}`, `output-${i}\n`);
    }
    assert.equal(hub.stats().liveCount, 64);
    assert.equal(hub.stats().subscriberCount, 0);

    // Active subscriber on call-1 received an explicit terminal evicted frame.
    const lastFrame = evictedFrames[evictedFrames.length - 1]!;
    assert.equal(lastFrame.kind, "evicted");
    assert.equal(lastFrame.finished, true);
    assert.equal(lastFrame.subscriptionId, "sub-1");

    // Re-subscribing to an evicted live command reports status: "evicted" with zero leaked subscribers.
    const evictedSnap = hub.subscribe("stream-lru", "call-1", {
      id: "doc-1:sub-again",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(evictedSnap.status, "evicted");
    assert.equal(evictedSnap.finished, true);
    assert.equal(hub.stats().subscriberCount, 0);

    // Unknown command with allowWait: false reports status: "unavailable" with zero leaked subscribers.
    const unknownSnap = hub.subscribe("stream-old", "call-999", {
      id: "doc-1:sub-unknown",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(unknownSnap.status, "unavailable");
    assert.equal(unknownSnap.finished, true);
    assert.equal(hub.stats().subscriberCount, 0);

    // Newest live command (call-80) is retained.
    const newest = hub.subscribe("stream-lru", "call-80", {
      id: "doc-1:sub-80",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(newest.status, "live");
    assert.equal(newest.text, "output-80\n");
    hub.unsubscribe("stream-lru", "call-80", "doc-1:sub-80", "doc-1");

    // Finish 24 commands and verify finished cache is capped at 16 and reports evicted.
    for (let i = 17; i <= 40; i += 1) {
      hub.finish("stream-lru", `call-${i}`);
    }
    assert.equal(hub.stats().finishedCount, 16);
    const evictedFinished = hub.subscribe("stream-lru", "call-17", {
      id: "doc-1:sub-17",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(evictedFinished.status, "evicted");
    assert.equal(evictedFinished.finished, true);

    const recentFinished = hub.subscribe("stream-lru", "call-40", {
      id: "doc-1:sub-40",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(recentFinished.status, "finished");
    assert.equal(recentFinished.text, "output-40\n");
    assert.equal(recentFinished.finished, true);
  } finally {
    hub.dispose();
  }
});

test("waiting subscriber settles cleanly when releaseStream ends a generation without begin()", () => {
  const hub = new CommandOutputHub();
  try {
    const frames: CommandOutputFrame[] = [];
    const snap = hub.subscribe(
      "stream-wait",
      "call-1",
      {
        id: "doc-1:sub-wait",
        ownerDocumentId: "doc-1",
        subscriptionId: "sub-wait",
        send: (frame) => frames.push(frame),
      },
      { allowWait: true },
    );
    assert.equal(snap.status, "live");
    assert.equal(snap.finished, false);
    assert.equal(hub.stats().subscriberCount, 1);

    hub.releaseStream("stream-wait");
    assert.equal(hub.stats().subscriberCount, 0);
    assert.equal(frames.length, 1);
    assert.deepEqual(frames[0], {
      streamId: "stream-wait",
      toolCallId: "call-1",
      subscriptionId: "sub-wait",
      kind: "finished",
      text: "",
      truncated: false,
      finished: true,
    });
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
      id: "doc-window-1:sub-1",
      ownerDocumentId: "doc-window-1",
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
      id: "doc-old:sub-1",
      ownerDocumentId: "doc-old",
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
      id: "doc-new:sub-1",
      ownerDocumentId: "doc-new",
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

test("preRedacted: true bypasses duplicate hub redaction while default callers still redact secrets", () => {
  const hub = new CommandOutputHub();
  try {
    hub.begin("stream-pre", "call-pre", "doc-1");
    hub.append("stream-pre", "call-pre", "OPENAI_API_KEY=sk-proj-SENTINEL1234567890\n", "doc-1", {
      preRedacted: true,
    });
    const preSnap = hub.subscribe("stream-pre", "call-pre", {
      id: "doc-1:sub-pre",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(preSnap.text, "OPENAI_API_KEY=sk-proj-SENTINEL1234567890\n");

    hub.begin("stream-raw", "call-raw", "doc-1");
    hub.append("stream-raw", "call-raw", "OPENAI_API_KEY=sk-proj-RAWSECRET1234567890\n", "doc-1");
    const rawSnap = hub.subscribe("stream-raw", "call-raw", {
      id: "doc-1:sub-raw",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(rawSnap.text, "OPENAI_API_KEY=[REDACTED]\n");
  } finally {
    hub.dispose();
  }
});

test("chunk-queue UTF-8 trimming preserves exact multi-byte boundaries across chunks and oversized appends", () => {
  const referenceTrimFront = (text: string, maxBytes: number): string => {
    const buf = Buffer.from(text, "utf8");
    if (buf.length <= maxBytes) return text;
    let start = buf.length - maxBytes;
    while (start < buf.length && (buf[start]! & 0xc0) === 0x80) {
      start += 1;
    }
    return buf.subarray(start).toString("utf8");
  };

  const maxTailBytes = 10;
  const hub = new CommandOutputHub({ maxTailBytes });
  try {
    // Mix 1-byte ('a'), 2-byte ('é'), 3-byte ('中'), and 4-byte ('🚀') UTF-8 characters across chunks.
    const chunks = ["ab", "é", "🚀", "中", "cd", "🚀", "ef", "é中"];
    let full = "";
    hub.begin("stream-utf8", "call-utf8", "doc-1");
    for (let i = 0; i < chunks.length; i += 1) {
      const chunk = chunks[i]!;
      full += chunk;
      hub.append("stream-utf8", "call-utf8", chunk, "doc-1", { preRedacted: true });
      const snap = hub.subscribe("stream-utf8", "call-utf8", {
        id: `doc-1:sub-${i}`,
        ownerDocumentId: "doc-1",
        send: () => undefined,
      });
      const expected = referenceTrimFront(full, maxTailBytes);
      assert.equal(snap.text, expected, `mismatch at step ${i}`);
      assert.ok(Buffer.byteLength(snap.text, "utf8") <= maxTailBytes);
      hub.unsubscribe("stream-utf8", "call-utf8", `doc-1:sub-${i}`, "doc-1");
    }

    // Single chunk larger than maxTailBytes clears queue and trims on UTF-8 boundary.
    const oversized = "prefix🚀中é12345";
    hub.append("stream-utf8", "call-utf8", oversized, "doc-1", { preRedacted: true });
    const oversizedSnap = hub.subscribe("stream-utf8", "call-utf8", {
      id: "doc-1:sub-over",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(oversizedSnap.text, referenceTrimFront(oversized, maxTailBytes));
    assert.equal(oversizedSnap.truncated, true);
    assert.ok(Buffer.byteLength(oversizedSnap.text, "utf8") <= maxTailBytes);
  } finally {
    hub.dispose();
  }
});

test("replaceTailChars trims accurately across multiple chunk-queue boundaries", () => {
  const hub = new CommandOutputHub({ maxTailBytes: 1024 });
  try {
    hub.begin("stream-replace", "call-replace", "doc-1");
    hub.append("stream-replace", "call-replace", "hello ", "doc-1", { preRedacted: true });
    hub.append("stream-replace", "call-replace", "ghp_", "doc-1", { preRedacted: true });
    hub.append("stream-replace", "call-replace", "12345678", "doc-1", { preRedacted: true });
    // Replace across the last two chunks ("ghp_" + "12345678" = 12 chars).
    hub.append("stream-replace", "call-replace", "[REDACTED]\n", "doc-1", {
      preRedacted: true,
      replaceTailChars: 12,
    });

    const snap = hub.subscribe("stream-replace", "call-replace", {
      id: "doc-1:sub-1",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(snap.text, "hello [REDACTED]\n");

    // Replacing more chars than the entire tail clears it cleanly before appending.
    hub.append("stream-replace", "call-replace", "fresh\n", "doc-1", {
      preRedacted: true,
      replaceTailChars: 999,
    });
    const snap2 = hub.subscribe("stream-replace", "call-replace", {
      id: "doc-1:sub-2",
      ownerDocumentId: "doc-1",
      send: () => undefined,
    });
    assert.equal(snap2.text, "fresh\n");
  } finally {
    hub.dispose();
  }
});
