import assert from "node:assert/strict";
import test from "node:test";
import {
  BOT_RUN_STALL_MS,
  BOT_RUN_WATCHDOG_INTERVAL_MS,
  createBotRunWatchdog,
  createBotRunStalls,
  stopBotRunForStall,
} from "./bot-run-watchdog.js";

function setup(kind: "routine" | "attended", options: { waiting?: boolean } = {}) {
  let now = 0;
  let progress = 0;
  let waiting = options.waiting ?? false;
  let limited = false;
  const stopped: string[] = [];
  const watchdog = createBotRunWatchdog({
    running: () => ["bot-1"],
    lastProgressAt: () => progress,
    runKind: () => kind,
    isWaitingOnPerson: () => waiting,
    isWaitingOnUsageLimit: () => limited,
    stopForStall: async (botId) => {
      stopped.push(botId);
    },
    now: () => now,
    setInterval: () => ({ cancel: () => undefined }),
  });
  return {
    watchdog,
    stopped,
    wakeFromSleep: () => watchdog.resume(),
    at: (value: number) => {
      now = value;
    },
    /** Lets the clock run to `value` with the interval checking every minute on the way. */
    advance: async (value: number) => {
      while (now + BOT_RUN_WATCHDOG_INTERVAL_MS < value) {
        now += BOT_RUN_WATCHDOG_INTERVAL_MS;
        await watchdog.check();
      }
      now = value;
    },
    progressAt: (value: number) => {
      progress = value;
    },
    setWaiting: (value: boolean) => {
      waiting = value;
    },
    setLimited: (value: boolean) => {
      limited = value;
    },
  };
}

test("stops a routine run after 10 minutes without progress", async () => {
  const h = setup("routine");
  await h.advance(BOT_RUN_STALL_MS - 1);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, []);
  h.at(BOT_RUN_STALL_MS);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, ["bot-1"]);
});

test("never stops a run that waits on the person", async () => {
  const h = setup("routine", { waiting: true });
  h.at(5 * BOT_RUN_STALL_MS);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, []);
});

test("a run waiting out a usage limit is not stopped, and gets a full window once it clears", async () => {
  const h = setup("routine");
  h.setLimited(true);
  // A 30-minute reset, checked every minute.
  for (let minute = 1; minute <= 30; minute += 1) {
    h.at(minute * 60_000);
    await h.watchdog.check();
  }
  h.setLimited(false);
  await h.advance(30 * 60_000 + BOT_RUN_STALL_MS - 1);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, []);
  h.at(30 * 60_000 + BOT_RUN_STALL_MS);
  await h.watchdog.check();
  assert.deepEqual(
    h.stopped,
    ["bot-1"],
    "a run that stays quiet after the limit clears is still stuck",
  );
});

test("a run the person started is never stopped, however long it is quiet", async () => {
  const h = setup("attended");
  await h.advance(10 * BOT_RUN_STALL_MS);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, []);
});

test("a snooze gives the run another full window", async () => {
  const h = setup("routine");
  await h.advance(BOT_RUN_STALL_MS - 1_000);
  h.watchdog.snooze("bot-1");
  await h.advance(2 * BOT_RUN_STALL_MS - 1_001);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, []);
  h.at(2 * BOT_RUN_STALL_MS - 1_000);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, ["bot-1"]);
});

test("progress resets the timer", async () => {
  const h = setup("routine");
  h.progressAt(8 * 60_000);
  await h.advance(BOT_RUN_STALL_MS + 60_000);
  await h.watchdog.check();
  assert.deepEqual(h.stopped, []);
});

test("a stall mark is scoped to (botId, submissionId) and consumed once", async () => {
  const stalls = createBotRunStalls();
  stalls.mark("bot-1", "sub-1");
  assert.equal(
    await stalls.consume("bot-1", "sub-2"),
    false,
    "mismatched submissionId does not consume",
  );
  assert.equal(await stalls.consume("bot-2", "sub-1"), false, "mismatched botId does not consume");
  assert.equal(await stalls.consume("bot-1", "sub-1"), true, "matching pair consumes once");
  assert.equal(await stalls.consume("bot-1", "sub-1"), false, "consumed mark cannot be reused");
});

