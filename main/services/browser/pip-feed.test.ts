import assert from "node:assert/strict";
import test from "node:test";
import { PipFeed, PipSchedulingLease } from "./pip-feed.js";

function harness(options: { viewing?: boolean; intervalMs?: number } = {}) {
  let now = 0;
  let viewing = options.viewing ?? true;
  const timers: Array<{ at: number; run: () => void }> = [];
  const painted: string[] = [];
  const acked: number[] = [];
  const paints: Array<{ resolve: () => void; reject: (error: Error) => void }> = [];
  const feed = new PipFeed({
    paint: (frame) =>
      new Promise<void>((resolve, reject) => {
        painted.push(frame);
        paints.push({ resolve, reject });
      }),
    ack: (sessionId) => acked.push(sessionId),
    viewing: () => viewing,
    intervalMs: options.intervalMs ?? 250,
    now: () => now,
    setTimer: (run, ms) => {
      const timer = { at: now + ms, run };
      timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => {
      const index = timers.indexOf(timer as (typeof timers)[number]);
      if (index >= 0) timers.splice(index, 1);
    },
  });
  const settle = () => new Promise<void>((resolve) => setImmediate(resolve));
  return {
    feed,
    painted,
    acked,
    async finishPaint(error?: Error) {
      const paint = paints.shift();
      assert.ok(paint, "a paint is in progress");
      if (error) paint.reject(error);
      else paint.resolve();
      await settle();
    },
    async advance(ms: number) {
      now += ms;
      for (const timer of timers.filter((candidate) => candidate.at <= now)) {
        timers.splice(timers.indexOf(timer), 1);
        timer.run();
      }
      await settle();
    },
    setViewing(next: boolean) {
      viewing = next;
    },
  };
}

test("a frame is acknowledged only after it has been painted", async () => {
  const pip = harness();
  pip.feed.push("frame-1", 1, true);
  assert.deepEqual(pip.painted, ["frame-1"]);
  assert.deepEqual(pip.acked, [], "Chromium waits for the paint before sending more");
  await pip.finishPaint();
  assert.deepEqual(pip.acked, [1]);
});

test("frames arriving faster than the paint rate collapse to the newest one", async () => {
  const pip = harness();
  pip.feed.push("frame-1", 1, true);
  await pip.finishPaint();
  pip.feed.push("frame-2", 2, true);
  pip.feed.push("frame-3", 3, true);
  await pip.advance(100);
  assert.deepEqual(pip.painted, ["frame-1"], "no repaint inside the interval");
  assert.deepEqual(pip.acked, [1], "the waiting frames stay unacknowledged, pausing the encoder");
  await pip.advance(150);
  assert.deepEqual(pip.painted, ["frame-1", "frame-3"]);
  await pip.finishPaint();
  assert.deepEqual(pip.acked, [1, 2, 3]);
});

test("a hidden or minimized window paints nothing and stalls the screencast until it is shown", async () => {
  const pip = harness({ viewing: false });
  pip.feed.push("frame-1", 1, true);
  pip.feed.push("frame-2", 2, true);
  await pip.advance(1_000);
  assert.deepEqual(pip.painted, []);
  assert.deepEqual(pip.acked, []);
  pip.setViewing(true);
  pip.feed.resume();
  assert.deepEqual(pip.painted, ["frame-2"], "showing the window paints the newest frame");
  await pip.finishPaint();
  assert.deepEqual(pip.acked, [1, 2]);
});

test("a paint that fails still releases the screencast and the next frame paints", async () => {
  const pip = harness();
  pip.feed.push("frame-1", 1, true);
  await pip.finishPaint(new Error("navigating"));
  assert.deepEqual(pip.acked, [1]);
  await pip.advance(250);
  pip.feed.push("frame-2", 2, true);
  assert.deepEqual(pip.painted, ["frame-1", "frame-2"]);
});

test("frames the recording already acknowledged are painted but never acknowledged again", async () => {
  const pip = harness();
  pip.feed.push("frame-1", 1, false);
  await pip.finishPaint();
  assert.deepEqual(pip.painted, ["frame-1"]);
  assert.deepEqual(pip.acked, []);
});

test("a recording that starts takes back the frames the preview was holding", async () => {
  const pip = harness({ viewing: false });
  pip.feed.push("frame-1", 1, true);
  pip.feed.releaseAcks();
  assert.deepEqual(pip.acked, [1]);
});

test("an oversized or empty frame is not painted, but is acknowledged", async () => {
  const pip = harness();
  pip.feed.push("", 1, true);
  pip.feed.push("x".repeat(8_000_001), 2, true);
  assert.deepEqual(pip.painted, []);
  assert.deepEqual(pip.acked, [1, 2]);
});

test("closing the preview acknowledges what it held and ignores later frames", async () => {
  const pip = harness({ viewing: false });
  pip.feed.push("frame-1", 1, true);
  pip.feed.dispose();
  assert.deepEqual(pip.acked, [1]);
  pip.feed.push("frame-2", 2, true);
  pip.setViewing(true);
  pip.feed.resume();
  assert.deepEqual(pip.painted, []);
  assert.deepEqual(pip.acked, [1, 2]);
});

test("PipSchedulingLease releases tab throttling and host attachment when minimized/hidden and re-acquires on restore", () => {
  let viewing = true;
  let tabActive = 0;
  let hostActive = 0;
  let resumes = 0;
  const windowThrottling: boolean[] = [];

  const lease = new PipSchedulingLease({
    isViewing: () => viewing,
    acquireTab: () => {
      tabActive += 1;
      let released = false;
      return () => {
        if (released) return;
        released = true;
        tabActive -= 1;
      };
    },
    acquireHost: () => {
      hostActive += 1;
      let released = false;
      return () => {
        if (released) return;
        released = true;
        hostActive -= 1;
      };
    },
    setWindowBackgroundThrottling: (allowed) => windowThrottling.push(allowed),
    onResume: () => {
      resumes += 1;
    },
  });

  lease.sync();
  assert.equal(lease.isActive, true);
  assert.equal(tabActive, 1);
  assert.equal(hostActive, 1);
  assert.equal(resumes, 1);
  assert.deepEqual(windowThrottling, [false]);

  // Duplicate sync while still viewing is a no-op.
  lease.sync();
  assert.equal(tabActive, 1);
  assert.equal(hostActive, 1);

  // Minimizing or hiding releases both leases and throttles the preview window.
  viewing = false;
  lease.sync();
  assert.equal(lease.isActive, false);
  assert.equal(tabActive, 0);
  assert.equal(hostActive, 0);
  assert.deepEqual(windowThrottling, [false, true]);

  // Restoring or showing re-acquires both leases and resumes painting.
  viewing = true;
  lease.sync();
  assert.equal(lease.isActive, true);
  assert.equal(tabActive, 1);
  assert.equal(hostActive, 1);
  assert.equal(resumes, 2);
  assert.deepEqual(windowThrottling, [false, true, false]);

  // Disposing tears down active leases and ignores later syncs.
  lease.dispose();
  assert.equal(lease.isActive, false);
  assert.equal(tabActive, 0);
  assert.equal(hostActive, 0);
  lease.sync();
  assert.equal(tabActive, 0);
  assert.equal(hostActive, 0);
});

test("PipSchedulingLease throttles immediately if initial sync starts hidden/minimized and rolls back partial acquire errors", () => {
  const windowThrottling: boolean[] = [];
  let viewing = false;
  let tabActive = 0;
  let hostActive = 0;
  let failHost = true;

  const lease = new PipSchedulingLease({
    isViewing: () => viewing,
    acquireTab: () => {
      tabActive += 1;
      return () => {
        tabActive -= 1;
      };
    },
    acquireHost: () => {
      if (failHost) throw new Error("host attach failed");
      hostActive += 1;
      return () => {
        hostActive -= 1;
      };
    },
    setWindowBackgroundThrottling: (allowed) => windowThrottling.push(allowed),
  });

  // Starts hidden/minimized before initial sync completes: throttles once, acquires nothing.
  lease.sync();
  lease.sync();
  assert.equal(lease.isActive, false);
  assert.equal(tabActive, 0);
  assert.equal(hostActive, 0);
  assert.deepEqual(windowThrottling, [true]);

  // If acquireHost throws after acquireTab, tab lease is rolled back cleanly.
  viewing = true;
  assert.throws(() => lease.sync(), /host attach failed/);
  assert.equal(lease.isActive, false);
  assert.equal(tabActive, 0);
  assert.equal(hostActive, 0);

  // Subsequent sync succeeds once host attach is healthy.
  failHost = false;
  lease.sync();
  assert.equal(lease.isActive, true);
  assert.equal(tabActive, 1);
  assert.equal(hostActive, 1);
  assert.deepEqual(windowThrottling, [true, false]);
});

test("PipSchedulingLease and concurrent recording share refcounted host attachment and throttling cleanly", () => {
  let pipViewing = true;
  let tabRefs = 0;
  let hostRefs = 0;
  const acquireRefcountedTab = () => {
    tabRefs += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      tabRefs -= 1;
    };
  };
  const acquireRefcountedHost = () => {
    hostRefs += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      hostRefs -= 1;
    };
  };

  const pipLease = new PipSchedulingLease({
    isViewing: () => pipViewing,
    acquireTab: acquireRefcountedTab,
    acquireHost: acquireRefcountedHost,
    setWindowBackgroundThrottling: () => {},
  });

  // PiP starts visible, then recording starts concurrently.
  pipLease.sync();
  const releaseRecTab = acquireRefcountedTab();
  const releaseRecHost = acquireRefcountedHost();
  assert.equal(tabRefs, 2);
  assert.equal(hostRefs, 2);

  // Minimizing PiP releases PiP's leases, leaving recording's tab + host leases intact.
  pipViewing = false;
  pipLease.sync();
  assert.equal(tabRefs, 1);
  assert.equal(hostRefs, 1);

  // Stopping recording while PiP is still minimized drops both refcounts to 0.
  releaseRecHost();
  releaseRecTab();
  assert.equal(tabRefs, 0);
  assert.equal(hostRefs, 0);

  pipLease.dispose();
});
