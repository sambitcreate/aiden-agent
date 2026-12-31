import {
  closeSync,
  constants as fsConstants,
  fchmodSync,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
} from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { performance, type EventLoopUtilization } from "node:perf_hooks";

import type { DiagnosticSafeFields } from "./diagnostics-contract.js";
import { diagnosticJournalPath, writeDiagnosticEvent } from "./diagnostic-journal.js";

export const EVENT_LOOP_LAG_TICK_MS = 1_000;
export const EVENT_LOOP_SAMPLE_INTERVAL_MS = 30_000;
export const EVENT_LOOP_WARMUP_MS = 30_000;
export const EVENT_LOOP_STALL_LOG_THRESHOLD_MS = 2_000;
export const EVENT_LOOP_NOTICEABLE_STALL_THRESHOLD_MS = 5_000;
export const EVENT_LOOP_NOTICEABLE_STALL_RETENTION_MS = 5 * 60 * 1_000;
export const EVENT_LOOP_STALL_LOG_MAX_BYTES = 256 * 1024;
export const EVENT_LOOP_STALL_LOG_FILENAME = "event-loop-stalls.ndjson";

export interface EventLoopStallSummary {
  detectedAt: string;
  durationMs: number;
  loadAverage?: number;
  cpuCount: number;
}

export interface EventLoopStallRecord {
  at: string;
  delayMaxMs: number;
  delayMeanMs: number;
  sampleDurationMs: number;
  activeMs: number;
  idleMs: number;
  utilization: number;
  userCpuMs: number;
  systemCpuMs: number;
  minorPageFaults: number;
  majorPageFaults: number;
  voluntaryContextSwitches: number;
  involuntaryContextSwitches: number;
  loadAverage?: number;
  cpuCount: number;
  rssBytes: number;
  heapUsedBytes: number;
  heapTotalBytes: number;
}

export interface EventLoopLagSnapshot {
  delayMaxMs: number;
  delayMeanMs: number;
  tickCount: number;
}

export interface EventLoopLagTracker {
  tick(): number;
  peekMaxLagMs(): number;
  snapshotAndReset(): EventLoopLagSnapshot;
  reset(): void;
}

export interface EventLoopMonitorTimer {
  unref?: () => void;
}

export interface EventLoopMonitorOptions {
  /** Monotonic millisecond clock used for lag and retention intervals. */
  nowMs?: () => number;
  /** Wall clock used for ISO timestamps on logged records and stall summaries. */
  nowDate?: () => Date;
  tickIntervalMs?: number;
  sampleIntervalMs?: number;
  warmupMs?: number;
  stallLogThresholdMs?: number;
  noticeableStallThresholdMs?: number;
  noticeableStallRetentionMs?: number;
  stallLogPath?: string | null;
  stallLogMaxBytes?: number;
  platform?: NodeJS.Platform;
  eventLoopUtilization?: (
    util1?: EventLoopUtilization,
    util2?: EventLoopUtilization,
  ) => EventLoopUtilization;
  resourceUsage?: () => NodeJS.ResourceUsage;
  loadavg?: () => number[];
  availableParallelism?: () => number;
  memoryUsage?: () => NodeJS.MemoryUsage;
  setInterval?: (fn: () => void, ms: number) => EventLoopMonitorTimer;
  clearInterval?: (handle: EventLoopMonitorTimer) => void;
  /** Override diagnostic journal emission (defaults to `writeDiagnosticEvent`). */
  emitDiagnosticStall?: (record: EventLoopStallRecord) => void;
}

export interface EventLoopMonitor {
  start(): void;
  stop(): void;
  /** Run one scheduled 30-second sample immediately (primarily for deterministic tests). */
  sampleNow(): EventLoopStallSummary | undefined;
  /** Flush any just-finished stall and return the latest noticeable stall if within retention. */
  getLastNoticeableStall(options?: { flush?: boolean }): EventLoopStallSummary | undefined;
  /** Wait for pending rotating stall log writes to finish. */
  flushLog(): Promise<void>;
}

function roundNumber(value: number, decimals = 2): number {
  if (!Number.isFinite(value)) return 0;
  const factor = 10 ** decimals;
  return Math.round(value * factor) / factor;
}

