// The per-frame feedback store (design mode v2 Phase 4b, S153, S156, S170,
// S176, S181): one error per frame with its precedence and clearing rules,
// the updated mark, and the signals a save counts.

import assert from "node:assert/strict";
import { afterEach, mock, test } from "node:test";
import {
  clearFrameUpdated,
  fileLastChangedEpochMs,
  forgetFrameFeedback,
  frameFeedback,
  hideFrameError,
  markFrameCounted,
  markFrameUpdated,
  noteFileSaved,
  noteFrameSignal,
  noteLoadFailed,
  notePageActionWrite,
  notePageError,
  noteServerState,
  onFrameSignal,
  pageActionWrote,
  resetFrameFeedbackForTests,
  subscribeFrameFeedback,
} from "./app-frame-feedback";

afterEach(() => {
  mock.timers.reset();
  resetFrameFeedbackForTests();
});

const page = (message: string) => ({
  origin: "page" as const,
  kind: "error" as const,
  message,
  more: 0,
});
const server = {
  origin: "server" as const,
  message: "The app's dev server stopped (exit code 1).",
  exitCode: 1,
};

test("the first page error since a clean load is kept, and later ones only add to more", () => {
  notePageError("f1", page("Boom"), 10);
  notePageError("f1", page("Second"), 20);
  notePageError("f1", { ...page("Third"), kind: "rejection" }, 30);
  const { error, lastErrorAt } = frameFeedback("f1");
  assert.deepEqual(error, { origin: "page", kind: "error", message: "Boom", more: 2 });
  assert.equal(lastErrorAt, 30);
  assert.equal(frameFeedback("other").error, null, "another frame is untouched");
});

test("a page error clears 500 ms after the next ready or hmr, but not after settled", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  notePageError("f1", page("Boom"), 0);
  noteFrameSignal("f1", "settled", 100);
  mock.timers.tick(1000);
  assert.equal(frameFeedback("f1").error?.message, "Boom", "settled never clears");
  noteFrameSignal("f1", "hmr", 1100);
  mock.timers.tick(499);
  assert.equal(frameFeedback("f1").error?.message, "Boom");
  mock.timers.tick(1);
  assert.equal(frameFeedback("f1").error, null);
  notePageError("f1", page("Again"), 2000);
  noteFrameSignal("f1", "ready", 2100, { counts: false });
  mock.timers.tick(500);
  assert.equal(frameFeedback("f1").error, null, "a mount's first ready clears too");
});

test("an error inside the 500 ms clear replaces the old one, with more reset", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  notePageError("f1", page("Old"), 0);
  notePageError("f1", page("Old again"), 1);
  noteFrameSignal("f1", "hmr", 100);
  mock.timers.tick(200);
  notePageError("f1", page("New"), 300);
  mock.timers.tick(1000);
  assert.deepEqual(frameFeedback("f1").error, {
    origin: "page",
    kind: "error",
    message: "New",
    more: 0,
  });
});

test("server beats load beats page, and each clears by its own rule", () => {
  notePageError("f1", page("Boom"), 0);
  noteLoadFailed("f1", "The app's server refused the connection.", 10);
  assert.equal(frameFeedback("f1").error?.origin, "load");
  notePageError("f1", page("Under the load"), 20);
  assert.equal(
    frameFeedback("f1").error?.origin,
    "load",
    "a page error doesn't replace a load error",
  );
  noteServerState("f1", server);
  noteLoadFailed("f1", "The page took too long to load.", 30);
  assert.equal(frameFeedback("f1").error?.origin, "server");
  noteServerState("f1", null);
  assert.equal(frameFeedback("f1").error, null, "the crash clears when the phase leaves crashed");
  noteLoadFailed("f1", "The app answered 500 for /broken-500.", 40);
  noteFrameSignal("f1", "ready", 50, { counts: false });
  assert.equal(frameFeedback("f1").error, null, "a load error clears on the next ready at once");
});

test("a new error shows again after the person hid the last one", () => {
  noteLoadFailed("f1", "The app's server refused the connection.", 0);
  hideFrameError("f1");
  assert.equal(frameFeedback("f1").errorHidden, true);
  notePageError("f1", page("Boom"), 10);
  assert.equal(
    frameFeedback("f1").errorHidden,
    true,
    "a page error under a hidden load error stays hidden",
  );
  noteServerState("f1", server);
  assert.equal(frameFeedback("f1").errorHidden, false);
});

