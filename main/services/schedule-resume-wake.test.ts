import assert from "node:assert/strict";
import test from "node:test";
import { createScheduleResumeWake } from "./schedule-resume-wake.js";

test("resume waits for consecutive online probes before firing catch-up", async () => {
  const reads = [false, true, false, true, true];
  let idx = 0;
  let fired = 0;
  const wake = createScheduleResumeWake({
    pollMs: 10,
    onlineReads: 2,
    maxWaitMs: 5_000,
    isOnline: () => reads[Math.min(idx++, reads.length - 1)] ?? true,
    onReady: () => {
      fired += 1;
    },
  });
  wake.resume();
  await new Promise((resolve) => setTimeout(resolve, 120));
  wake.dispose();
  assert.equal(fired, 1);
  assert.equal(idx, 5, "waited for two consecutive online reads after an offline bounce");
});

test("suspend cancels an in-flight post-resume probe", async () => {
  let fired = 0;
  const wake = createScheduleResumeWake({
    pollMs: 25,
    onlineReads: 2,
    maxWaitMs: 5_000,
    isOnline: () => false,
    onReady: () => {
      fired += 1;
    },
  });
  wake.resume();
  wake.suspend();
  await new Promise((resolve) => setTimeout(resolve, 80));
  wake.dispose();
  assert.equal(fired, 0);
});

test("fires when the wait deadline elapses even if connectivity probes stay offline", async () => {
  let clock = 1_000;
  let fired = 0;
  const wake = createScheduleResumeWake({
    pollMs: 10,
    onlineReads: 2,
    maxWaitMs: 20,
    now: () => {
      clock += 15;
      return clock;
    },
    isOnline: () => false,
    onReady: () => {
      fired += 1;
    },
  });
  wake.resume();
  await new Promise((resolve) => setTimeout(resolve, 60));
  wake.dispose();
  assert.equal(fired, 1);
});
