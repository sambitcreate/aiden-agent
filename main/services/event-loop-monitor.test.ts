import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import type { EventLoopUtilization } from "node:perf_hooks";

import {
  diagnosticHealthSnapshot,
  flushDiagnosticHealth,
  initDiagnosticHealth,
} from "./diagnostic-health.js";
import { flushDiagnosticJournal, initDiagnosticJournal } from "./diagnostic-journal.js";
import {
  createEventLoopLagTracker,
  createEventLoopMonitor,
  EVENT_LOOP_LAG_TICK_MS,
  EVENT_LOOP_NOTICEABLE_STALL_RETENTION_MS,
  EVENT_LOOP_SAMPLE_INTERVAL_MS,
  EVENT_LOOP_STALL_LOG_FILENAME,
  EVENT_LOOP_STALL_LOG_MAX_BYTES,
  type EventLoopMonitorTimer,
  type EventLoopStallRecord,
} from "./event-loop-monitor.js";

function makeResourceUsage(overrides: Partial<NodeJS.ResourceUsage> = {}): NodeJS.ResourceUsage {
  return {
    userCPUTime: 100_000,
    systemCPUTime: 20_000,
    maxRSS: 50_000,
    sharedMemorySize: 0,
    unsharedDataSize: 0,
    unsharedStackSize: 0,
    minorPageFault: 10,
    majorPageFault: 1,
    swappedOut: 0,
    fsRead: 0,
    fsWrite: 0,
    ipcSent: 0,
    ipcReceived: 0,
    signalsCount: 0,
    voluntaryContextSwitches: 5,
    involuntaryContextSwitches: 2,
    ...overrides,
  };
}

class FakeMonitorHarness {
  nowMs = 0;
  baseEpochMs = Date.parse("2026-12-19T21:00:00.000Z");
  activeMs = 0;
  idleMs = 0;
  rusage = makeResourceUsage();
  loadavgValue: number[] = [2.4, 2.0, 1.8];
  cpuCount = 8;
  platform: NodeJS.Platform = "darwin";
  memory: NodeJS.MemoryUsage = {
    rss: 120_000_000,
    heapTotal: 80_000_000,
    heapUsed: 55_000_000,
    external: 2_000_000,
    arrayBuffers: 1_000_000,
  };
  readonly intervals: Array<{ fn: () => void; ms: number; cleared: boolean }> = [];

  advance(ms: number, activeDeltaMs = 0): void {
    this.nowMs += ms;
    this.activeMs += activeDeltaMs;
    this.idleMs += Math.max(0, ms - activeDeltaMs);
    this.rusage = {
      ...this.rusage,
      userCPUTime: this.rusage.userCPUTime + Math.round(activeDeltaMs * 800),
      systemCPUTime: this.rusage.systemCPUTime + Math.round(activeDeltaMs * 200),
      minorPageFault: this.rusage.minorPageFault + 12,
      majorPageFault: this.rusage.majorPageFault + 1,
      voluntaryContextSwitches: this.rusage.voluntaryContextSwitches + 7,
      involuntaryContextSwitches: this.rusage.involuntaryContextSwitches + 3,
    };
  }

  tickLag(): void {
    const tick = this.intervals.find(
      (entry) => entry.ms === EVENT_LOOP_LAG_TICK_MS && !entry.cleared,
    );
    assert.ok(tick, "lag tick interval should be registered");
    tick.fn();
  }

  runIdleTicks(ms: number): void {
    let remaining = ms;
    while (remaining >= EVENT_LOOP_LAG_TICK_MS) {
      this.advance(EVENT_LOOP_LAG_TICK_MS, 2);
      this.tickLag();
      remaining -= EVENT_LOOP_LAG_TICK_MS;
    }
    if (remaining > 0) this.advance(remaining, 0);
  }

  tickSample(): void {
    const sample = this.intervals.find(
      (entry) => entry.ms === EVENT_LOOP_SAMPLE_INTERVAL_MS && !entry.cleared,
    );
    assert.ok(sample, "sample interval should be registered");
    sample.fn();
  }

