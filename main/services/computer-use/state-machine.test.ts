import assert from "node:assert/strict";
import test from "node:test";
import {
  INITIAL_TARGET_STATE,
  applyCapture,
  applyChangesOnly,
  bindWindow,
  clearTarget,
  defaultCapturePreferences,
  invalidateSnapshot,
  readyKeyRepeat,
  recordKeyPressFailure,
  recordKeyPressSuccess,
  sameWindowIdentity,
  sameWindowSize,
  shouldSkipPostActionWait,
  startKeyRepeat,
  targetPreferences,
  targetWindow,
  type DriverActionOutcome,
  type ElementRecord,
  type WindowRecord,
} from "./state-machine.js";

const SAFARI: WindowRecord = {
  pid: 42,
  windowId: 7,
  appName: "Safari",
  title: "Example",
  bounds: { x: 100, y: 50, width: 800, height: 600 },
  zIndex: 9,
  isOnScreen: true,
};

const NOTES: WindowRecord = {
  pid: 99,
  windowId: 12,
  appName: "Notes",
  title: "Scratch",
  bounds: { x: 20, y: 20, width: 640, height: 480 },
  zIndex: 5,
  isOnScreen: true,
};

const SAMPLE_ELEMENTS: readonly ElementRecord[] = [
  { index: 0, token: "s00000001:0", role: "AXButton", label: "First" },
  { index: 1, token: "s00000001:1", role: "AXButton", label: "Second" },
];

const CONFIRMED: DriverActionOutcome = {
  effect: "confirmed",
  route: "synthetic_events",
  delivery: { mode: "background" },
};

const UNVERIFIABLE: DriverActionOutcome = {
  effect: "unverifiable",
  route: "synthetic_events",
  delivery: { mode: "background" },
};

const SUSPECTED_NOOP: DriverActionOutcome = {
  effect: "suspected_noop",
  route: "accessibility",
  delivery: { mode: "background" },
  hint: "Try clicking the parent AXRow.",
};

const PARTIAL: DriverActionOutcome = {
  effect: "partial",
  route: "synthetic_events",
  delivery: { mode: "background", delivered_count: 1 },
};

test("sameWindowIdentity and sameWindowSize enforce exact identity and 0.5pt tolerance", () => {
  assert.equal(sameWindowIdentity(SAFARI, { pid: 42, windowId: 7 }), true);
  assert.equal(sameWindowIdentity(SAFARI, { pid: 42, windowId: 8 }), false);
  assert.equal(sameWindowIdentity(SAFARI, { pid: 43, windowId: 7 }), false);

  assert.equal(sameWindowSize({ width: 800, height: 600 }, { width: 800, height: 600 }), true);
  assert.equal(
    sameWindowSize({ width: 800, height: 600 }, { width: 800.49, height: 599.51 }),
    true,
  );
  assert.equal(sameWindowSize({ width: 800, height: 600 }, { width: 800.5, height: 600 }), false);
  assert.equal(sameWindowSize({ width: 800, height: 600 }, { width: 800, height: 600.5 }), false);
  assert.equal(sameWindowSize(undefined, { width: 800, height: 600 }), false);
  assert.equal(sameWindowSize({ width: 800, height: 600 }, undefined), false);
});

test("TargetSnapshotState: initial none state, bindWindow, clearTarget, and helpers", () => {
  assert.equal(INITIAL_TARGET_STATE.kind, "none");
  assert.equal(targetWindow(INITIAL_TARGET_STATE), null);
  assert.deepEqual(targetPreferences(INITIAL_TARGET_STATE), defaultCapturePreferences());
  assert.deepEqual(invalidateSnapshot(INITIAL_TARGET_STATE), { kind: "none" });

  const bound = bindWindow(INITIAL_TARGET_STATE, SAFARI);
  assert.equal(bound.kind, "bound");
  assert.deepEqual(bound.window, SAFARI);
  assert.deepEqual(bound.prefs, { preferredAfterMode: "som" });
  assert.equal(targetWindow(bound), SAFARI);
  // Invalidating an already-bound state keeps it bound with the same prefs.
  assert.deepEqual(invalidateSnapshot(bound), bound);

  const cleared = clearTarget();
  assert.equal(cleared.kind, "none");
  assert.equal(targetWindow(cleared), null);
});

