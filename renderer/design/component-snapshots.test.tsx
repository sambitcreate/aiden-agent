// Behavioral tests for offscreen component snapshot scheduling (design mode
// v2 Phase 6c, S445, S446, B1, M1–M4, m2, m9, n4, R2-n1, R2-n2).

import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, render } from "@testing-library/react";
import { DESIGN_APP_SAVED_CHANNEL } from "../shared/design-canvas/app-saved";
import type { DesignBoardSnapshot, DesignBoardStatus } from "../shared/design-app";
import type { DesignFrame } from "../shared/design-canvas/schema";
import {
  COMPONENT_SNAPSHOT_DEBOUNCE_MS,
  COMPONENT_SNAPSHOT_MAX_BATCH,
  COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS,
  COMPONENT_SNAPSHOT_SAVE_RECHECK_MS,
  COMPONENT_SNAPSHOT_SAVE_SETTLE_MS,
  COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS,
  boardRunKeyFor,
  recordBoardSaveForTests,
  resetBoardSaveGenerationsForTests,
  selectOffLiveComponentTargets,
  useAppliedAppearanceScheme,
  useBoardSaveGenerations,
  useComponentSnapshots,
  type ComponentSnapshotApi,
} from "./component-snapshots";
import { FrameSnapshotCache, componentSnapshotKey } from "./frame-snapshots";

afterEach(() => {
  cleanup();
  resetBoardSaveGenerationsForTests();
  delete document.documentElement.dataset.appearanceScheme;
});

