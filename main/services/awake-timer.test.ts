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
  let monotonic = initialNow;
  const scheduled: { fn: () => void; ms: number; cancelled: boolean }[] = [];

  const live = () => scheduled.filter((entry) => !entry.cancelled);

  /**
   * Fire the next live slice. By default both clocks advance by the same
   * elapsed time (an awake, possibly late event loop). Pass `monotonicElapsed`
   * lower than `wallElapsed` to simulate OS suspend where the monotonic clock
   * pauses, or differ from wall to simulate a wall-clock step.
   */
  const fireNext = (wallElapsedMs?: number, monotonicElapsedMs?: number) => {
    const entry = live()[0];
    assert.ok(entry, "expected a live scheduled slice");
    entry.cancelled = true;
    const wallAdvance = wallElapsedMs ?? entry.ms;
    now += wallAdvance;
    monotonic += monotonicElapsedMs ?? wallAdvance;
    entry.fn();
  };

  return {
    now: () => now,
    monotonicNow: () => monotonic,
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

function createWallOnlyClock(initialNow = 1_000) {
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
      monotonicNow: clock.monotonicNow,
      setTimeout: clock.setTimeout,
    },
  );

  assert.equal(clock.live().length, 1);
  assert.equal(clock.live()[0]!.ms, DEFAULT_AWAKE_TIMER_SLICE_MS);

  // One normal awake slice (15s elapsed, 45s remaining).
  clock.fireNext(15_000);
  assert.equal(fired, 0);

  // Laptop sleeps for 5 minutes: wall clock jumps, monotonic clock pauses.
  clock.fireNext(5 * 60_000, 0);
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
      monotonicNow: clock.monotonicNow,
      setTimeout: clock.setTimeout,
    },
  );

  assert.equal(clock.live()[0]!.ms, 10_000);

  // Sleep for 5 minutes during the single 10s slice.
  clock.fireNext(5 * 60_000, 0);
  assert.equal(fired, 0);
  assert.equal(clock.live().length, 1);
  assert.equal(clock.live()[0]!.ms, 10_000);

  // After 10s awake, it expires cleanly.
  clock.fireNext(10_000);
  assert.equal(fired, 1);
});

test("setAwakeTimeout still counts the budget when every slice fires 5s late", () => {
  const clock = createFakeClock();
  let fired = 0;

  setAwakeTimeout(
    () => {
      fired += 1;
    },
    60_000,
    {
      now: clock.now,
      monotonicNow: clock.monotonicNow,
      setTimeout: clock.setTimeout,
    },
  );

  // Sustained event-loop lateness: every 15s slice fires after 20s awake.
  let slices = 0;
  while (fired === 0 && slices < 10) {
    clock.fireNext(20_000);
    slices += 1;
  }
  assert.equal(fired, 1, "late slices must not stall the awake budget");
  assert.equal(slices, 3, "60s / 20s late-awake slices expires on the third slice");
});

test("setAwakeTimeout wall-only fallback still makes progress under sustained overrun lateness", () => {
  const clock = createWallOnlyClock();
  let fired = 0;

  setAwakeTimeout(
    () => {
      fired += 1;
    },
    45_000,
    {
      now: clock.now,
      setTimeout: clock.setTimeout,
    },
  );

  let slices = 0;
  while (fired === 0 && slices < 10) {
    clock.fireNext(20_000);
    slices += 1;
  }
  assert.equal(fired, 1, "overrun slices must credit the requested slice");
  assert.equal(slices, 3, "each overrun slice credits its requested 15s");
});

test("setAwakeTimeout counts late-but-within-jitter elapsed time", () => {
  const clock = createFakeClock();
  let fired = 0;

  // 17s duration = 15s first slice + 2s final slice. Firing the first slice
  // 2s late is at the jitter threshold and should consume the full 17s awake.
  setAwakeTimeout(
    () => {
      fired += 1;
    },
    17_000,
    {
      now: clock.now,
      monotonicNow: clock.monotonicNow,
      setTimeout: clock.setTimeout,
    },
  );

  clock.fireNext(17_000);
  assert.equal(fired, 1);
});

test("setAwakeTimeout uses monotonic elapsed time across a wall-clock step", () => {
  const clock = createFakeClock();
  let fired = 0;

  setAwakeTimeout(
    () => {
      fired += 1;
    },
    30_000,
    {
      now: clock.now,
      monotonicNow: clock.monotonicNow,
      setTimeout: clock.setTimeout,
    },
  );

  // A 10-minute forward NTP step after only 15s of awake monotonic time must
  // credit 15s, not discard the slice or expire the timer.
  clock.fireNext(10 * 60_000, 15_000);
  assert.equal(fired, 0);
  assert.equal(clock.live().length, 1);
  clock.fireNext(15_000);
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
      monotonicNow: clock.monotonicNow,
      setTimeout: clock.setTimeout,
    },
  );

  clock.fireNext(15_000);
  handle.cancel();
  assert.equal(clock.live().length, 0);
  assert.equal(fired, 0);
});