function nonNegativeDelta(next: number, prev: number): number {
  if (!Number.isFinite(next) || !Number.isFinite(prev)) return 0;
  return Math.max(0, next - prev);
}

/**
 * Fixed-interval lag tracker modeled on t3code's `makeLagTracker`: measures
 * overshoot beyond `tickIntervalMs` on each interval tick and folds any
 * in-flight overshoot on demand so post-reset blind spots are avoided.
 */
export function createEventLoopLagTracker(
  nowMs: () => number = () => performance.now(),
  tickIntervalMs = EVENT_LOOP_LAG_TICK_MS,
): EventLoopLagTracker {
  let lastTickMs = nowMs();
  let delayMaxMs = 0;
  let delaySumMs = 0;
  let tickCount = 0;

  return {
    tick(): number {
      const current = nowMs();
      const lagMs = Math.max(0, current - lastTickMs - tickIntervalMs);
      lastTickMs = current;
      if (lagMs > delayMaxMs) delayMaxMs = lagMs;
      delaySumMs += lagMs;
      tickCount += 1;
      return lagMs;
    },
    peekMaxLagMs(): number {
      const current = nowMs();
      const inFlightLagMs = Math.max(0, current - lastTickMs - tickIntervalMs);
      return Math.max(delayMaxMs, inFlightLagMs);
    },
    snapshotAndReset(): EventLoopLagSnapshot {
      const current = nowMs();
      const inFlightLagMs = Math.max(0, current - lastTickMs - tickIntervalMs);
      if (inFlightLagMs > 0) {
        if (inFlightLagMs > delayMaxMs) delayMaxMs = inFlightLagMs;
        delaySumMs += inFlightLagMs;
        tickCount += 1;
        lastTickMs = current;
      }
      const snapshot: EventLoopLagSnapshot = {
        delayMaxMs,
        delayMeanMs: tickCount > 0 ? delaySumMs / tickCount : 0,
        tickCount,
      };
      delayMaxMs = 0;
      delaySumMs = 0;
      tickCount = 0;
      return snapshot;
    },
    reset(): void {
      lastTickMs = nowMs();
      delayMaxMs = 0;
      delaySumMs = 0;
      tickCount = 0;
    },
  };
}