function card(id: string, overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "component",
    title: id,
    x: 0,
    y: 0,
    w: 260,
    h: 176,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: id,
    viewport: { width: 260, height: 140 },
    scale: 1,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

function runningBoard(overrides: Partial<DesignBoardStatus> = {}): DesignBoardStatus {
  return {
    workspaceId: "ws-1",
    appRoot: ".",
    frameworkLabel: "Vite",
    phase: "running",
    since: 10,
    origin: "http://127.0.0.1:5174",
    port: 5174,
    runtime: "app-vite",
    revision: 1,
    ...overrides,
  };
}

function boardSnap(boards: DesignBoardStatus[] = [runningBoard()]): DesignBoardSnapshot {
  return { workspaceId: "ws-1", boards };
}

test("selectOffLiveComponentTargets respects zoom floor, area sort, M1 screen upgrade, m9 non-touching peek, and batch cap", () => {
  const cache = new FrameSnapshotCache(2);
  const runKey = boardRunKeyFor(runningBoard())!;
  const keyFor = (w: number, h: number) =>
    componentSnapshotKey({
      boardRunKey: runKey,
      saveGen: 0,
      viewport: { width: w, height: h },
      appScheme: "light",
      dark: false,
    });

  // Populate cache: 'screen-card' has a screen capture (M1: must STILL be targeted!),
  // 'done-card' has an offscreen capture (must be skipped).
  cache.set("screen-card", keyFor(260, 140), "data:screen", undefined, "screen");
  cache.set("done-card", keyFor(260, 140), "data:offscreen", undefined, "offscreen");

  const frames: DesignFrame[] = [
    card("live-card", { x: 0, y: 0, w: 400, h: 300 }),
    card("hidden-card", { x: 0, y: 0, w: 400, h: 300, hidden: true }),
    card("offscreen-card", { x: 5000, y: 0, w: 300, h: 200 }),
    card("small-card", { x: 10, y: 10, w: 200, h: 120, viewport: { width: 200, height: 84 } }),
    card("large-card", { x: 250, y: 10, w: 480, h: 240, viewport: { width: 480, height: 204 } }),
    card("screen-card", { x: 10, y: 300, w: 260, h: 176 }),
    card("done-card", { x: 300, y: 300, w: 260, h: 176 }),
    card("skipped-card", { x: 600, y: 300, w: 260, h: 176 }),
  ];

  const skipped = new Map([["skipped-card", keyFor(260, 140)]]);
  const common = {
    frames,
    view: { w: 1200, h: 800 },
    live: new Set(["live-card"]),
    boardSnapshot: boardSnap(),
    workspaceId: "ws-1",
    saveStateOf: () => ({ gen: 0, lastSavedAt: 0 }),
    appScheme: "light" as const,
    cache,
    skipped,
    enabled: true,
    hidden: false,
  };

  // Zoom < 0.25 -> empty
  assert.deepEqual(
    selectOffLiveComponentTargets({ ...common, viewport: { x: 0, y: 0, zoom: 0.24 } }),
    [],
  );
  // Hidden or disabled -> empty
  assert.deepEqual(
    selectOffLiveComponentTargets({ ...common, viewport: { x: 0, y: 0, zoom: 1 }, hidden: true }),
    [],
  );
  assert.deepEqual(
    selectOffLiveComponentTargets({ ...common, viewport: { x: 0, y: 0, zoom: 1 }, enabled: false }),
    [],
  );

  // Zoom >= 0.25 -> sorted by area desc, includes screen-card (M1), excludes done/live/hidden/offscreen/skipped
  const targets = selectOffLiveComponentTargets({
    ...common,
    viewport: { x: 0, y: 0, zoom: 0.25 },
  });
  assert.deepEqual(
    targets.map((t) => t.frameId),
    ["large-card", "screen-card", "small-card"],
  );

  // m9: peek during selection must NOT have promoted 'screen-card' above 'done-card' in LRU!
  cache.set("evictor", "k", "data:evictor", undefined, "offscreen");
  assert.equal(
    cache.peek("screen-card", keyFor(260, 140)),
    undefined,
    "oldest entry evicted because peek did not touch LRU",
  );
  assert.equal(cache.peek("done-card", keyFor(260, 140))?.dataUrl, "data:offscreen");

  // R2-m1: previously captured offscreen card whose cache entry was replaced by a lower-res "screen" capture
  // must STILL be targeted for offscreen upgrade, whereas an evicted entry (!cached) stays skipped.
  const r2Cache = new FrameSnapshotCache(2);
  r2Cache.set("screen-replaced", keyFor(260, 140), "data:screen-blur", undefined, "screen");
  const r2Captured = new Map([
    ["screen-replaced", keyFor(260, 140)],
    ["evicted-card", keyFor(260, 140)],
  ]);
  const r2Targets = selectOffLiveComponentTargets({
    ...common,
    frames: [
      card("screen-replaced", { x: 10, y: 10, w: 260, h: 176 }),
      card("evicted-card", { x: 300, y: 10, w: 260, h: 176 }),
    ],
    live: new Set(),
    skipped: new Map(),
    cache: r2Cache,
    capturedKeys: r2Captured,
    viewport: { x: 0, y: 0, zoom: 1 },
  });
  assert.deepEqual(
    r2Targets.map((t) => t.frameId),
    ["screen-replaced"],
    "screen capture at previously captured key upgrades back to offscreen, while evicted entry stays skipped",
  );

  // Batch cap (24)
  const many = Array.from({ length: 30 }, (_, i) =>
    card(`c-${i}`, { x: i * 10, y: 0, w: 100, h: 100 }),
  );
  const capped = selectOffLiveComponentTargets({
    ...common,
    frames: many,
    live: new Set(),
    skipped: new Map(),
    viewport: { x: 0, y: 0, zoom: 1 },
  });
  assert.equal(capped.length, COMPONENT_SNAPSHOT_MAX_BATCH);
});

test("M2: module-level boardSaveGenerations keeps counting while canvas is unmounted", () => {
  installBotTestIpc();
  const emitSave = (appRoot = ".") => {
    emitBotTestNotification(DESIGN_APP_SAVED_CHANNEL, {
      workspaceId: "ws-1",
      appRoot,
      elapsedMs: 12,
    });
  };

  let seenGen = -1;
  function Probe() {
    const saves = useBoardSaveGenerations("ws-1", true);
    seenGen = saves.saveGenOf(".");
    return null;
  }

  const first = render(<Probe />);
  assert.equal(seenGen, 0);
  act(() => emitSave("."));
  assert.equal(seenGen, 1);

  // Unmount canvas, emit another save while unmounted, then remount
  first.unmount();
  emitSave(".");
  render(<Probe />);
  assert.equal(
    seenGen,
    2,
    "remounted canvas must read monotonic saveGen including saves while unmounted",
  );
});

test("M3 + R2-n2: save burst settles 850 ms trailing and identical-bytes recapture triggers 1 bounded recheck", async (t) => {
  installBotTestIpc();
  let fakeNow = 10_000;
  t.mock.timers.enable({ apis: ["setTimeout"] });

  const cache = new FrameSnapshotCache();
  const captured: Array<{ chatId: string; frameId: string }> = [];
  const cancels: Array<{ chatId: string; frameIds?: readonly string[] }> = [];
  let flushCount = 0;
  let nextDataUrl = "data:image/png;base64,V1";
  let holdNextCapture = false;
  let releaseHeldCapture: ((res: { error: "canceled" }) => void) | null = null;
  const api: ComponentSnapshotApi = {
    captureComponentSnapshot: (chatId, frameId) => {
      captured.push({ chatId, frameId });
      if (holdNextCapture) {
        holdNextCapture = false;
        return new Promise((resolve) => {
          releaseHeldCapture = resolve;
        });
      }
      return Promise.resolve({
        dataUrl: nextDataUrl,
        origin: "http://127.0.0.1:5174",
        viewport: { width: 260, height: 140 },
        appScheme: "light",
        frameDark: false,
        width: 260,
        height: 140,
        bytes: nextDataUrl.length,
      });
    },
    cancelComponentSnapshots: async (chatId, frameIds) => {
      cancels.push({ chatId, ...(frameIds ? { frameIds } : {}) });
      return true;
    },
  };

  const frames = [card("c1")];
  const snap = boardSnap();

  function Harness({ live }: { live: ReadonlySet<string> }) {
    const saves = useBoardSaveGenerations("ws-1", true);
    useComponentSnapshots({
      chatId: "chat-1",
      workspaceId: "ws-1",
      frames,
      viewport: { x: 0, y: 0, zoom: 1 },
      view: { w: 1200, h: 800 },
      live,
      boardSnapshot: snap,
      appScheme: "light",
      saveStateOf: saves.saveStateOf,
      saveVersion: saves.version,
      enabled: true,
      hidden: false,
      flushCanvas: async () => {
        flushCount += 1;
        return true;
      },
      cache,
      api,
      now: () => fakeNow,
    });
    return null;
  }

  const view = render(<Harness live={new Set()} />);

  // Initial capture after 150 ms debounce
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(captured.length, 1);
  assert.equal(flushCount, 1);

  // Burst of 3 saves spaced 200 ms apart -> settles 850 ms after the LAST save!
  for (let i = 0; i < 3; i += 1) {
    await act(async () => {
      fakeNow += 200;
      t.mock.timers.tick(200);
      recordBoardSaveForTests({ workspaceId: "ws-1", appRoot: "." }, fakeNow);
      await Promise.resolve();
    });
  }
  // 500 ms after last save: still settling, no recapture yet
  await act(async () => {
    fakeNow += 500;
    t.mock.timers.tick(500);
    await Promise.resolve();
  });
  assert.equal(captured.length, 1, "must wait full 850 ms trailing settle after burst");

  // Finish remaining 350 ms -> recapture runs, returns IDENTICAL bytes ("V1") -> schedules 1 recheck at +1000 ms
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_SAVE_SETTLE_MS - 500;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS - 500);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(captured.length, 2);

  // Now Vite finishes rebuilding and returns V2 on the 1-shot recheck at +1000 ms
  nextDataUrl = "data:image/png;base64,V2";
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_SAVE_RECHECK_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_SAVE_RECHECK_MS);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(captured.length, 3, "1-shot recheck ran after 1000 ms");
  assert.equal(flushCount, 3, "R2-n2: recheck reused flushCanvas");
  const key3 = componentSnapshotKey({
    boardRunKey: boardRunKeyFor(runningBoard())!,
    saveGen: 3,
    viewport: { width: 260, height: 140 },
    appScheme: "light",
    dark: false,
  });
  assert.equal(cache.peek("c1", key3)?.dataUrl, "data:image/png;base64,V2");

  // Advancing further triggers NO second recheck
  await act(async () => {
    fakeNow += 5000;
    t.mock.timers.tick(5000);
    await Promise.resolve();
  });
  assert.equal(captured.length, 3, "recheck is bounded to at most 1");

  // R1-m1: another identical-bytes save enters its 1-shot recheck capture; promoting live
  // while that recheck is pending must invoke sender-scoped cancelComponentSnapshots!
  await act(async () => {
    fakeNow += 100;
    t.mock.timers.tick(100);
    recordBoardSaveForTests({ workspaceId: "ws-1", appRoot: "." }, fakeNow);
    await Promise.resolve();
  });
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_SAVE_SETTLE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(captured.length, 4, "identical-bytes save recapture schedules recheck");

  holdNextCapture = true;
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_SAVE_RECHECK_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_SAVE_RECHECK_MS);
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(captured.length, 5, "recheck capture is pending in flight");
  assert.equal(cancels.length, 0);

  view.rerender(<Harness live={new Set(["c1"])} />);
  assert.deepEqual(
    cancels,
    [{ chatId: "chat-1", frameIds: ["c1"] }],
    "R1-m1: promoting live mid-recheck cancels the in-flight recheck capture locally",
  );
  await act(async () => {
    releaseHeldCapture?.({ error: "canceled" });
    await Promise.resolve();
  });
  view.unmount();
});