test("TargetSnapshotState: som and vision captures set prefs, elements, and screenshot frame", () => {
  const som = applyCapture(INITIAL_TARGET_STATE, {
    window: SAFARI,
    effectiveMode: "som",
    elements: SAMPLE_ELEMENTS,
    screenshot: { width: 1600, height: 1200 },
    maxImageDimension: 1024,
    platform: "darwin",
  });
  assert.equal(som.kind, "captured");
  assert.deepEqual(som.prefs, { preferredAfterMode: "som", maxImageDimension: 1024 });
  assert.equal(som.elements.size, 2);
  assert.deepEqual(som.screenshot, {
    width: 1600,
    height: 1200,
    windowSize: { width: 800, height: 600 },
  });

  const vision = applyCapture(som, {
    window: SAFARI,
    effectiveMode: "vision",
    elements: [],
    screenshot: { width: 800, height: 600 },
    maxImageDimension: 512,
    platform: "darwin",
  });
  assert.equal(vision.kind, "captured");
  assert.deepEqual(vision.prefs, { preferredAfterMode: "vision", maxImageDimension: 512 });
  assert.equal(vision.elements.size, 0);
  assert.deepEqual(vision.screenshot, {
    width: 800,
    height: 600,
    windowSize: { width: 800, height: 600 },
  });

  // A new som capture without maxImageDimension resets maxImageDimension.
  const somReset = applyCapture(vision, {
    window: SAFARI,
    effectiveMode: "som",
    elements: SAMPLE_ELEMENTS,
    screenshot: { width: 1600, height: 1200 },
    platform: "darwin",
  });
  assert.deepEqual(somReset.prefs, { preferredAfterMode: "som" });
});

test("TargetSnapshotState: ax on darwin preserves screenshot only for same window and same size (<0.5pt)", () => {
  const vision = applyCapture(INITIAL_TARGET_STATE, {
    window: SAFARI,
    effectiveMode: "vision",
    elements: [],
    screenshot: { width: 1600, height: 1200 },
    maxImageDimension: 1024,
    platform: "darwin",
  });

  // Same window with sub-pixel rounding (<0.5pt) on darwin preserves screenshot AND prefs.
  const subpixelWindow: WindowRecord = {
    ...SAFARI,
    bounds: { x: 100, y: 50, width: 800.4, height: 599.7 },
  };
  const axSame = applyCapture(vision, {
    window: subpixelWindow,
    effectiveMode: "ax",
    elements: SAMPLE_ELEMENTS,
    platform: "darwin",
  });
  assert.equal(axSame.kind, "captured");
  assert.deepEqual(axSame.prefs, { preferredAfterMode: "vision", maxImageDimension: 1024 });
  assert.equal(axSame.elements.size, 2);
  assert.deepEqual(axSame.screenshot, vision.screenshot);

  // Resized by >=0.5pt retires the screenshot frame while keeping prefs.
  const resizedWindow: WindowRecord = {
    ...SAFARI,
    bounds: { x: 100, y: 50, width: 800.5, height: 600 },
  };
  const axResized = applyCapture(vision, {
    window: resizedWindow,
    effectiveMode: "ax",
    elements: SAMPLE_ELEMENTS,
    platform: "darwin",
  });
  assert.equal(axResized.screenshot, undefined);
  assert.deepEqual(axResized.prefs, { preferredAfterMode: "vision", maxImageDimension: 1024 });

  // Different window drops both screenshot and prior prefs.
  const axOther = applyCapture(vision, {
    window: NOTES,
    effectiveMode: "ax",
    elements: SAMPLE_ELEMENTS,
    platform: "darwin",
  });
  assert.equal(axOther.screenshot, undefined);
  assert.deepEqual(axOther.prefs, { preferredAfterMode: "som" });

  // After invalidation (bound state), ax never resurrects a screenshot frame.
  const invalidated = invalidateSnapshot(vision);
  assert.equal(invalidated.kind, "bound");
  assert.deepEqual(invalidated.prefs, { preferredAfterMode: "vision", maxImageDimension: 1024 });
  const axAfterInvalidation = applyCapture(invalidated, {
    window: SAFARI,
    effectiveMode: "ax",
    elements: SAMPLE_ELEMENTS,
    platform: "darwin",
  });
  assert.equal(axAfterInvalidation.screenshot, undefined);
  assert.deepEqual(axAfterInvalidation.prefs, {
    preferredAfterMode: "vision",
    maxImageDimension: 1024,
  });
});