test("a stall stop keeps its mark only when it stopped the exact submission", async () => {
  const stalls = createBotRunStalls();
  const stopped = await stopBotRunForStall({
    botId: "bot-1",
    submissionId: "sub-1",
    stalls,
    stop: async (expected) => {
      assert.equal(expected, "sub-1");
      return "stopped";
    },
  });
  assert.equal(stopped, "stopped");
  assert.equal(await stalls.consume("bot-1", "sub-1"), true, "a committed stop leaves its mark");

  const skipped = await stopBotRunForStall({
    botId: "bot-1",
    submissionId: "sub-1",
    stalls,
    stop: async () => "not_running",
  });
  assert.equal(skipped, "skipped");
  assert.equal(await stalls.consume("bot-1", "sub-1"), false, "a no-op stop clears its mark");

  const mixed = await stopBotRunForStall({
    botId: "bot-1",
    submissionId: "sub-1",
    stalls,
    stop: async () => "mixed_inputs",
  });
  assert.equal(mixed, "mixed_inputs");
  assert.equal(
    await stalls.consume("bot-1", "sub-1"),
    false,
    "a refused mixed run clears its mark",
  );

  await assert.rejects(
    stopBotRunForStall({
      botId: "bot-1",
      submissionId: "sub-1",
      stalls,
      stop: async () => {
        throw new Error("stop failed");
      },
    }),
    /stop failed/u,
  );
  assert.equal(await stalls.consume("bot-1", "sub-1"), false, "a failed stop clears its mark");
});

test("a pending stall mark settles false when the person wins the stop race", async () => {
  const stalls = createBotRunStalls();
  let decideStop!: (outcome: "stopped" | "not_running") => void;
  const stopOutcome = new Promise<"stopped" | "not_running">((resolve) => {
    decideStop = resolve;
  });
  const stopping = stopBotRunForStall({
    botId: "bot-1",
    submissionId: "sub-1",
    stalls,
    stop: () => stopOutcome,
  });
  const consumed = stalls.consume("bot-1", "sub-1");
  decideStop("not_running");
  assert.equal(await consumed, false, "the interrupted routine waits for the stop outcome");
  assert.equal(await stopping, "skipped");
});

test("a refused stall stop is not retried for the same run, but a newer run is checked again", async () => {
  let now = 0;
  let progress = 0;
  let identity = "sub-1";
  const calls: string[] = [];
  const watchdog = createBotRunWatchdog({
    running: () => ["bot-1"],
    lastProgressAt: () => progress,
    runKind: () => "routine",
    isWaitingOnPerson: () => false,
    runIdentity: () => identity,
    stopForStall: async (botId) => {
      calls.push(botId);
      return "mixed_inputs";
    },
    now: () => now,
    setInterval: () => ({ cancel: () => undefined }),
  });
  now = BOT_RUN_STALL_MS;
  await watchdog.check();
  for (let minute = 0; minute < 30; minute += 1) {
    now += BOT_RUN_WATCHDOG_INTERVAL_MS;
    await watchdog.check();
  }
  assert.deepEqual(calls, ["bot-1"], "the same refused run is not stopped again");
  identity = "sub-2";
  progress = now;
  for (let minute = 0; minute <= 10; minute += 1) {
    now += BOT_RUN_WATCHDOG_INTERVAL_MS;
    await watchdog.check();
  }
  assert.deepEqual(calls, ["bot-1", "bot-1"], "a new run can be checked again");
  watchdog.dispose();
});

