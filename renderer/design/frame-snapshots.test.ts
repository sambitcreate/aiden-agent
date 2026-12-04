// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import test from "node:test";
import {
  DESIGN_SNAPSHOT_LIMIT,
  FrameSnapshotCache,
  captureFrameSnapshot,
  componentSnapshotKey,
  componentSnapshotStableKey,
  stableKeyFromComponentSnapshotKey,
} from "./frame-snapshots";

test("the cache keeps the 60 most recently used snapshots", () => {
  const cache = new FrameSnapshotCache();
  for (let index = 0; index < DESIGN_SNAPSHOT_LIMIT; index += 1)
    cache.set(`f${index}`, 0, `data:${index}`);
  // Reading f0 makes it the most recently used, so f1 is the oldest now.
  assert.equal(cache.get("f0", 0), "data:0");
  cache.set("extra", 0, "data:extra");
  assert.equal(cache.get("f1", 0), undefined, "the least recently used snapshot is dropped");
  assert.equal(cache.get("f0", 0), "data:0");
  assert.equal(cache.get("extra", 0), "data:extra");
  assert.equal(cache.get(`f${DESIGN_SNAPSHOT_LIMIT - 1}`, 0), `data:${DESIGN_SNAPSHOT_LIMIT - 1}`);
});

test("a snapshot belongs to one version of the frame's file", () => {
  const cache = new FrameSnapshotCache();
  cache.set("page", 3, "data:old");
  assert.equal(cache.get("page", 3), "data:old");
  assert.equal(cache.get("page", 4), undefined, "a newer file version invalidates it");
  cache.set("page", 4, "data:new");
  assert.equal(cache.get("page", 4), "data:new");
  assert.equal(cache.get("page", 3), undefined, "and the old version's picture is gone");
});

test("subscribers hear about new snapshots", () => {
  const cache = new FrameSnapshotCache();
  let heard = 0;
  const stop = cache.subscribe(() => (heard += 1));
  cache.set("a", 0, "data:a");
  stop();
  cache.set("b", 0, "data:b");
  assert.equal(heard, 1);
});

test("capturing asks main for the frame's rectangle and stores the picture", async () => {
  const calls = installBotTestIpc({
    "designCanvas:capture": () => ({ dataUrl: "data:image/png;base64,AAAA" }),
  });
  const cache = new FrameSnapshotCache();
  const url = await captureFrameSnapshot(cache, "page", 2, {
    x: 10.4,
    y: 20,
    width: 300,
    height: 200,
  });
  assert.equal(url, "data:image/png;base64,AAAA");
  assert.equal(cache.get("page", 2), url);
  const capture = calls.find((call) => call.channel === "designCanvas:capture");
  assert.deepEqual(capture?.args, [{ x: 10.4, y: 20, width: 300, height: 200 }]);
});

test("a failed capture keeps the snapshot the frame already had", async () => {
  const cache = new FrameSnapshotCache();
  cache.set("page", 2, "data:kept");
  installBotTestIpc({ "designCanvas:capture": () => ({ error: "unavailable" }) });
  assert.equal(
    await captureFrameSnapshot(cache, "page", 2, { x: 0, y: 0, width: 10, height: 10 }),
    undefined,
  );
  installBotTestIpc({
    "designCanvas:capture": () => {
      throw new Error("window closed");
    },
  });
  assert.equal(
    await captureFrameSnapshot(cache, "page", 2, { x: 0, y: 0, width: 10, height: 10 }),
    undefined,
  );
  assert.equal(cache.get("page", 2), "data:kept");
});