test("TargetSnapshotState: ax on linux always retires screenshot frame while preserving prefs", () => {
  const som = applyCapture(INITIAL_TARGET_STATE, {
    window: SAFARI,
    effectiveMode: "som",
    elements: SAMPLE_ELEMENTS,
    screenshot: { width: 1600, height: 1200 },
    maxImageDimension: 768,
    platform: "linux",
  });
  assert.ok(som.screenshot);

  const axLinux = applyCapture(som, {
    window: SAFARI,
    effectiveMode: "ax",
    elements: SAMPLE_ELEMENTS,
    platform: "linux",
  });
  assert.equal(axLinux.kind, "captured");
  assert.equal(axLinux.screenshot, undefined);
  assert.deepEqual(axLinux.prefs, { preferredAfterMode: "som", maxImageDimension: 768 });
});

test("TargetSnapshotState: applyChangesOnly and bindWindow preserve prefs on same window and drop tokens/screenshot", () => {
  const som = applyCapture(INITIAL_TARGET_STATE, {
    window: SAFARI,
    effectiveMode: "som",
    elements: SAMPLE_ELEMENTS,
    screenshot: { width: 1600, height: 1200 },
    maxImageDimension: 512,
    platform: "darwin",
  });

  const changesOnly = applyChangesOnly(som, SAFARI);
  assert.equal(changesOnly.kind, "bound");
  assert.deepEqual(changesOnly.window, SAFARI);
  assert.deepEqual(changesOnly.prefs, { preferredAfterMode: "som", maxImageDimension: 512 });

  // focus_app (bindWindow) targeting the same window keeps maxImageDimension and mode.
  const reboundSame = bindWindow(som, SAFARI);
  assert.equal(reboundSame.kind, "bound");
  assert.deepEqual(reboundSame.prefs, { preferredAfterMode: "som", maxImageDimension: 512 });

  // focus_app targeting a different window resets prefs.
  const reboundOther = bindWindow(som, NOTES);
  assert.equal(reboundOther.kind, "bound");
  assert.deepEqual(reboundOther.prefs, { preferredAfterMode: "som" });

  // changes_only on a different window resets prefs.
  const changesOther = applyChangesOnly(som, NOTES);
  assert.equal(changesOther.kind, "bound");
  assert.deepEqual(changesOther.prefs, { preferredAfterMode: "som" });
});

test("TargetSnapshotState: degraded text-only vision (effectiveMode ax from none) keeps som preferredAfterMode", () => {
  const degraded = applyCapture(INITIAL_TARGET_STATE, {
    window: SAFARI,
    effectiveMode: "ax",
    elements: SAMPLE_ELEMENTS,
    platform: "darwin",
  });
  assert.equal(degraded.kind, "captured");
  assert.equal(degraded.screenshot, undefined);
  assert.deepEqual(degraded.prefs, { preferredAfterMode: "som" });
});

