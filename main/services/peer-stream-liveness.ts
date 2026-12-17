import { AIDEN_REMOTE_SSE_HEARTBEAT_MS } from "./aiden-remote-protocol.js";
import type { PeerRouteKind } from "./peer-route-policy.js";
import type { PeerRunTimers } from "./peer-run-subscriptions.js";

/**
 * Wake liveness grace window for LAN routes: at least one full host heartbeat
 * plus a scheduling margin, so a live quiet stream is not recycled between
 * heartbeats.
 */
export const PEER_STREAM_LIVENESS_LAN_MS = AIDEN_REMOTE_SSE_HEARTBEAT_MS + 5_000;
/**
 * Wake liveness grace window for Tailscale routes: two heartbeat intervals to
 * absorb relay latency while still recycling well before a stream stays dead.
 */
export const PEER_STREAM_LIVENESS_TAILSCALE_MS = AIDEN_REMOTE_SSE_HEARTBEAT_MS * 2;

export function peerStreamLivenessGraceMs(routeKind: PeerRouteKind | undefined): number {
  return routeKind === "tailscale"
    ? PEER_STREAM_LIVENESS_TAILSCALE_MS
    : PEER_STREAM_LIVENESS_LAN_MS;
}

export interface PeerStreamLivenessEntry {
  /** Records one inbound SSE frame or heartbeat comment on this stream. */
  recordActivity(): void;
  /** Monotonic count of inbound frames/heartbeats recorded on this stream. */
  readonly activityCount: number;
  /** Unregisters the stream when its connection closes. */
  unregister(): void;
}

interface TrackedStream {
  readonly hostId: string;
  readonly onRecycle: () => void;
  activityCount: number;
  active: boolean;
}

/**
 * Tracks per-stream inbound SSE activity counters across host feeds, run
 * streams, and bot session streams so wake probes can recycle only silent
 * sockets without tearing down active streams or the host supervisor.
 */
export class PeerStreamLiveness {
  private readonly streamsByHost = new Map<string, Set<TrackedStream>>();
  private readonly pendingChecks = new Map<string, unknown>();

  constructor(private readonly timers: PeerRunTimers) {}

  register(hostId: string, onRecycle: () => void): PeerStreamLivenessEntry {
    const record: TrackedStream = {
      hostId,
      onRecycle,
      activityCount: 0,
      active: true,
    };
    let hostStreams = this.streamsByHost.get(hostId);
    if (!hostStreams) {
      hostStreams = new Set();
      this.streamsByHost.set(hostId, hostStreams);
    }
    hostStreams.add(record);
    return {
      recordActivity: () => {
        if (record.active) record.activityCount += 1;
      },
      get activityCount() {
        return record.activityCount;
      },
      unregister: () => {
        if (!record.active) return;
        record.active = false;
        const set = this.streamsByHost.get(hostId);
        set?.delete(record);
        if (set?.size === 0) this.streamsByHost.delete(hostId);
      },
    };
  }

  /**
   * Snapshots inbound activity counters for all currently registered streams on
   * `hostId` and recycles any stream that records zero frames during `graceMs`.
   */
  checkHost(
    hostId: string,
    graceMs: number,
    options: { shouldRecycle?: () => boolean } = {},
  ): void {
    this.cancelHost(hostId);
    const hostStreams = this.streamsByHost.get(hostId);
    if (!hostStreams || hostStreams.size === 0) return;
    const baseline = new Map<TrackedStream, number>();
    for (const stream of hostStreams) {
      baseline.set(stream, stream.activityCount);
    }
    const timer = this.timers.set(() => {
      if (this.pendingChecks.get(hostId) === timer) this.pendingChecks.delete(hostId);
      if (options.shouldRecycle && !options.shouldRecycle()) return;
      for (const [stream, countBefore] of baseline) {
        if (!stream.active || stream.activityCount > countBefore) continue;
        try {
          stream.onRecycle();
        } catch {
          // One stream recycle failure must not block recycling other silent streams.
        }
      }
    }, graceMs);
    this.pendingChecks.set(hostId, timer);
  }

  cancelHost(hostId: string): void {
    const timer = this.pendingChecks.get(hostId);
    if (timer === undefined) return;
    this.timers.clear(timer);
    this.pendingChecks.delete(hostId);
  }

  close(): void {
    for (const timer of this.pendingChecks.values()) this.timers.clear(timer);
    this.pendingChecks.clear();
    for (const hostStreams of this.streamsByHost.values()) {
      for (const stream of hostStreams) stream.active = false;
    }
    this.streamsByHost.clear();
  }
}
