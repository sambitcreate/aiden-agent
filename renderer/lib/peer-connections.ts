import type {
  PeerDiscoveredDevice,
  PeerHostEventLoopStall,
  PeerHostStatus,
  PeerHostView,
  PeerPairingFailure,
} from "../shared/peer-host";
import { settingsPathLabel } from "./settings-section";

export const PEER_HOST_FREEZE_NOTICE_MIN_MS = 5_000;
export const PEER_HOST_FREEZE_NOTICE_WINDOW_MS = 5 * 60 * 1_000;
const MAX_SEEN_HOST_FREEZE_KEYS = 128;

export type PeerHostFreezeCause = "cpu_overload" | "main_process_busy";

export interface PeerHostFreezeNotice {
  /** Stable deduplication key: `${hostId}:${detectedAt}`. */
  key: string;
  hostId: string;
  hostName: string;
  detectedAt: string;
  durationMs: number;
  cause: PeerHostFreezeCause;
  title: string;
  description: string;
}

/** Soft status fills from the shared `Badge`; `gray` is the neutral control fill. */
export type PeerConnectionTone = "gray" | "blue" | "green" | "warning" | "red";

export interface PeerHostPresentation {
  label: string;
  tone: PeerConnectionTone;
  /** One line explaining a state that needs attention, if any. */
  detail?: string;
  /** Reconnecting now could help. */
  canReconnect: boolean;
  /** Only pairing again restores access. */
  needsRepair: boolean;
}

function seconds(ms: number): string {
  const value = Math.max(1, Math.ceil(ms / 1_000));
  return value === 1 ? "1 second" : `${value} seconds`;
}

function freezeDuration(ms: number): string {
  const rounded = Math.round(ms / 100) / 10;
  if (rounded < 10 && !Number.isInteger(rounded)) return `${rounded.toFixed(1)} seconds`;
  return seconds(ms);
}

/**
 * Modeled on t3code's `hostFreezeNotice`: explains a recent noticeable main-process
 * stall (>= 5 s within the last 5 minutes), distinguishing host CPU overload
 * (`loadAverage > cpuCount`) from a busy Aiden main process.
 */
export function peerHostFreezeNotice(
  host: Pick<PeerHostView, "id" | "name">,
  stall: PeerHostEventLoopStall | undefined,
  now?: number,
): PeerHostFreezeNotice | null {
  if (!stall) return null;
  if (!Number.isFinite(stall.durationMs) || stall.durationMs < PEER_HOST_FREEZE_NOTICE_MIN_MS) {
    return null;
  }
  const detectedAtMs = Date.parse(stall.detectedAt);
  if (!Number.isFinite(detectedAtMs)) return null;
  if (now !== undefined && now - detectedAtMs > PEER_HOST_FREEZE_NOTICE_WINDOW_MS) {
    return null;
  }
  const cpuOverloaded =
    typeof stall.loadAverage === "number" &&
    Number.isFinite(stall.loadAverage) &&
    stall.cpuCount > 0 &&
    stall.loadAverage > stall.cpuCount;
  const cause: PeerHostFreezeCause = cpuOverloaded ? "cpu_overload" : "main_process_busy";
  const duration = freezeDuration(stall.durationMs);
  const title = `${host.name} briefly froze`;
  const description = cpuOverloaded
    ? `${host.name} was unresponsive for ${duration} because the host CPU was overloaded (load ${stall.loadAverage!.toFixed(1)} across ${stall.cpuCount} ${stall.cpuCount === 1 ? "core" : "cores"}).`
    : `${host.name} was unresponsive for ${duration} because the Aiden main process was busy.`;
  return {
    key: `${host.id}:${stall.detectedAt}`,
    hostId: host.id,
    hostName: host.name,
    detectedAt: stall.detectedAt,
    durationMs: stall.durationMs,
    cause,
    title,
    description,
  };
}

export interface HostFreezeNoticeTracker {
  /** Return a notice once per `(hostId, detectedAt)` key when connected; null if already shown or absent. */
  consume(
    host: Pick<PeerHostView, "id" | "name">,
    status: PeerHostStatus | undefined,
    now?: number,
  ): PeerHostFreezeNotice | null;
  /** Collect all unseen notices across a host list and status snapshot. */
  collect(
    hosts: readonly Pick<PeerHostView, "id" | "name">[],
    statuses: readonly PeerHostStatus[],
    now?: number,
  ): PeerHostFreezeNotice[];
  reset(): void;
}

/**
 * Deduplicates host-freeze reconnect notices per `(hostId, detectedAt)` key,
 * modeled on t3code's `HostFreezeToastCoordinator`.
 */