test("time asleep is not a stall: a run gets a fresh window when the computer wakes", async () => {
  const routine = setup("routine");
  // Last progress at 0, then the lid closes for 15 minutes.
  routine.at(15 * 60_000);
  routine.wakeFromSleep();
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, [], "the first check after wake does not fire");

  // Still no progress a full window after waking: now it is a real stall.
  await routine.advance(15 * 60_000 + BOT_RUN_STALL_MS);
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, ["bot-1"]);
});

test("a long gap between checks counts as sleep even when the system reports no wake", async () => {
  const routine = setup("routine");
  // Checked every minute, then the timer goes quiet for 15 minutes.
  await routine.advance(3 * 60_000);
  await routine.watchdog.check();
  routine.at(18 * 60_000);
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, [], "the first check after the gap does not fire");

  await routine.advance(18 * 60_000 + BOT_RUN_STALL_MS - 1);
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, [], "the window restarts at the wake");
  routine.at(18 * 60_000 + BOT_RUN_STALL_MS);
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, ["bot-1"]);
});

test("a late check within the two-interval sleep gap is not mistaken for a wake", async () => {
  const h = setup("routine");
  // Checks drift 119s apart (within the documented >120s sleep gap, but well
  // past the shared 2s awake-timer jitter threshold). None may reset the
  // stall window, so the run is still stopped at 10 minutes without progress.
  for (const at of [60_000, 179_000, 298_000, 417_000, 536_000, BOT_RUN_STALL_MS]) {
    h.at(at);
    await h.watchdog.check();
  }
  assert.deepEqual(h.stopped, ["bot-1"]);
});

test("watchdog arms setInterval only while runs are active and resets sleep tracking on disarm", async () => {
  let active: string[] = [];
  let now = 0;
  let progress = 0;
  let intervalCount = 0;
  let cancelledCount = 0;
  const stopped: string[] = [];
  const watchdog = createBotRunWatchdog({
    running: () => active,
    lastProgressAt: () => progress,
    runKind: () => "routine",
    isWaitingOnPerson: () => false,
    stopForStall: async (botId) => {
      stopped.push(botId);
    },
    now: () => now,
    setInterval: () => {
      intervalCount += 1;
      return {
        cancel: () => {
          cancelledCount += 1;
        },
      };
    },
  });
  assert.equal(intervalCount, 0, "idle watchdog does not start an interval");

  active = ["bot-1"];
  watchdog.noteRunStarted();
  assert.equal(intervalCount, 1);
  now = 1_000;
  await watchdog.check();

  active = [];
  watchdog.noteRunEnded();
  assert.equal(cancelledCount, 1, "disarms when last run ends");

  // Hours pass idle, then a new run starts. If lastCheckAt stayed stale, the
  // next check would falsely treat the idle gap as system sleep.
  now = 12 * 60 * 60_000;
  progress = now - (BOT_RUN_STALL_MS + 1_000);
  active = ["bot-2"];
  watchdog.noteRunStarted();
  assert.equal(intervalCount, 2);
  await watchdog.check();
  assert.deepEqual(stopped, ["bot-2"], "disarm cleared stale lastCheckAt before the new run");
  watchdog.dispose();
});

test("sleep before the first 60-second tick triggers resume without powerMonitor and does not stopForStall", async () => {
  const routine = setup("routine");
  // Routine starts at t=0; laptop sleeps before the first 60-second tick and
  // wakes 15 minutes later without any powerMonitor resume event.
  routine.at(15 * 60_000);
  await routine.watchdog.check();
  assert.deepEqual(
    routine.stopped,
    [],
    "early sleep before the first tick must grant a fresh window instead of stopping for stall",
  );

  // Staying stalled for a full 10 awake minutes after wake still stops the routine.
  await routine.advance(15 * 60_000 + BOT_RUN_STALL_MS - 1);
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, []);
  routine.at(15 * 60_000 + BOT_RUN_STALL_MS);
  await routine.watchdog.check();
  assert.deepEqual(routine.stopped, ["bot-1"]);
});
