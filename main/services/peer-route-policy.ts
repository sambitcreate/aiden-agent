import type { PeerHostView } from "../../renderer/shared/peer-host.js";

export type PeerRouteKind = NonNullable<PeerHostView["activeRouteKind"]>;

/** Initial interval before checking a saved LAN route while connected over Tailscale. */
export const PEER_ROUTE_CHECK_INITIAL_MS = 60_000;
/** Maximum backoff interval for unreachable LAN route checks (30 minutes). */
export const PEER_ROUTE_CHECK_MAX_MS = 30 * 60_000;
/** Cooldown after a LAN switch attempt falls back to Tailscale (5 minutes). */
export const PEER_ROUTE_SWITCH_COOLDOWN_MS = 5 * 60_000;
/** Minimum floor between preferred-route probes in the registry to prevent rapid flapping. */
export const PEER_ROUTE_CHECK_FLOOR_MS = 30_000;

interface HostRouteState {
  unreachableCount: number;
  pendingLanSwitch: boolean;
  cooldownUntil: number;
  lastActivityAt: number;
}

/**
 * Pure TypeScript route-check backoff and failed-switch cooldown policy.
 * Owned once by `PeerHostRegistry`: route probes and connects record outcomes
 * here, while `PeerHostManager` reads the scheduling delay and resets the
 * backoff on wake. Keeping one instance prevents double-counted failures and
 * stale pending-switch cooldowns across a re-pair.
 */
export class PeerRoutePolicy {
  private readonly hosts = new Map<string, HostRouteState>();

  private state(hostId: string): HostRouteState {
    let entry = this.hosts.get(hostId);
    if (!entry) {
      entry = {
        unreachableCount: 0,
        pendingLanSwitch: false,
        cooldownUntil: 0,
        lastActivityAt: 0,
      };
      this.hosts.set(hostId, entry);
    }
    return entry;
  }

  /** True when `hostId` is currently suppressed by a failed LAN switch cooldown. */
  isCoolingDown(hostId: string, now: number): boolean {
    const entry = this.hosts.get(hostId);
    return entry !== undefined && now < entry.cooldownUntil;
  }

  /** True when the manager is allowed to run a LAN preference check now. */
  canCheck(hostId: string, now: number): boolean {
    return !this.isCoolingDown(hostId, now);
  }

  /** True when the registry is allowed to probe LAN now (respects cooldown and 30 s floor). */
  canProbe(hostId: string, now: number): boolean {
    const entry = this.hosts.get(hostId);
    if (!entry) return true;
    if (now < entry.cooldownUntil) return false;
    return now - entry.lastActivityAt >= PEER_ROUTE_CHECK_FLOOR_MS;
  }

  /**
   * Delay before the next scheduled LAN route check while connected over
   * Tailscale. `jitter` may spread the backoff without ever shortening an
   * active failed-switch cooldown.
   */
  nextCheckDelayMs(
    hostId: string,
    now: number,
    jitter: (ms: number) => number = (ms) => ms,
  ): number {
    const entry = this.hosts.get(hostId);
    const failures = entry?.unreachableCount ?? 0;
    const backoff = jitter(
      Math.min(PEER_ROUTE_CHECK_INITIAL_MS * 2 ** failures, PEER_ROUTE_CHECK_MAX_MS),
    );
    const remainingCooldown = entry ? Math.max(0, entry.cooldownUntil - now) : 0;
    return Math.max(backoff, remainingCooldown);
  }

  /** Records that a LAN probe started at `now`. */
  recordProbeStart(hostId: string, now: number): void {
    this.state(hostId).lastActivityAt = now;
  }

  /** Records that a scheduled LAN route check found LAN unreachable. */
  recordUnreachable(hostId: string): void {
    const entry = this.state(hostId);
    // Cap exponent growth so repeated checks never overflow.
    if (entry.unreachableCount < 16) entry.unreachableCount += 1;
  }

  /** Records that `preferReachableRoute` returned `true` and a switch to LAN is starting. */
  recordSwitchAttempt(hostId: string): void {
    const entry = this.state(hostId);
    entry.pendingLanSwitch = true;
    entry.unreachableCount = 0;
  }

  /**
   * Records the route kind a host connected on. If a LAN switch was just
   * attempted and the connection landed back on Tailscale, enforces the
   * 5-minute cooldown before checking LAN again.
   */
  recordConnectedRoute(hostId: string, routeKind: PeerRouteKind | undefined, now: number): void {
    const entry = this.state(hostId);
    entry.lastActivityAt = now;
    if (routeKind === "lan") {
      entry.pendingLanSwitch = false;
      entry.unreachableCount = 0;
      entry.cooldownUntil = 0;
      return;
    }
    if (routeKind === "tailscale" && entry.pendingLanSwitch) {
      entry.pendingLanSwitch = false;
      entry.unreachableCount = 0;
      entry.cooldownUntil = now + PEER_ROUTE_SWITCH_COOLDOWN_MS;
    }
  }

  /** Resets exponential backoff (e.g. on wake/network change) while preserving active switch cooldown. */
  resetBackoff(hostId: string): void {
    const entry = this.hosts.get(hostId);
    if (!entry) return;
    entry.unreachableCount = 0;
  }

  clear(hostId: string): void {
    this.hosts.delete(hostId);
  }

  clearAll(): void {
    this.hosts.clear();
  }
}