test("B1 + m2: appearance scheme flips re-key, mismatched metadata is discarded, and flushCanvas=false skips capture", async (t) => {
  installBotTestIpc();
  let fakeNow = 5000;
  t.mock.timers.enable({ apis: ["setTimeout"] });
  document.documentElement.dataset.appearanceScheme = "light";

  const cache = new FrameSnapshotCache();
  let allowFlush = false;
  let returnedScheme: "light" | "dark" = "light";
  const calls: string[] = [];
  const api: ComponentSnapshotApi = {
    captureComponentSnapshot: async (_chatId, frameId) => {
      calls.push(frameId);
      return {
        dataUrl: `data:image/png;base64,${returnedScheme}`,
        origin: "http://127.0.0.1:5174",
        viewport: { width: 260, height: 140 },
        appScheme: returnedScheme,
        frameDark: false,
        width: 260,
        height: 140,
        bytes: 16,
      };
    },
    cancelComponentSnapshots: async () => true,
  };

  const frames = [card("c1")];
  const live = new Set<string>();
  const snap = boardSnap();
  let seenScheme: "light" | "dark" = "light";

  function Harness() {
    const scheme = useAppliedAppearanceScheme();
    seenScheme = scheme;
    useComponentSnapshots({
      chatId: "chat-1",
      workspaceId: "ws-1",
      frames,
      viewport: { x: 0, y: 0, zoom: 1 },
      view: { w: 1200, h: 800 },
      live,
      boardSnapshot: snap,
      appScheme: scheme,
      saveStateOf: () => ({ gen: 0, lastSavedAt: 0 }),
      saveVersion: 0,
      enabled: true,
      hidden: false,
      flushCanvas: async () => allowFlush,
      cache,
      api,
      now: () => fakeNow,
    });
    return null;
  }

  const view = render(<Harness />);

  // m2: flushCanvas returns false -> capture is never called
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(calls.length, 0, "capture must not run when flushCanvas fails");

  // Enable flush and flip appearance scheme to dark while main transiently returns light -> discarded!
  allowFlush = true;
  returnedScheme = "light";
  await act(async () => {
    document.documentElement.dataset.appearanceScheme = "dark";
    await Promise.resolve();
  });
  // MutationObserver in happy-dom notifies asynchronously; wait a microtask tick
  await act(async () => {
    await Promise.resolve();
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(seenScheme, "dark");
  const darkKey = componentSnapshotKey({
    boardRunKey: boardRunKeyFor(runningBoard())!,
    saveGen: 0,
    viewport: { width: 260, height: 140 },
    appScheme: "dark",
    dark: false,
  });
  assert.equal(cache.peek("c1", darkKey), undefined, "mismatched appScheme PNG must be discarded");

  // Next retry returns matching dark metadata -> stored!
  returnedScheme = "dark";
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS + 10;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS + 10);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(cache.peek("c1", darkKey)?.dataUrl, "data:image/png;base64,dark");
  view.unmount();
});

test("R2-n1 + M4 + n4: separate cancel/timeout retry counters continue batch to next card before skipping", async (t) => {
  installBotTestIpc();
  let fakeNow = 1000;
  t.mock.timers.enable({ apis: ["setTimeout"] });

  const cache = new FrameSnapshotCache();
  const order: string[] = [];
  const resultsA: Array<{ error: "canceled" | "timeout" } | { dataUrl: string }> = [
    { error: "canceled" },
    { error: "timeout" },
    { error: "canceled" },
    { error: "timeout" },
  ];
  const api: ComponentSnapshotApi = {
    captureComponentSnapshot: async (_chatId, frameId) => {
      order.push(frameId);
      if (frameId === "a") {
        const next = resultsA.shift()!;
        if ("error" in next) return next;
        return {
          dataUrl: next.dataUrl,
          origin: "http://127.0.0.1:5174",
          viewport: { width: 400, height: 240 },
          appScheme: "light",
          frameDark: false,
          width: 400,
          height: 240,
          bytes: 8,
        };
      }
      return {
        dataUrl: "data:image/png;base64,B_OK",
        origin: "http://127.0.0.1:5174",
        viewport: { width: 260, height: 140 },
        appScheme: "light",
        frameDark: false,
        width: 260,
        height: 140,
        bytes: 8,
      };
    },
    cancelComponentSnapshots: async () => true,
  };

  // 'a' has larger area than 'b' so 'a' runs first in batch
  const frames = [
    card("a", { x: 0, y: 0, w: 400, h: 276, viewport: { width: 400, height: 240 } }),
    card("b", { x: 450, y: 0, w: 260, h: 176, viewport: { width: 260, height: 140 } }),
  ];
  const snap = boardSnap();
  let skippedCheck!: (id: string, key: string) => boolean;

  function Harness() {
    const res = useComponentSnapshots({
      chatId: "chat-1",
      workspaceId: "ws-1",
      frames,
      viewport: { x: 0, y: 0, zoom: 1 },
      view: { w: 1200, h: 800 },
      live: new Set(),
      boardSnapshot: snap,
      appScheme: "light",
      saveStateOf: () => ({ gen: 0, lastSavedAt: 0 }),
      saveVersion: 0,
      enabled: true,
      hidden: false,
      flushCanvas: async () => true,
      cache,
      api,
      now: () => fakeNow,
    });
    skippedCheck = res.isSkipped;
    return null;
  }

  render(<Harness />);

  // Pass 1: 'a' gets foreign 'canceled' (cancel retry 1/2), batch CONTINUES immediately to 'b' (R2-n1)!
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.deepEqual(order, ["a", "b"], "batch must continue to 'b' after 'a' fails transiently");

  // Retry after 500 ms -> 'a' gets 'timeout' (timeout retry 1/1 — independent of cancel counter!)
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.deepEqual(order, ["a", "b", "a"]);

  // Retry after 1500 ms -> 'a' gets 2nd 'canceled' (cancel retry 2/2 — still not skipped!)
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.deepEqual(order, ["a", "b", "a", "a"]);

  // Retry after 500 ms -> 'a' gets 2nd 'timeout' (timeout retry 2 > 1 -> skipped!)
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.deepEqual(order, ["a", "b", "a", "a", "a"]);
  const keyA = componentSnapshotKey({
    boardRunKey: boardRunKeyFor(runningBoard())!,
    saveGen: 0,
    viewport: { width: 400, height: 240 },
    appScheme: "light",
    dark: false,
  });
  assert.equal(
    skippedCheck("a", keyA),
    true,
    "a is marked skipped after exceeding timeout retry budget",
  );
});

test("M4: promoting a card to live or unmounting cancels in-flight capture locally without retrying", async (t) => {
  installBotTestIpc();
  t.mock.timers.enable({ apis: ["setTimeout"] });

  const cache = new FrameSnapshotCache();
  const cancels: Array<{ chatId: string; frameIds?: readonly string[] }> = [];
  let resolveCapture!: (val: { error: "canceled" }) => void;
  let captureCount = 0;
  const api: ComponentSnapshotApi = {
    captureComponentSnapshot: () => {
      captureCount += 1;
      return new Promise((resolve) => {
        resolveCapture = resolve;
      });
    },
    cancelComponentSnapshots: async (chatId, frameIds) => {
      cancels.push({ chatId, ...(frameIds ? { frameIds } : {}) });
      return true;
    },
  };

  const frames = [card("c1")];
  const snap = boardSnap();

  function Harness({ live }: { live: ReadonlySet<string> }) {
    useComponentSnapshots({
      chatId: "chat-1",
      workspaceId: "ws-1",
      frames,
      viewport: { x: 0, y: 0, zoom: 1 },
      view: { w: 1200, h: 800 },
      live,
      boardSnapshot: snap,
      appScheme: "light",
      saveStateOf: () => ({ gen: 0, lastSavedAt: 0 }),
      saveVersion: 0,
      enabled: true,
      hidden: false,
      flushCanvas: async () => true,
      cache,
      api,
    });
    return null;
  }

  const view = render(<Harness live={new Set()} />);

  await act(async () => {
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    await Promise.resolve();
    await Promise.resolve();
  });
  assert.equal(captureCount, 1);

  // Promote c1 to live while capture is in flight -> immediate frame-scoped cancel, zero retry
  view.rerender(<Harness live={new Set(["c1"])} />);
  assert.deepEqual(cancels, [{ chatId: "chat-1", frameIds: ["c1"] }]);
  await act(async () => {
    resolveCapture({ error: "canceled" });
    await Promise.resolve();
    t.mock.timers.tick(2000);
    await Promise.resolve();
  });
  assert.equal(captureCount, 1, "locally canceled capture must not retry");

  // Unmount -> calls workspace-scoped cancelComponentSnapshots(chatId)
  view.unmount();
  assert.deepEqual(cancels[cancels.length - 1], { chatId: "chat-1" });
});

test("R1-M1: cache eviction under tight budget does not loop offscreen captures (3 cards in limit-2 cache = exactly 3 captures)", async (t) => {
  installBotTestIpc();
  let fakeNow = 1000;
  t.mock.timers.enable({ apis: ["setTimeout"] });

  const cache = new FrameSnapshotCache(2);
  const captured: string[] = [];
  const api: ComponentSnapshotApi = {
    captureComponentSnapshot: async (_chatId, frameId) => {
      captured.push(frameId);
      return {
        dataUrl: `data:image/png;base64,${frameId}-${captured.length}`,
        origin: "http://127.0.0.1:5174",
        viewport: { width: 260, height: 140 },
        appScheme: "light",
        frameDark: false,
        width: 260,
        height: 140,
        bytes: 32,
      };
    },
    cancelComponentSnapshots: async () => true,
  };

  const frames = [
    card("c1", { x: 0, y: 0 }),
    card("c2", { x: 300, y: 0 }),
    card("c3", { x: 600, y: 0 }),
  ];
  const snap = boardSnap();

  function Harness() {
    const saves = useBoardSaveGenerations("ws-1", true);
    useComponentSnapshots({
      chatId: "chat-1",
      workspaceId: "ws-1",
      frames,
      viewport: { x: 0, y: 0, zoom: 1 },
      view: { w: 1200, h: 800 },
      live: new Set(),
      boardSnapshot: snap,
      appScheme: "light",
      saveStateOf: saves.saveStateOf,
      saveVersion: saves.version,
      enabled: true,
      hidden: false,
      flushCanvas: async () => true,
      cache,
      api,
      now: () => fakeNow,
    });
    return null;
  }

  const view = render(<Harness />);

  // Initial pass captures all 3 cards; c3 evicts c1 from the limit-2 cache.
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    for (let i = 0; i < 12; i += 1) await Promise.resolve();
  });
  assert.deepEqual(captured, ["c1", "c2", "c3"]);

  // Advance well past several debounce windows -> evicted c1 MUST NOT be recaptured in a loop!
  for (let round = 0; round < 5; round += 1) {
    await act(async () => {
      fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4;
      t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4);
      for (let i = 0; i < 6; i += 1) await Promise.resolve();
    });
  }
  assert.equal(
    captured.length,
    3,
    "evicted card must not trigger a recapture loop while its key is unchanged",
  );

  // Once the key changes (e.g. a file save), cards re-target cleanly (3 more captures, then settle again).
  await act(async () => {
    recordBoardSaveForTests({ workspaceId: "ws-1", appRoot: "." }, fakeNow);
    await Promise.resolve();
  });
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_SAVE_SETTLE_MS;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_SAVE_SETTLE_MS);
    for (let i = 0; i < 12; i += 1) await Promise.resolve();
  });
  assert.equal(captured.length, 6, "saveGen change re-targets all 3 cards once");
  await act(async () => {
    fakeNow += COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4;
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS * 4);
    for (let i = 0; i < 6; i += 1) await Promise.resolve();
  });
  assert.equal(captured.length, 6, "settled again after saveGen recapture with no eviction loop");
  view.unmount();
});