function ensurePrivateStallDirectory(directory: string): void {
  try {
    const metadata = lstatSync(directory);
    if (!metadata.isDirectory() || metadata.isSymbolicLink()) {
      throw new Error("Stall log directory is not a private directory.");
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    mkdirSync(directory, { recursive: true, mode: 0o700 });
    const metadata = lstatSync(directory);
    if (!metadata.isDirectory() || metadata.isSymbolicLink()) {
      throw new Error("Stall log directory is not a private directory.");
    }
  }
  const descriptor = openSync(
    directory,
    fsConstants.O_RDONLY | fsConstants.O_DIRECTORY | fsConstants.O_NOFOLLOW,
  );
  try {
    const metadata = fstatSync(descriptor);
    if (!metadata.isDirectory()) throw new Error("Stall log directory changed during validation.");
    fchmodSync(descriptor, 0o700);
  } finally {
    closeSync(descriptor);
  }
}

async function appendRotatingStallLine(
  target: string,
  line: string,
  maxBytes: number,
): Promise<void> {
  const incomingBytes = Buffer.byteLength(line, "utf8");
  if (incomingBytes > maxBytes) return;
  const directory = path.dirname(target);
  ensurePrivateStallDirectory(directory);

  let currentBytes = 0;
  try {
    const metadata = await fs.lstat(target);
    if (!metadata.isFile() || metadata.isSymbolicLink() || metadata.nlink !== 1) {
      throw new Error("Stall log is not an owned regular file.");
    }
    currentBytes = metadata.size;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }

  if (currentBytes > 0 && currentBytes + incomingBytes > maxBytes) {
    const rotated = `${target}.1`;
    await fs.rm(rotated, { force: true });
    await fs.rename(target, rotated);
  }

  const handle = await fs.open(
    target,
    fsConstants.O_WRONLY | fsConstants.O_CREAT | fsConstants.O_APPEND | fsConstants.O_NOFOLLOW,
    0o600,
  );
  try {
    const metadata = await handle.stat();
    if (!metadata.isFile() || metadata.nlink !== 1) {
      throw new Error("Stall log is not an owned regular file.");
    }
    if ((metadata.mode & 0o777) !== 0o600) await handle.chmod(0o600);
    await handle.writeFile(line, "utf8");
  } finally {
    await handle.close();
  }
}

function readOneMinuteLoadAverage(
  platform: NodeJS.Platform,
  loadavg: () => number[],
): number | undefined {
  // Windows os.loadavg() always returns [0, 0, 0]; omit it rather than reporting a bogus zero.
  if (platform === "win32") return undefined;
  try {
    const first = loadavg()[0];
    if (typeof first !== "number" || !Number.isFinite(first) || first <= 0) return undefined;
    return roundNumber(first, 2);
  } catch {
    return undefined;
  }
}

function readCpuCount(availableParallelism: () => number): number {
  try {
    const count = availableParallelism();
    return Number.isInteger(count) && count > 0 ? count : 1;
  } catch {
    return 1;
  }
}

function emitDefaultDiagnosticStall(record: EventLoopStallRecord): void {
  const fields: Record<string, number> = {
    delayMaxMs: record.delayMaxMs,
    activeMs: record.activeMs,
    idleMs: record.idleMs,
    utilization: record.utilization,
    userCpuMs: record.userCpuMs,
    systemCpuMs: record.systemCpuMs,
    minorPageFaults: record.minorPageFaults,
    majorPageFaults: record.majorPageFaults,
    voluntaryContextSwitches: record.voluntaryContextSwitches,
    involuntaryContextSwitches: record.involuntaryContextSwitches,
    cpuCount: record.cpuCount,
    rssBytes: record.rssBytes,
    heapUsedBytes: record.heapUsedBytes,
    heapTotalBytes: record.heapTotalBytes,
    ...(record.loadAverage === undefined ? {} : { loadAverage1m: record.loadAverage }),
  };
  writeDiagnosticEvent({
    level: "warn",
    area: "app",
    event: "main-process-event-loop-stall",
    durationMs: record.delayMaxMs,
    outcome: "degraded",
    code: "unresponsive",
    fields: fields as DiagnosticSafeFields,
  });
}

export function createEventLoopMonitor(options: EventLoopMonitorOptions = {}): EventLoopMonitor {
  const nowMs = options.nowMs ?? (() => performance.now());
  const nowDate = options.nowDate ?? (() => new Date());
  const tickIntervalMs = options.tickIntervalMs ?? EVENT_LOOP_LAG_TICK_MS;
  const sampleIntervalMs = options.sampleIntervalMs ?? EVENT_LOOP_SAMPLE_INTERVAL_MS;
  const warmupMs = options.warmupMs ?? EVENT_LOOP_WARMUP_MS;
  const stallLogThresholdMs = options.stallLogThresholdMs ?? EVENT_LOOP_STALL_LOG_THRESHOLD_MS;
  const noticeableStallThresholdMs =
    options.noticeableStallThresholdMs ?? EVENT_LOOP_NOTICEABLE_STALL_THRESHOLD_MS;
  const noticeableStallRetentionMs =
    options.noticeableStallRetentionMs ?? EVENT_LOOP_NOTICEABLE_STALL_RETENTION_MS;
  const stallLogMaxBytes = options.stallLogMaxBytes ?? EVENT_LOOP_STALL_LOG_MAX_BYTES;
  const platform = options.platform ?? process.platform;
  const readElu =
    options.eventLoopUtilization ??
    ((u1?: EventLoopUtilization, u2?: EventLoopUtilization) =>
      performance.eventLoopUtilization(u1, u2));
  const readResourceUsage = options.resourceUsage ?? (() => process.resourceUsage());
  const readLoadavg = options.loadavg ?? (() => os.loadavg());
  const readParallelism = options.availableParallelism ?? (() => os.availableParallelism());
  const readMemoryUsage = options.memoryUsage ?? (() => process.memoryUsage());
  const scheduleInterval =
    options.setInterval ?? ((fn: () => void, ms: number) => setInterval(fn, ms));
  const cancelInterval =
    options.clearInterval ??
    ((handle: EventLoopMonitorTimer) => clearInterval(handle as ReturnType<typeof setInterval>));
  const emitDiagnosticStall = options.emitDiagnosticStall ?? emitDefaultDiagnosticStall;

  const lagTracker = createEventLoopLagTracker(nowMs, tickIntervalMs);
  let started = false;
  let warmedUp = false;
  let startedAtMs = 0;
  let lastSampleAtMs = 0;
  let prevElu: EventLoopUtilization | undefined;
  let prevResourceUsage: NodeJS.ResourceUsage | undefined;
  let tickTimer: EventLoopMonitorTimer | undefined;
  let sampleTimer: EventLoopMonitorTimer | undefined;
  let latestNoticeableStall: EventLoopStallSummary | undefined;
  let latestNoticeableStallAtMs = 0;
  let writeQueue: Promise<void> = Promise.resolve();

  function resolveStallLogPath(): string | null {
    if (options.stallLogPath !== undefined) return options.stallLogPath;
    const journal = diagnosticJournalPath();
    return journal ? path.join(path.dirname(journal), EVENT_LOOP_STALL_LOG_FILENAME) : null;
  }

  function resetBaselines(): void {
    lagTracker.reset();
    lastSampleAtMs = nowMs();
    try {
      prevElu = readElu();
    } catch {
      prevElu = undefined;
    }
    try {
      prevResourceUsage = readResourceUsage();
    } catch {
      prevResourceUsage = undefined;
    }
  }

  function readRetainedStall(): EventLoopStallSummary | undefined {
    if (!latestNoticeableStall) return undefined;
    if (nowMs() - latestNoticeableStallAtMs >= noticeableStallRetentionMs) {
      latestNoticeableStall = undefined;
      latestNoticeableStallAtMs = 0;
      return undefined;
    }
    return { ...latestNoticeableStall };
  }

  function enqueueStallLogRecord(record: EventLoopStallRecord): void {
    const target = resolveStallLogPath();
    if (!target) return;
    const line = `${JSON.stringify(record)}\n`;
    writeQueue = writeQueue
      .then(() => appendRotatingStallLine(target, line, stallLogMaxBytes))
      .catch(() => {
        // Disk errors must never crash or block the main process.
      });
  }

  function runSample(reason: "interval" | "flush"): EventLoopStallSummary | undefined {
    try {
      const currentMs = nowMs();
      if (!warmedUp) {
        // Skip the initial 30-second warm-up window so startup and migrations
        // never produce false-positive stall logs or freeze notices.
        if (reason === "interval" || currentMs - startedAtMs >= warmupMs) {
          resetBaselines();
          warmedUp = true;
        }
        return undefined;
      }

      // On-demand flushes only cut a fresh sample when lag actually crossed the
      // stall threshold; otherwise leave the 30-second sampling window intact.
      if (reason === "flush" && lagTracker.peekMaxLagMs() <= stallLogThresholdMs) {
        return readRetainedStall();
      }

      const lag = lagTracker.snapshotAndReset();
      const sampleDurationMs = Math.max(0, Math.round(currentMs - lastSampleAtMs));
      lastSampleAtMs = currentMs;

      const nextElu = readElu();
      const eluDelta = prevElu ? readElu(nextElu, prevElu) : nextElu;
      prevElu = nextElu;

      const nextResourceUsage = readResourceUsage();
      const previousRusage = prevResourceUsage ?? nextResourceUsage;
      prevResourceUsage = nextResourceUsage;

      // Classify as a stall only when lag exceeds 2000 ms AND active event-loop
      // time is at least the maximum lag (filtering out idle sleep-wake gaps).
      if (lag.delayMaxMs > stallLogThresholdMs && eluDelta.active >= lag.delayMaxMs) {
        const memory = readMemoryUsage();
        const cpuCount = readCpuCount(readParallelism);
        const loadAverage = readOneMinuteLoadAverage(platform, readLoadavg);
        const at = nowDate().toISOString();
        const durationMs = Math.round(lag.delayMaxMs);
        const record: EventLoopStallRecord = {
          at,
          delayMaxMs: durationMs,
          delayMeanMs: roundNumber(lag.delayMeanMs, 2),
          sampleDurationMs,
          activeMs: roundNumber(eluDelta.active, 2),
          idleMs: roundNumber(eluDelta.idle, 2),
          utilization: roundNumber(eluDelta.utilization, 4),
          userCpuMs: roundNumber(
            nonNegativeDelta(nextResourceUsage.userCPUTime, previousRusage.userCPUTime) / 1_000,
            2,
          ),
          systemCpuMs: roundNumber(
            nonNegativeDelta(nextResourceUsage.systemCPUTime, previousRusage.systemCPUTime) / 1_000,
            2,
          ),
          minorPageFaults: nonNegativeDelta(
            nextResourceUsage.minorPageFault,
            previousRusage.minorPageFault,
          ),
          majorPageFaults: nonNegativeDelta(
            nextResourceUsage.majorPageFault,
            previousRusage.majorPageFault,
          ),
          voluntaryContextSwitches: nonNegativeDelta(
            nextResourceUsage.voluntaryContextSwitches,
            previousRusage.voluntaryContextSwitches,
          ),
          involuntaryContextSwitches: nonNegativeDelta(
            nextResourceUsage.involuntaryContextSwitches,
            previousRusage.involuntaryContextSwitches,
          ),
          ...(loadAverage === undefined ? {} : { loadAverage }),
          cpuCount,
          rssBytes: memory.rss,
          heapUsedBytes: memory.heapUsed,
          heapTotalBytes: memory.heapTotal,
        };

        try {
          emitDiagnosticStall(record);
        } catch {
          // Diagnostics must never disrupt the main process.
        }
        enqueueStallLogRecord(record);

        if (lag.delayMaxMs >= noticeableStallThresholdMs) {
          latestNoticeableStall = {
            detectedAt: at,
            durationMs,
            ...(loadAverage === undefined ? {} : { loadAverage }),
            cpuCount,
          };
          latestNoticeableStallAtMs = currentMs;
        }
      }

      return readRetainedStall();
    } catch {
      // Monitor failures must degrade gracefully and never crash the main process.
      return readRetainedStall();
    }
  }

  return {
    start(): void {
      if (started) return;
      started = true;
      warmedUp = false;
      startedAtMs = nowMs();
      resetBaselines();
      tickTimer = scheduleInterval(() => {
        try {
          lagTracker.tick();
        } catch {
          // Ignore lag tick errors.
        }
      }, tickIntervalMs);
      tickTimer.unref?.();
      sampleTimer = scheduleInterval(() => {
        runSample("interval");
      }, sampleIntervalMs);
      sampleTimer.unref?.();
    },
    stop(): void {
      if (!started) return;
      started = false;
      if (tickTimer !== undefined) {
        cancelInterval(tickTimer);
        tickTimer = undefined;
      }
      if (sampleTimer !== undefined) {
        cancelInterval(sampleTimer);
        sampleTimer = undefined;
      }
    },
    sampleNow(): EventLoopStallSummary | undefined {
      if (!started) return readRetainedStall();
      return runSample("interval");
    },
    getLastNoticeableStall(queryOptions?: { flush?: boolean }): EventLoopStallSummary | undefined {
      if (queryOptions?.flush && started) return runSample("flush");
      return readRetainedStall();
    },
    async flushLog(): Promise<void> {
      await writeQueue;
    },
  };
}

let activeMainEventLoopMonitor: EventLoopMonitor | null = null;

export function startMainEventLoopMonitor(options?: EventLoopMonitorOptions): EventLoopMonitor {
  if (activeMainEventLoopMonitor) return activeMainEventLoopMonitor;
  const monitor = createEventLoopMonitor(options);
  monitor.start();
  activeMainEventLoopMonitor = monitor;
  return monitor;
}

export function stopMainEventLoopMonitor(): void {
  activeMainEventLoopMonitor?.stop();
  activeMainEventLoopMonitor = null;
}

export function getLastEventLoopStall(options?: {
  flush?: boolean;
}): EventLoopStallSummary | undefined {
  return activeMainEventLoopMonitor?.getLastNoticeableStall(options);
}