export function createHostFreezeNoticeTracker(): HostFreezeNoticeTracker {
  const seenKeys = new Set<string>();

  const remember = (key: string): boolean => {
    if (seenKeys.has(key)) return false;
    if (seenKeys.size >= MAX_SEEN_HOST_FREEZE_KEYS) {
      const oldest = seenKeys.values().next().value;
      if (oldest !== undefined) seenKeys.delete(oldest);
    }
    seenKeys.add(key);
    return true;
  };

  const consume = (
    host: Pick<PeerHostView, "id" | "name">,
    status: PeerHostStatus | undefined,
    now?: number,
  ): PeerHostFreezeNotice | null => {
    if (!status || status.state.kind !== "connected") return null;
    const notice = peerHostFreezeNotice(host, status.lastEventLoopStall, now);
    if (!notice || !remember(notice.key)) return null;
    return notice;
  };

  return {
    consume,
    collect(hosts, statuses, now): PeerHostFreezeNotice[] {
      const byHostId = new Map(statuses.map((entry) => [entry.hostId, entry]));
      const notices: PeerHostFreezeNotice[] = [];
      for (const host of hosts) {
        const notice = consume(host, byHostId.get(host.id), now);
        if (notice) notices.push(notice);
      }
      return notices;
    },
    reset(): void {
      seenKeys.clear();
    },
  };
}

const sharedHostFreezeNoticeTracker = createHostFreezeNoticeTracker();

/** Shared renderer-wide deduplicator so sidebar and Settings never double-toast the same stall. */
export function collectPeerHostFreezeNotices(
  hosts: readonly Pick<PeerHostView, "id" | "name">[],
  statuses: readonly PeerHostStatus[],
  now: number = Date.now(),
): PeerHostFreezeNotice[] {
  return sharedHostFreezeNoticeTracker.collect(hosts, statuses, now);
}

/** Failed attempts may have tried any saved route, so mixed routes get route-agnostic help. */
export function peerConnectionRecovery(
  host: PeerHostView,
  failure: PeerHostStatus["failure"],
): string {
  // A failure may come from any saved route, so name one network only when the
  // host has no other kind of route to fall back to.
  const routeKinds = new Set((host.routes ?? []).map((route) => route.kind));
  if (host.activeRouteKind) routeKinds.add(host.activeRouteKind);
  const onlyRouteKind = routeKinds.size === 1 ? [...routeKinds][0] : undefined;
  const routeHelp =
    onlyRouteKind === "tailscale"
      ? "On both computers, open Tailscale and check that they are online in the same tailnet. Check its access rules allow Aiden."
      : onlyRouteKind === "lan"
        ? "Connect both computers to the same network. Check the other computer's firewall and Local Network permission for Aiden."
        : "Check that both computers are awake and connected to the same network or Tailscale.";
  switch (failure) {
    case "dns":
      return `Aiden couldn't resolve the other computer's address. ${routeHelp}`;
    case "refused":
      return `The other computer refused the connection. Open Aiden there and turn on Control this device in ${settingsPathLabel("remoteAccess")}. Check its firewall allows Aiden.`;
    case "timeout":
      return `The other computer didn't respond in time. ${routeHelp}`;
    case "network":
      return `There's no network route to the other computer. ${routeHelp}`;
    case "tls":
      return "The secure connection failed. Check the date and time on both computers, update Aiden, then reconnect.";
    case "invalid_response":
      return "The other computer returned an unreadable response. Update Aiden on both computers, then reconnect.";
    default:
      return `Couldn't reach that computer. ${routeHelp}`;
  }
}

/**
 * How one paired host reads in Connections. The supervisor status wins when
 * main has one; before the first status arrives the registry's coarse state
 * is shown instead.
 */
export function peerHostPresentation(
  host: PeerHostView,
  status: PeerHostStatus | undefined,
  now: number,
): PeerHostPresentation {
  const idle = { canReconnect: false, needsRepair: false };
  if (!host.enabled) return { label: "Off", tone: "gray", ...idle };
  if (status) {
    const state = status.state;
    switch (state.kind) {
      case "disabled":
        return { label: "Off", tone: "gray", ...idle };
      case "connecting":
        return { label: "Connecting", tone: "blue", ...idle };
      case "connected":
        if (status.feed === "unsupported")
          return {
            label: "Access unavailable",
            tone: "warning",
            detail:
              "Connected, but chat synchronization isn't available. Check access and app versions on the other computer.",
            ...idle,
          };
        if (status.feed !== "live" || status.stale)
          return { label: "Syncing chats", tone: "blue", ...idle };
        {
          const freeze = peerHostFreezeNotice(host, status.lastEventLoopStall, now);
          if (freeze) {
            return { label: "Ready", tone: "green", detail: freeze.description, ...idle };
          }
        }
        return { label: "Ready", tone: "green", ...idle };
      case "backoff": {
        const freeze =
          status.failure === "timeout"
            ? peerHostFreezeNotice(host, status.lastEventLoopStall, now)
            : null;
        return {
          label: "Reconnecting",
          tone: "warning",
          detail: `${freeze ? freeze.description : peerConnectionRecovery(host, status.failure)} Trying again in ${seconds(state.retryAt - now)}.`,
          canReconnect: true,
          needsRepair: false,
        };
      }
      case "blocked":
        if (state.reason === "auth")
          return {
            label: "Re-pair needed",
            tone: "red",
            detail: "Its access for this device was removed. Pair again to keep controlling it.",
            canReconnect: false,
            needsRepair: true,
          };
        if (state.reason === "identity_changed")
          return {
            label: "Identity changed",
            tone: "red",
            detail:
              "It no longer proves the identity saved when you paired. Re-pair only if you expected this.",
            canReconnect: false,
            needsRepair: true,
          };
        return {
          label: "Update needed",
          tone: "warning",
          detail:
            "The two devices run incompatible versions of Aiden. Update both, then reconnect.",
          canReconnect: true,
          needsRepair: false,
        };
    }
  }
  switch (host.state) {
    case "connected":
      return { label: "Connected", tone: "green", ...idle };
    case "connecting":
      return { label: "Connecting", tone: "blue", ...idle };
    case "unavailable":
      return { label: "Unavailable", tone: "warning", canReconnect: true, needsRepair: false };
    case "disabled":
      return { label: "Off", tone: "gray", ...idle };
    default:
      return { label: "Not connected", tone: "gray", canReconnect: true, needsRepair: false };
  }
}