test("a capture still on its way when the frame's picture is forgotten is not kept", async () => {
  let answer: (value: { dataUrl: string }) => void = () => undefined;
  installBotTestIpc({ "designCanvas:capture": () => new Promise((resolve) => (answer = resolve)) });
  const cache = new FrameSnapshotCache();
  const capture = captureFrameSnapshot(cache, "page", 2, { x: 0, y: 0, width: 10, height: 10 });
  // The page is edited in place while the capture runs.
  cache.forget("page");
  answer({ dataUrl: "data:before-the-edit" });
  assert.equal(await capture, undefined);
  assert.equal(cache.get("page", 2), undefined, "the picture from before the edit is not kept");

  // A capture that starts after the edit is kept as usual.
  installBotTestIpc({ "designCanvas:capture": () => ({ dataUrl: "data:after-the-edit" }) });
  assert.equal(
    await captureFrameSnapshot(cache, "page", 2, { x: 0, y: 0, width: 10, height: 10 }),
    "data:after-the-edit",
  );
  assert.equal(cache.get("page", 2), "data:after-the-edit");
});

test("a capture that ends after a later picture was kept leaves that picture in place", async () => {
  let answer: (value: { dataUrl: string }) => void = () => undefined;
  installBotTestIpc({ "designCanvas:capture": () => new Promise((resolve) => (answer = resolve)) });
  const cache = new FrameSnapshotCache();
  const capture = captureFrameSnapshot(cache, "page", 2, { x: 0, y: 0, width: 10, height: 10 });
  // The page reloaded as version 3 and was pictured while the first capture ran.
  cache.set("page", 3, "data:newer");
  answer({ dataUrl: "data:older" });
  assert.equal(await capture, undefined);
  assert.equal(cache.get("page", 3), "data:newer");
});

test("of two captures on their way at once, the picture from the one that started last is kept", async () => {
  const answers: Array<(value: { dataUrl: string }) => void> = [];
  installBotTestIpc({
    "designCanvas:capture": () => new Promise((resolve) => answers.push(resolve)),
  });
  const rect = { x: 0, y: 0, width: 10, height: 10 };

  // The earlier capture comes back first: the later one still replaces it.
  const cache = new FrameSnapshotCache();
  const first = captureFrameSnapshot(cache, "page", 2, rect);
  const second = captureFrameSnapshot(cache, "page", 2, rect);
  answers[0]!({ dataUrl: "data:first" });
  assert.equal(await first, "data:first");
  answers[1]!({ dataUrl: "data:second" });
  assert.equal(await second, "data:second");
  assert.equal(cache.get("page", 2), "data:second");

  // The later capture comes back first: the earlier one does not replace it.
  answers.length = 0;
  const other = new FrameSnapshotCache();
  const earlier = captureFrameSnapshot(other, "page", 2, rect);
  const later = captureFrameSnapshot(other, "page", 2, rect);
  answers[1]!({ dataUrl: "data:later" });
  assert.equal(await later, "data:later");
  answers[0]!({ dataUrl: "data:earlier" });
  assert.equal(await earlier, undefined);
  assert.equal(other.get("page", 2), "data:later");
});

test("6c: componentSnapshotKey distinguishes every visual input dimension", () => {
  const base = {
    boardRunKey: "http://127.0.0.1:5174#10",
    saveGen: 0,
    viewport: { width: 480, height: 200 },
    appScheme: "light" as const,
    dark: false,
  };
  const keys = [
    componentSnapshotKey(base),
    componentSnapshotKey({ ...base, boardRunKey: "http://127.0.0.1:5174#11" }),
    componentSnapshotKey({ ...base, saveGen: 1 }),
    componentSnapshotKey({ ...base, viewport: { width: 481, height: 200 } }),
    componentSnapshotKey({ ...base, viewport: { width: 480, height: 201 } }),
    componentSnapshotKey({ ...base, appScheme: "dark" }),
    componentSnapshotKey({ ...base, dark: true }),
  ];
  assert.equal(new Set(keys).size, keys.length);
});