  options(extra: Parameters<typeof createEventLoopMonitor>[0] = {}) {
    return {
      nowMs: () => this.nowMs,
      nowDate: () => new Date(this.baseEpochMs + this.nowMs),
      platform: this.platform,
      eventLoopUtilization: (
        u1?: EventLoopUtilization,
        u2?: EventLoopUtilization,
      ): EventLoopUtilization => {
        if (u1 && u2) {
          const active = Math.max(0, u1.active - u2.active);
          const idle = Math.max(0, u1.idle - u2.idle);
          const total = active + idle;
          return { active, idle, utilization: total > 0 ? active / total : 0 };
        }
        const total = this.activeMs + this.idleMs;
        return {
          active: this.activeMs,
          idle: this.idleMs,
          utilization: total > 0 ? this.activeMs / total : 0,
        };
      },
      resourceUsage: () => ({ ...this.rusage }),
      loadavg: () => [...this.loadavgValue],
      availableParallelism: () => this.cpuCount,
      memoryUsage: () => ({ ...this.memory }),
      setInterval: (fn: () => void, ms: number): EventLoopMonitorTimer => {
        const handle = { fn, ms, cleared: false };
        this.intervals.push(handle);
        return {
          unref: () => undefined,
        };
      },
      clearInterval: () => {
        for (const entry of this.intervals) entry.cleared = true;
      },
      ...extra,
    };
  }
}

test("fixed-interval lag tracker measures overshoot without post-reset blind spots", () => {
  let clock = 0;
  const tracker = createEventLoopLagTracker(() => clock, 1_000);

  // Normal 1000 ms tick has zero lag.
  clock += 1_000;
  assert.equal(tracker.tick(), 0);

  // A 3500 ms tick produces 2500 ms of lag.
  clock += 3_500;
  assert.equal(tracker.tick(), 2_500);

  const snap1 = tracker.snapshotAndReset();
  assert.equal(snap1.delayMaxMs, 2_500);
  assert.equal(snap1.tickCount, 2);

  // Immediately after reset, an in-flight stall that hasn't fired its interval
  // callback yet is captured by peekMaxLagMs and snapshotAndReset.
  clock += 6_500;
  assert.equal(tracker.peekMaxLagMs(), 5_500);
  const snap2 = tracker.snapshotAndReset();
  assert.equal(snap2.delayMaxMs, 5_500);

  // Subsequent tick at the same clock does not double-count the flushed stall.
  assert.equal(tracker.tick(), 0);
});

test("stalls during the first 30-second warm-up and sleep-wake gaps produce zero logs or freeze notices", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-el-monitor-warmup-"));
  try {
    const stallLogPath = path.join(dir, EVENT_LOOP_STALL_LOG_FILENAME);
    const harness = new FakeMonitorHarness();
    const emitted: EventLoopStallRecord[] = [];
    const monitor = createEventLoopMonitor(
      harness.options({
        stallLogPath,
        emitDiagnosticStall: (record) => emitted.push(record),
      }),
    );
    monitor.start();

    // Synthetic 6000 ms block during initial 30-second warm-up window.
    harness.advance(7_000, 6_000);
    harness.tickLag();
    assert.equal(monitor.getLastNoticeableStall({ flush: true }), undefined);

    // First 30-second sample completes warm-up without emitting a stall.
    harness.advance(23_000, 200);
    harness.tickSample();
    assert.equal(emitted.length, 0);
    assert.equal(monitor.getLastNoticeableStall(), undefined);

    // Synthetic sleep-wake gap after warm-up: 10 minutes elapsed, but only 15 ms active.
    harness.advance(600_000, 15);
    harness.tickLag();
    harness.tickSample();
    await monitor.flushLog();

    assert.equal(emitted.length, 0);
    assert.equal(monitor.getLastNoticeableStall(), undefined);
    await assert.rejects(fs.stat(stallLogPath), { code: "ENOENT" });
    monitor.stop();
  } finally {
    await fs.rm(dir, { force: true, recursive: true });
  }
});