test("signals record when they came; a mount's first ready doesn't, and listeners hear the counted ones", () => {
  const heard: Array<[string, number]> = [];
  const off = onFrameSignal((frameId, at) => heard.push([frameId, at]));
  noteFrameSignal("f1", "ready", 5, { counts: false });
  assert.equal(frameFeedback("f1").lastSignalAt, null);
  noteFrameSignal("f1", "hmr", 10);
  noteFrameSignal("f1", "settled", 20);
  off();
  noteFrameSignal("f1", "ready", 30);
  assert.deepEqual(heard, [
    ["f1", 10],
    ["f1", 20],
  ]);
  assert.equal(frameFeedback("f1").lastSignalAt, 30);
  assert.equal(
    frameFeedback("f1").lastChangedEpochMs,
    null,
    "mount/reload signals do not mark a Ready for Dev frame code-saved",
  );
});

test("H7: only markFrameUpdated sets lastChangedEpochMs, and noteFileSaved tracks static file saves per workspace", () => {
  noteFrameSignal("f1", "ready", 10);
  noteFrameSignal("f1", "hmr", 20);
  assert.equal(frameFeedback("f1").lastChangedEpochMs, null);
  markFrameUpdated("f1");
  assert.equal(typeof frameFeedback("f1").lastChangedEpochMs, "number");

  assert.equal(fileLastChangedEpochMs("ws-1", "design/landing.html"), null);
  noteFileSaved("ws-1", "design/landing.html", 1700000000000);
  assert.equal(fileLastChangedEpochMs("ws-1", "design/landing.html"), 1700000000000);
  assert.equal(fileLastChangedEpochMs("ws-2", "design/landing.html"), null);
});

test("updated, counted and forgetting: a remount keeps the entry, a route change or removal forgets it", () => {
  markFrameUpdated("f1");
  markFrameCounted("f1", 42);
  notePageError("f1", page("Boom"), 1);
  assert.equal(frameFeedback("f1").updated, true);
  assert.equal(typeof frameFeedback("f1").lastChangedEpochMs, "number");
  assert.equal(frameFeedback("f1").lastCountedAt, 42);
  clearFrameUpdated("f1");
  assert.equal(frameFeedback("f1").updated, false);
  assert.equal(frameFeedback("f1").error?.message, "Boom");
  forgetFrameFeedback("f1");
  assert.deepEqual(frameFeedback("f1"), {
    error: null,
    errorHidden: false,
    updated: false,
    lastSignalAt: null,
    lastChangedEpochMs: null,
    lastCountedAt: null,
    lastErrorAt: null,
  });
});

test("more is bounded at 10 000", () => {
  notePageError("f1", page("Boom"), 0);
  for (let index = 0; index < 10_050; index += 1) notePageError("f1", page("Loop"), index);
  const error = frameFeedback("f1").error;
  assert.equal(error?.origin === "page" ? error.more : null, 10_000);
});

test("a flood of repeat page errors tells listeners a few times a second, while the entry is current at once; a new error tells them at once (S327)", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  let told = 0;
  const off = subscribeFrameFeedback(() => (told += 1));
  try {
    notePageError("f1", page("Boom"), 0);
    assert.equal(told, 1, "the first error is told at once");
    for (let index = 1; index <= 100; index += 1) {
      mock.timers.tick(10);
      notePageError("f1", page(`Again ${index}`), index * 10);
      assert.equal(
        frameFeedback("f1").lastErrorAt,
        index * 10,
        "read straight away, the entry is current",
      );
    }
    mock.timers.tick(250);
    const shown = frameFeedback("f1").error;
    assert.equal(shown?.origin === "page" ? shown.more : null, 100);
    assert.ok(told <= 1 + 5, `told ${told} times for one second of errors`);
    const before = told;
    noteServerState("f1", server);
    assert.equal(told, before + 1, "a server error over it is told at once");
  } finally {
    off();
  }
});

test("5c round 1 (M1): a page action's write window holds saves of its app only, ends where its reply sets it, and goes when cleared", () => {
  const first = notePageActionWrite("ws-1", ".", 1000, 70_000);
  assert.equal(pageActionWrote("ws-1", ".", 999), false, "before the click");
  assert.equal(pageActionWrote("ws-1", ".", 1500), true);
  assert.equal(pageActionWrote("ws-1", "web", 1500), false, "another app of the workspace");
  assert.equal(pageActionWrote("ws-2", ".", 1500), false, "another workspace");
  first.setUntil(7000);
  assert.equal(pageActionWrote("ws-1", ".", 6999), true);
  assert.equal(pageActionWrote("ws-1", ".", 7001), false, "after the reply's window");
  // A second action on the same app keeps its own window when the first is cleared.
  const second = notePageActionWrite("ws-1", ".", 2000, 9000);
  first.clear();
  assert.equal(pageActionWrote("ws-1", ".", 8000), true);
  second.clear();
  assert.equal(pageActionWrote("ws-1", ".", 8000), false);
});