test("6c: peek returns dataUrl and source without mutating LRU order while get promotes MRU", () => {
  const cache = new FrameSnapshotCache(2);
  cache.set("a", "k1", "data:a", undefined, "screen");
  cache.set("b", "k1", "data:b", undefined, "offscreen");
  // Peeking 'a' does NOT make 'a' MRU, so inserting 'c' still evicts 'a'.
  assert.deepEqual(cache.peek("a", "k1"), { dataUrl: "data:a", source: "screen" });
  assert.deepEqual(cache.peek("b", "k1"), { dataUrl: "data:b", source: "offscreen" });
  assert.equal(cache.peek("a", "k2"), undefined);
  cache.set("c", "k1", "data:c", undefined, "offscreen");
  assert.equal(cache.peek("a", "k1"), undefined, "peek must not promote 'a' in LRU");
  assert.deepEqual(cache.peek("b", "k1"), { dataUrl: "data:b", source: "offscreen" });
  // Reading via get DOES promote 'b' so 'c' is evicted next.
  assert.equal(cache.get("b", "k1"), "data:b");
  cache.set("d", "k1", "data:d", undefined, "offscreen");
  assert.equal(cache.peek("c", "k1"), undefined);
  assert.deepEqual(cache.peek("b", "k1"), { dataUrl: "data:b", source: "offscreen" });
});

test("6c: byte-budget LRU evicts oldest entries under count limit and forget reclaims bytes", () => {
  const cache = new FrameSnapshotCache(60, 25);
  cache.set("a", "k", "0123456789", undefined, "offscreen"); // 10 bytes
  cache.set("b", "k", "0123456789", undefined, "offscreen"); // 20 bytes
  assert.equal(cache.byteSize(), 20);
  // Touch 'a' so 'b' is LRU
  assert.equal(cache.get("a", "k"), "0123456789");
  // Inserting 'c' (10 bytes -> 30 > 25) evicts 'b'
  cache.set("c", "k", "abcdefghij", undefined, "offscreen");
  assert.equal(cache.peek("b", "k"), undefined);
  assert.equal(cache.peek("a", "k")?.dataUrl, "0123456789");
  assert.equal(cache.peek("c", "k")?.dataUrl, "abcdefghij");
  assert.equal(cache.byteSize(), 20);
  // Replacing 'a' with a smaller payload adjusts byteSize accurately
  cache.set("a", "k2", "1234", undefined, "offscreen");
  assert.equal(cache.byteSize(), 14);
  // Forgetting 'c' reclaims its bytes
  cache.forget("c");
  assert.equal(cache.byteSize(), 4);
  // Single entry larger than cap stays (entries.size > 1 guard)
  cache.set("huge", "k", "x".repeat(40), undefined, "offscreen");
  assert.equal(cache.peek("a", "k2"), undefined);
  assert.equal(cache.peek("huge", "k")?.dataUrl.length, 40);
  assert.equal(cache.byteSize(), 40);
});

test("6c (UI m2): peekLatest returns latest entry without touching LRU and stableKey ignores saveGen only", () => {
  const base = {
    boardRunKey: "http://127.0.0.1:5174#10",
    viewport: { width: 480, height: 200 },
    appScheme: "light" as const,
    dark: false,
  };
  const k0 = componentSnapshotKey({ ...base, saveGen: 0 });
  const k1 = componentSnapshotKey({ ...base, saveGen: 1 });
  const kDark = componentSnapshotKey({ ...base, saveGen: 0, dark: true });
  const stable = componentSnapshotStableKey(base);
  assert.equal(stableKeyFromComponentSnapshotKey(k0), stable);
  assert.equal(stableKeyFromComponentSnapshotKey(k1), stable);
  assert.notEqual(stableKeyFromComponentSnapshotKey(kDark), stable);
  assert.equal(stableKeyFromComponentSnapshotKey(42), null);

  const cache = new FrameSnapshotCache(2);
  cache.set("a", k0, "data:a0", undefined, "offscreen");
  cache.set("b", k0, "data:b0", undefined, "offscreen");
  assert.deepEqual(cache.peekLatest("a"), { version: k0, dataUrl: "data:a0", source: "offscreen" });
  // peekLatest does not touch LRU: inserting 'c' still evicts 'a'
  cache.set("c", k0, "data:c0", undefined, "offscreen");
  assert.equal(cache.peekLatest("a"), undefined);
});