test("2500 ms stall emits journal event, increments degraded health count, and writes private rotating NDJSON log", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-el-monitor-2500-"));
  try {
    const logsDir = path.join(dir, "logs");
    const healthPath = path.join(logsDir, "diagnostic-health.json");
    const journalPath = path.join(logsDir, "aiden.log");
    const stallLogPath = path.join(logsDir, EVENT_LOOP_STALL_LOG_FILENAME);

    initDiagnosticHealth(healthPath, true);
    initDiagnosticJournal({ targetPath: journalPath, profile: "production" });

    const harness = new FakeMonitorHarness();
    const monitor = createEventLoopMonitor(harness.options({ stallLogPath }));
    monitor.start();

    // Complete warm-up.
    harness.advance(30_000, 100);
    harness.tickSample();

    // Synthetic 2500 ms main-process stall (3500 ms tick => 2500 ms lag, 2600 ms active).
    harness.advance(3_500, 2_600);
    harness.tickLag();
    harness.runIdleTicks(26_500);
    harness.tickSample();
    await monitor.flushLog();
    await flushDiagnosticJournal();
    await flushDiagnosticHealth();

    // 1. Diagnostic journal contains main-process-event-loop-stall.
    const journalLines = (await fs.readFile(journalPath, "utf8"))
      .trim()
      .split("\n")
      .map(
        (line) =>
          JSON.parse(line) as {
            event: string;
            outcome?: string;
            durationMs?: number;
            fields?: Record<string, unknown>;
          },
      );
    const stallEvent = journalLines.find(
      (entry) => entry.event === "main-process-event-loop-stall",
    );
    assert.ok(stallEvent, "diagnostic journal should record main-process-event-loop-stall");
    assert.equal(stallEvent.outcome, "degraded");
    assert.equal(stallEvent.durationMs, 2_500);
    assert.equal(stallEvent.fields?.delayMaxMs, 2_500);
    assert.equal(stallEvent.fields?.cpuCount, 8);
    assert.equal(stallEvent.fields?.loadAverage1m, 2.4);

    // 2. Diagnostic health degraded counter incremented for area "app".
    const health = diagnosticHealthSnapshot();
    const appCount = health.days.flatMap((day) => day.counts).find((entry) => entry.area === "app");
    assert.ok(appCount && appCount.degraded >= 1, "degraded health counter should increment");

    // 3. Dedicated rotating stall log contains the NDJSON record with private permissions.
    const rawLog = await fs.readFile(stallLogPath, "utf8");
    const records = rawLog
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line) as EventLoopStallRecord);
    assert.equal(records.length, 1);
    assert.equal(records[0]?.delayMaxMs, 2_500);
    assert.equal(records[0]?.loadAverage, 2.4);
    assert.equal(records[0]?.cpuCount, 8);
    assert.equal(records[0]?.rssBytes, 120_000_000);
    assert.ok(records[0]!.userCpuMs > 0);
    assert.ok(records[0]!.minorPageFaults > 0);
    assert.ok(records[0]!.voluntaryContextSwitches > 0);
    assert.doesNotMatch(rawLog, /\/Users|\/home|\/tmp|aiden-el-monitor/u);

    if (process.platform !== "win32") {
      const dirMode = (await fs.stat(logsDir)).mode & 0o777;
      const fileMode = (await fs.stat(stallLogPath)).mode & 0o777;
      assert.equal(dirMode, 0o700);
      assert.equal(fileMode, 0o600);
    }

    // 2500 ms is below the 5000 ms noticeable freeze threshold.
    assert.equal(monitor.getLastNoticeableStall(), undefined);
    monitor.stop();
  } finally {
    await fs.rm(dir, { force: true, recursive: true });
  }
});