test("useComponentSnapshots supports getViewport and notifyViewportChange without parent re-renders", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let currentViewport = { x: 0, y: 0, zoom: 1 };
  let hostRenderCount = 0;
  const captured: string[] = [];
  const cache = new FrameSnapshotCache();
  const api = {
    captureComponentSnapshot: async (_chatId: string, frameId: string) => {
      captured.push(frameId);
      return {
        dataUrl: "data:image/png;base64,AA==",
        origin: "http://127.0.0.1:5174",
        viewport: { width: 260, height: 140 },
        appScheme: "light" as const,
        frameDark: false,
        width: 260,
        height: 140,
        bytes: 2,
      };
    },
    cancelComponentSnapshots: async () => true,
  };
  const frames = [card("c-offscreen", { x: 5000, y: 0, w: 300, h: 200 })];
  const snap = boardSnap();
  let snapshotsHandle: ReturnType<typeof useComponentSnapshots> | null = null;

  function Harness() {
    hostRenderCount += 1;
    const saves = useBoardSaveGenerations("ws-1", false);
    snapshotsHandle = useComponentSnapshots({
      chatId: "chat-1",
      workspaceId: "ws-1",
      frames,
      getViewport: () => currentViewport,
      view: { w: 1200, h: 800 },
      live: new Set(),
      boardSnapshot: snap,
      appScheme: "light",
      saveStateOf: saves.saveStateOf,
      saveVersion: saves.version,
      enabled: true,
      hidden: false,
      flushCanvas: async () => true,
      cache,
      api,
    });
    return null;
  }

  const view = render(<Harness />);
  assert.equal(hostRenderCount, 1);

  await act(async () => {
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS * 2);
    for (let i = 0; i < 6; i += 1) await Promise.resolve();
  });
  assert.deepEqual(captured, []);

  // Pan viewport to bring the offscreen card into view via notifyViewportChange.
  currentViewport = { x: -4900, y: 0, zoom: 1 };
  snapshotsHandle!.notifyViewportChange();
  assert.equal(hostRenderCount, 1, "notifyViewportChange must not re-render parent");

  await act(async () => {
    t.mock.timers.tick(COMPONENT_SNAPSHOT_DEBOUNCE_MS);
    for (let i = 0; i < 6; i += 1) await Promise.resolve();
  });
  assert.deepEqual(captured, ["c-offscreen"]);
  assert.equal(hostRenderCount, 1);
  view.unmount();
});