/**
 * Apply status broadcasts by host. A status older than the one already held
 * (a lower generation) never replaces it, whatever order they arrive in.
 */
export function mergePeerHostStatus(
  current: readonly PeerHostStatus[] | undefined,
  incoming: PeerHostStatus,
): PeerHostStatus[] {
  const list = current ?? [];
  const index = list.findIndex((status) => status.hostId === incoming.hostId);
  if (index === -1) return [...list, incoming];
  if (list[index]!.generation > incoming.generation) return [...list];
  const next = [...list];
  next[index] = incoming;
  return next;
}

export interface PeerPairingOutcomeCopy {
  title: string;
  message: string;
}

function wait(secondsLeft: number): string {
  if (secondsLeft < 60) return secondsLeft === 1 ? "1 second" : `${secondsLeft} seconds`;
  const minutes = Math.ceil(secondsLeft / 60);
  return minutes === 1 ? "1 minute" : `${minutes} minutes`;
}

/**
 * What to tell the person when pairing ends without a host. A cancelled
 * attempt was their own choice and needs no message.
 */
export function peerPairingOutcomeCopy(outcome: PeerPairingFailure): PeerPairingOutcomeCopy | null {
  switch (outcome.status) {
    case "cancelled":
      return null;
    case "denied":
      return { title: "Request declined", message: "The other device declined this request." };
    case "expired":
      return {
        title: "Request expired",
        message: "Nobody answered in time. Send a new request when someone is at the other device.",
      };
    case "rate_limited":
      return {
        title: "Too many attempts",
        message: outcome.retryAfterSeconds
          ? `The other device is pausing new requests. Try again in ${wait(outcome.retryAfterSeconds)}.`
          : "The other device is pausing new requests. Wait a moment and try again.",
      };
    case "closed":
      return {
        title: "Requests are off",
        message: `Turn on Accept connection requests in ${settingsPathLabel("remoteAccess")} on the other device, or use a setup code.`,
      };
    case "unsupported":
      return {
        title: "Update the other device",
        message:
          "It runs an older Aiden without connection requests. Update it, or use a setup code.",
      };
    case "invalid_code":
      return {
        title: "Code not accepted",
        message: "Check the setup code and address shown on the other device, then try again.",
      };
    case "failed":
      return { title: "Couldn't pair", message: outcome.message };
  }
}

export interface PeerDiscoveredRow {
  device: PeerDiscoveredDevice;
  /** Send a connection request the other device approves. */
  connect: boolean;
  /** Pair with a setup code shown on the other device. */
  setupCode: boolean;
  /** A short note shown under the name. */
  note: string;
}

/**
 * The discovered devices the Add device sheet lists, with the actions each
 * allows. When re-pairing, only the host being replaced is listed. Devices
 * already paired are shown but cannot be paired twice.
 */
export function peerDiscoveredRows(
  devices: readonly PeerDiscoveredDevice[],
  replaceHostId?: string,
): PeerDiscoveredRow[] {
  const listed =
    replaceHostId === undefined ? devices : devices.filter((device) => device.id === replaceHostId);
  return listed.map((device) => {
    const route = device.route === "tailscale" ? "Tailscale" : "Same network";
    if (device.paired && device.id !== replaceHostId)
      return { device, connect: false, setupCode: false, note: `${route} · Already paired` };
    return {
      device,
      connect: device.pairingRequests,
      setupCode: true,
      note: device.pairingRequests ? route : `${route} · Requests off, use a setup code`,
    };
  });
}

/** Why a local name cannot be saved, or null when it can. Counts Unicode characters, as main does. */
export function peerLocalNameError(value: string): string | null {
  const trimmed = value.replace(/\s+/gu, " ").trim();
  if (!trimmed) return "Enter a name.";
  if ([...trimmed].length > 80) return "Use up to 80 characters.";
  if (/\p{Cc}/u.test(trimmed)) return "Remove control characters.";
  return null;
}

/** A fresh handle for one pairing attempt; main accepts `[A-Za-z0-9_-]{8,64}`. */
export function mintPeerPairingAttemptId(): string {
  return crypto.randomUUID().replace(/-/gu, "");
}