test("5500 ms stall populates lastEventLoopStall on demand for 5 minutes and clears afterward", async () => {
  const harness = new FakeMonitorHarness();
  harness.loadavgValue = [10.5, 8.0, 6.0];
  harness.cpuCount = 8;
  const emitted: EventLoopStallRecord[] = [];
  const monitor = createEventLoopMonitor(
    harness.options({
      stallLogPath: null,
      emitDiagnosticStall: (record) => emitted.push(record),
    }),
  );
  monitor.start();

  // Complete warm-up.
  harness.advance(30_000, 100);
  harness.tickSample();

  // Synthetic 5500 ms block that just ended before the 30-second sample timer fires.
  harness.advance(6_500, 5_600);
  const flushed = monitor.getLastNoticeableStall({ flush: true });
  assert.deepEqual(flushed, {
    detectedAt: new Date(harness.baseEpochMs + 36_500).toISOString(),
    durationMs: 5_500,
    loadAverage: 10.5,
    cpuCount: 8,
  });
  assert.equal(emitted.length, 1);

  // Retained just before 5 minutes.
  harness.advance(EVENT_LOOP_NOTICEABLE_STALL_RETENTION_MS - 1_000, 50);
  assert.deepEqual(monitor.getLastNoticeableStall(), flushed);

  // Cleared once 5 minutes have elapsed.
  harness.advance(1_000, 50);
  assert.equal(monitor.getLastNoticeableStall(), undefined);
  monitor.stop();
});

test("Windows loadavg returning 0 omits loadAverage from stall records and freeze summaries", () => {
  const harness = new FakeMonitorHarness();
  harness.platform = "win32";
  harness.loadavgValue = [0, 0, 0];
  const emitted: EventLoopStallRecord[] = [];
  const monitor = createEventLoopMonitor(
    harness.options({
      stallLogPath: null,
      emitDiagnosticStall: (record) => emitted.push(record),
    }),
  );
  monitor.start();

  harness.advance(30_000, 50);
  harness.tickSample();

  harness.advance(6_500, 5_600);
  const summary = monitor.getLastNoticeableStall({ flush: true });
  assert.ok(summary);
  assert.equal("loadAverage" in summary, false);
  assert.equal(summary.cpuCount, 8);
  assert.equal(emitted.length, 1);
  assert.equal("loadAverage" in emitted[0]!, false);
  monitor.stop();
});

test("rotating stall log caps active file at 256 KiB and rejects symlinks without throwing", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-el-monitor-rotate-"));
  try {
    const stallLogPath = path.join(dir, EVENT_LOOP_STALL_LOG_FILENAME);
    const harness = new FakeMonitorHarness();
    // Use a small cap (1024 bytes) to exercise rotation deterministically, while verifying default constant is 256 KiB.
    assert.equal(EVENT_LOOP_STALL_LOG_MAX_BYTES, 256 * 1024);

    const monitor = createEventLoopMonitor(
      harness.options({
        stallLogPath,
        stallLogMaxBytes: 1_024,
        emitDiagnosticStall: () => undefined,
      }),
    );
    monitor.start();
    harness.advance(30_000, 50);
    harness.tickSample();

    for (let index = 0; index < 8; index += 1) {
      harness.advance(3_500, 3_200);
      harness.tickLag();
      harness.runIdleTicks(26_000);
      harness.tickSample();
    }
    await monitor.flushLog();

    const activeStat = await fs.stat(stallLogPath);
    const rotatedStat = await fs.stat(`${stallLogPath}.1`);
    assert.ok(activeStat.size > 0 && activeStat.size <= 1_024);
    assert.ok(rotatedStat.size > 0 && rotatedStat.size <= 1_024);
    monitor.stop();

    // Symlink target must be refused gracefully without crashing or overwriting the symlink target.
    const decoy = path.join(dir, "decoy.txt");
    await fs.writeFile(decoy, "untouched\n", "utf8");
    const symlinkLog = path.join(dir, "symlink-stalls.ndjson");
    await fs.symlink(decoy, symlinkLog);

    const symlinkMonitor = createEventLoopMonitor(
      harness.options({
        stallLogPath: symlinkLog,
        emitDiagnosticStall: () => undefined,
      }),
    );
    symlinkMonitor.start();
    harness.advance(30_000, 50);
    harness.tickSample();
    harness.advance(3_500, 2_600);
    harness.tickLag();
    harness.tickSample();
    await symlinkMonitor.flushLog();
    assert.equal(await fs.readFile(decoy, "utf8"), "untouched\n");
    symlinkMonitor.stop();
  } finally {
    await fs.rm(dir, { force: true, recursive: true });
  }
});