test("KeyRepeatState: ready -> running -> completed for single and multi-step repeats", () => {
  assert.throws(() => readyKeyRepeat(0), RangeError);
  assert.throws(() => readyKeyRepeat(-1), RangeError);
  assert.throws(() => readyKeyRepeat(1.5), RangeError);

  const ready = readyKeyRepeat(3);
  assert.deepEqual(ready, { kind: "ready", total: 3 });

  const s0 = startKeyRepeat(ready);
  assert.deepEqual(s0, { kind: "running", completed: 0, total: 3 });

  const s1 = recordKeyPressSuccess(s0, UNVERIFIABLE, "step 1");
  assert.deepEqual(s1, {
    kind: "running",
    completed: 1,
    total: 3,
    lastOutcome: UNVERIFIABLE,
    lastText: "step 1",
  });
  assert.equal(s1.kind, "running");

  const s2 = recordKeyPressSuccess(s1, CONFIRMED, "step 2");
  assert.deepEqual(s2, {
    kind: "running",
    completed: 2,
    total: 3,
    lastOutcome: CONFIRMED,
    lastText: "step 2",
  });
  assert.equal(s2.kind, "running");

  const done = recordKeyPressSuccess(s2, CONFIRMED, "step 3");
  assert.deepEqual(done, {
    kind: "completed",
    completed: 3,
    total: 3,
    outcome: CONFIRMED,
    lastText: "step 3",
  });
});

test("KeyRepeatState: stops early on suspected_noop or partial before the final step", () => {
  const s0 = startKeyRepeat(4);
  const s1 = recordKeyPressSuccess(s0, CONFIRMED, "ok");
  assert.equal(s1.kind, "running");

  const earlyNoop = recordKeyPressSuccess(s1, SUSPECTED_NOOP, "noop at 2");
  assert.deepEqual(earlyNoop, {
    kind: "completed",
    completed: 2,
    total: 4,
    outcome: SUSPECTED_NOOP,
    lastText: "noop at 2",
    stoppedEarly: { reason: "suspected_noop", afterStep: 2 },
  });

  const earlyPartial = recordKeyPressSuccess(startKeyRepeat(3), PARTIAL, "partial at 1");
  assert.deepEqual(earlyPartial, {
    kind: "completed",
    completed: 1,
    total: 3,
    outcome: PARTIAL,
    lastText: "partial at 1",
    stoppedEarly: { reason: "partial", afterStep: 1 },
  });

  // On the final step (or repeat=1), suspected_noop completes without stoppedEarly.
  const finalNoop = recordKeyPressSuccess(startKeyRepeat(1), SUSPECTED_NOOP, "single noop");
  assert.equal(finalNoop.kind, "completed");
  assert.equal(finalNoop.completed, 1);
  assert.equal(finalNoop.stoppedEarly, undefined);
});

test("KeyRepeatState: failure before first input vs partial failure after >=1 completed presses", () => {
  const err = new Error("window_not_key");
  const s0 = startKeyRepeat(4);
  assert.deepEqual(recordKeyPressFailure(s0, err), {
    kind: "failed_before_input",
    error: err,
  });

  const s1 = recordKeyPressSuccess(s0, CONFIRMED);
  assert.equal(s1.kind, "running");
  const s2 = recordKeyPressSuccess(s1, CONFIRMED);
  assert.equal(s2.kind, "running");
  assert.deepEqual(recordKeyPressFailure(s2, err), {
    kind: "partial_failure",
    completed: 2,
    total: 4,
    cause: err,
  });
});

test("shouldSkipPostActionWait skips intermediate repeat steps and any mutation with capture_after", () => {
  assert.equal(shouldSkipPostActionWait({ step: 0, total: 1, captureAfter: false }), false);
  assert.equal(shouldSkipPostActionWait({ step: 0, total: 1, captureAfter: true }), true);
  assert.equal(shouldSkipPostActionWait({ step: 0, total: 4, captureAfter: false }), true);
  assert.equal(shouldSkipPostActionWait({ step: 2, total: 4, captureAfter: false }), true);
  assert.equal(shouldSkipPostActionWait({ step: 3, total: 4, captureAfter: false }), false);
  assert.equal(shouldSkipPostActionWait({ step: 3, total: 4, captureAfter: true }), true);
});
