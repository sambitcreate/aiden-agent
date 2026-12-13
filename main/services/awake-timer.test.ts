import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS,
  DEFAULT_AWAKE_TIMER_SLICE_MS,
  detectTimerOverrun,
  isTimerOverrun,
  setAwakeTimeout,
} from "./awake-timer.js";

function createFakeClock(initialNow = 1_000) {
  let now = initialNow;
  const scheduled: { fn: () => void; ms: number; cancelled: boolean }[] = [];

  const live = () => scheduled.filter((entry) => !entry.cancelled);

  const fireNext = (wallElapsedMs?: number) => {
    const entry = live()[0];
    assert.ok(entry, "expected a live scheduled slice");
    entry.cancelled = true;
    now += wallElapsedMs ?? entry.ms;
    entry.fn();
  };

  return {
    now: () => now,
    setTimeout: (fn: () => void, ms: number) => {
      const entry = { fn, ms, cancelled: false };
      scheduled.push(entry);
      return {
        cancel() {
          entry.cancelled = true;
        },
      };
    },
    scheduled,
    live,
    fireNext,
  };
}

test("detectTimerOverrun and isTimerOverrun ignore jitter within threshold and flag sleep jumps", () => {
  assert.equal(detectTimerOverrun(15_000, 15_000), 0);
  assert.equal(detectTimerOverrun(15_000 + DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS, 15_000), 0);
  assert.equal(isTimerOverrun(15_000 + DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS, 15_000), false);
  assert.equal(
    detectTimerOverrun(15_000 + DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS + 1, 15_000),
    DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS + 1,
  );
  assert.equal(isTimerOverrun(15_000 + DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS + 1, 15_000), true);
  assert.equal(isTimerOverrun(0, 15_000), false);
  assert.equal(isTimerOverrun(-5_000, 15_000), false);
});

test("setAwakeTimeout slices long timeouts and excludes OS sleep overruns from awake budget", () => {
  const clock = createFakeClock();
  let fired = 0;

  setAwakeTimeout(
    () => {
      fired += 1;
    },
    60_000,
    {
      now: clock.now,
      setTimeout: clock.setTimeout,
    },
  );

  assert.equal(clock.live().length, 1);
  assert.equal(clock.live()[0]!.ms, DEFAULT_AWAKE_TIMER_SLICE_MS);

  // One normal awake slice (15s elapsed, 45s remaining).
  clock.fireNext(15_000);
  assert.equal(fired, 0);

  // Laptop sleeps for 5 minutes: timer fires with a 300s wall-clock jump.
  clock.fireNext(5 * 60_000);
  assert.equal(fired, 0, "sleep jump must not expire the remaining 45s awake budget");
  assert.equal(clock.live().length, 1);

  // Two more awake slices (30s awake elapsed after wake -> 15s remaining).
  clock.fireNext(15_000);
  clock.fireNext(15_000);
  assert.equal(fired, 0);

  // Final awake slice completes the 60s awake budget.
  clock.fireNext(15_000);
  assert.equal(fired, 1);
  assert.equal(clock.live().length, 0);
});

test("setAwakeTimeout does not fire on wake even if sleep happens during the final slice", () => {
  const clock = createFakeClock();
  let fired = 0;

  setAwakeTimeout(
    () => {
      fired += 1;
    },
    10_000,
    {
      now: clock.now,
      setTimeout: clock.setTimeout,
    },
  );

  assert.equal(clock.live()[0]!.ms, 10_000);

  // Sleep for 5 minutes during the single 10s slice.
  clock.fireNext(5 * 60_000);
  assert.equal(fired, 0);
  assert.equal(clock.live().length, 1);
  assert.equal(clock.live()[0]!.ms, 10_000);

  // After 10s awake, it expires cleanly.
  clock.fireNext(10_000);
  assert.equal(fired, 1);
});

test("setAwakeTimeout cancel stops re-arming and prevents callback execution", () => {
  const clock = createFakeClock();
  let fired = 0;

  const handle = setAwakeTimeout(
    () => {
      fired += 1;
    },
    45_000,
    {
      now: clock.now,
      setTimeout: clock.setTimeout,
    },
  );

  clock.fireNext(15_000);
  handle.cancel();
  assert.equal(clock.live().length, 0);
  assert.equal(fired, 0);
});
