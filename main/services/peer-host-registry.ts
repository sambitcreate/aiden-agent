import {
  hostIdentifier,
  LOCAL_HOST_ID,
  MAX_PEER_HOSTS,
  type PeerHostEventLoopStall,
  type PeerHostView,
} from "../../renderer/shared/peer-host.js";
import {
  assertPeerPairingExpiry,
  decryptPeerPairing,
  PEER_MAX_CAPABILITIES,
  peerRecord,
  peerStrings,
  peerDisplayName,
  peerText,
  type PeerPairing,
} from "./peer-pairing.js";
import { reportAnalyticsEvent } from "./analytics/analytics-report.js";
import type https from "node:https";
import { isIPv4 } from "node:net";
import {
  createPeerBootstrapTransport,
  type PeerBootstrapFactory,
} from "./peer-bootstrap-transport.js";
import {
  peerPairingFailure,
  PeerPairingOutcomeError,
  requestPeerPairing,
} from "./peer-pairing-client.js";
import { PeerLanAddresses, peerLanAddresses } from "./peer-lan-addresses.js";
import { PeerRoutePolicy } from "./peer-route-policy.js";
import { parsePeerRoutes, peerRoute, type PeerRoute } from "./peer-routes.js";
import {
  createPeerAgent,
  PeerTransport,
  PeerTransportError,
  validatePeerTrust,
  type PeerBinary,
  type PeerJsonResponse,
  type PeerRequest,
  type PeerStreamEnd,
  type PeerTrust,
} from "./peer-transport.js";
import { PeerGetEtagCache } from "./peer-get-etag-cache.js";
import {
  AIDEN_REMOTE_BOT_ACTIVITY_FEATURE,
  AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE,
  AIDEN_REMOTE_CHAT_AGENTS_FEATURE,
  AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE,
  AIDEN_REMOTE_CHAT_SKILLS_FEATURE,
  AIDEN_REMOTE_CHAT_TASKS_FEATURE,
  parseAidenRemoteEventLoopStall,
  AIDEN_REMOTE_HOST_EVENTS_FEATURE,
  AIDEN_REMOTE_RUN_CONTROL_FEATURE,
  AIDEN_REMOTE_RUN_STREAMS_FEATURE,
} from "./aiden-remote-protocol.js";

/** The IPv4 literal an endpoint names, if it names one. */
function endpointIPv4(endpoint: string): string | undefined {
  const { hostname } = new URL(endpoint);
  return isIPv4(hostname) ? hostname : undefined;
}

/** True for a host's canonical LAN endpoint, a `.local` name. */
function isLocalEndpoint(endpoint: string): boolean {
  return /\.local\.?$/iu.test(new URL(endpoint).hostname);
}

/**
 * Saved private-CA `.local` LAN routes resolve over multicast DNS, where a
 * colliding responder or stale address can fail TLS without proving the
 * paired installation changed.
 */
export function isRetryablePeerLanTrust(trust: PeerTrust): boolean {
  return isLocalEndpoint(trust.endpoint) && Boolean(trust.caCertificateDerBase64);
}

function isRetryableLanTlsIdentityError(
  error: unknown,
  trust: PeerTrust,
): error is PeerTransportError {
  return (
    error instanceof PeerTransportError &&
    error.code === "identity_changed" &&
    error.identitySource === "tls" &&
    isRetryablePeerLanTrust(trust)
  );
}

function routeHost(host: StoredPeerHost, route: PeerRoute): StoredPeerHost {
  return {
    ...host,
    endpoint: route.endpoint,
    serverSpkiSha256: route.serverSpkiSha256,
    caCertificateDerBase64: route.caCertificateDerBase64,
  };
}

/**
 * A saved name: the host's own name or one chosen locally. Both are bounded
 * to 80 Unicode characters; a local name may keep format characters such as
 * the joiners inside an emoji.
 */
function storedPeerName(value: unknown): string {
  if (typeof value !== "string" || !value.length || [...value].length > 80 || /\p{Cc}/u.test(value))
    throw new Error("Invalid peer text.");
  return value;
}

export interface StoredPeerHost extends PeerTrust {
  id: string;
  name: string;
  deviceId: string;
  credential: string;
  enabled: boolean;
  capabilities: string[];
  features: string[];
  routes?: PeerRoute[];
  suppressedRoutes?: string[];
}

export interface PeerHostStorage {
  load(): Promise<StoredPeerHost[]>;
  save(hosts: StoredPeerHost[], isCurrent?: () => boolean): Promise<void>;
  /** Rejects when `save` cannot persist right now, so pairing fails before any exchange. */
  assertWritable?(): Promise<void>;
}

export interface PeerClient {
  json(input: PeerRequest): Promise<unknown>;
  /** Optional metadata-bearing JSON call used for conditional GET ETag caching. */
  jsonResponse?(input: PeerRequest): Promise<PeerJsonResponse>;
  /** Resolves when the stream ends cleanly; `void` means the server ended it (`eof`). */
  events(input: PeerRequest, onFrame: (frame: string) => void): Promise<PeerStreamEnd | void>;
  binary?(input: PeerRequest): Promise<PeerBinary>;
}

/**
 * Grants a desktop controller asks for after pairing, each gated by the
 * feature that proves the host serves it. Bot authority (`bot:read`,
 * `bot:write`) stays pairing-bound (contract revision 19) and is never
 * negotiated; `bot:activity` is an opt-in that only adds the session's
 * activity and queued frames to what this Mac is sent.
 *
 * `bot:handoffs` (contract revision 37) is an opt-in too: the session's
 * hand-off card, the person's pause, and the routes that answer and lift them.
 * It has no feature token of its own, so it is asked for only when the host
 * lists it in `serverCapabilities`. When the host advertises
 * `serverCapabilities`, every missing wanted grant is confirmed known and sent
 * in one batched `POST /device/capabilities` (chunked to stay within the host's
 * 1,024-byte body cap), falling back to the legacy `batch` plus per-grant
 * `"own_call"` sequence only if the host refuses the combined batch: a host
 * that rejects one name refuses the whole request.
 * `bot:handoff-notes` (revision 40), asked for the same way, also tells this
 * Mac when a hand-off card takes no note, and `bot:handoff-on-mac` (revision
 * 43) when a step is on the Bot's own screen there. `bot:images` (revision 45)
 * sends a Bot's shared images as entries whose bytes this Mac reads on demand,
 * instead of the line that tells the person to open the chat on the host.
 * `bot:cards` (revision 27), `bot:access-requests` (revision 55) and
 * `bot:plans` (revision 56) send the routine suggestions and memory lines,
 * folder access cards and plans this Mac answers, instead of the host's
 * "open it on that Mac" notice.
 */
const NEGOTIATED_GRANTS: ReadonlyArray<
  readonly [grant: string, feature: string | null, call?: "own_call"]
> = [
  ["tasks:read", AIDEN_REMOTE_CHAT_TASKS_FEATURE],
  ["agents:read", AIDEN_REMOTE_CHAT_AGENTS_FEATURE],
  ["questions:respond", AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE],
  ["skills:invoke", AIDEN_REMOTE_CHAT_SKILLS_FEATURE],
  ["host:events", AIDEN_REMOTE_HOST_EVENTS_FEATURE],
  ["runs:observe", AIDEN_REMOTE_RUN_STREAMS_FEATURE],
  ["runs:control", AIDEN_REMOTE_RUN_CONTROL_FEATURE],
  ["bot:activity", AIDEN_REMOTE_BOT_ACTIVITY_FEATURE],
  ["bot:handoffs", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  ["bot:handoff-notes", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  ["bot:handoff-on-mac", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  ["bot:images", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  // The cards the Bot waits on or offers, answered here as on its own Mac.
  ["bot:cards", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  ["bot:access-requests", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  ["bot:plans", AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE, "own_call"],
  // Revision 50: no feature token; the host's own list is the whole signal.
  ["attachments:raw", null, "own_call"],
];

/** Matches mobile clients' body budget under the host's 1,024-byte `POST /device/capabilities` cap. */
const MAX_NEGOTIATION_BATCH_BYTES = 960;

/** Split capability grants into `{ accepts }` payloads that stay within the host's JSON body limit. */
function chunkCapabilityBatch(grants: readonly string[]): string[][] {
  if (grants.length === 0) return [];
  const chunks: string[][] = [];
  let current: string[] = [];
  for (const grant of grants) {
    const candidate = [...current, grant];
    if (
      current.length > 0 &&
      Buffer.byteLength(JSON.stringify({ accepts: candidate }), "utf8") >
        MAX_NEGOTIATION_BATCH_BYTES
    ) {
      chunks.push(current);
      current = [grant];
    } else {
      current = candidate;
    }
  }
  if (current.length > 0) chunks.push(current);
  return chunks;
}

/** Unary requests and streams (feed plus live runs) have separate budgets. */
/**
 * The most `/server.features` tokens this client accepts. Hosts send at most
 * `AIDEN_REMOTE_MAX_SERVER_FEATURES` (32); the headroom keeps a host that
 * announces a few more from making this Mac refuse the whole connection.
 */
export const PEER_MAX_SERVER_FEATURES = 64;
export { PEER_MAX_CAPABILITIES };
export const PEER_UNARY_PER_HOST = 8;
export const PEER_UNARY_TOTAL = 32;
export const PEER_STREAMS_PER_HOST = 17;
export const PEER_STREAMS_TOTAL = 64;

export type PeerRequestPartition = "unary" | "stream";

/** A discovered installation the user chose to send a connection request to. */
export interface PeerPairingTarget {
  instanceId: string;
  endpoint: string;
  /** Tailscale names are checked against system roots; LAN rests on the match code. */
  route: "tailscale" | "lan";
}

export interface PeerPairingOptions {
  /** Re-pair this saved host in place, keeping its local name. */
  replaceHostId?: string;
}

const REPIN_TIMEOUT_MS = 10_000;
/** Overall head-start budget for LAN routes before a responding Tailscale route wins. */
const ROUTE_CHECK_HEAD_START_MS = 500;
/** Remaining LAN patience cap once a lower-priority Tailscale route answers. */
const NEARBY_ROUTE_GRACE_MS = 100;

interface ParsedServerVerification {
  server: Record<string, unknown>;
  capabilities: string[];
  features: string[];
  advertised: string[] | undefined;
}

function parseServerVerification(rawServer: unknown, hostId: string): ParsedServerVerification {
  let server: Record<string, unknown>;
  try {
    server = peerRecord(rawServer);
  } catch {
    throw new PeerTransportError("invalid_response");
  }
  if (server.protocolVersion !== 1) throw new PeerTransportError("unsupported_protocol");
  if (server.instanceId !== hostId) {
    // The pinned key answered as another installation: never re-pin or retry this.
    throw new PeerTransportError("identity_changed", undefined, undefined, undefined, {
      identitySource: "instance",
      retryableIdentity: false,
    });
  }
  try {
    const capabilities = peerStrings(server.capabilities, PEER_MAX_CAPABILITIES);
    const features = peerStrings(server.features ?? [], PEER_MAX_SERVER_FEATURES);
    const advertised = Array.isArray(server.serverCapabilities)
      ? peerStrings(server.serverCapabilities, PEER_MAX_CAPABILITIES)
      : undefined;
    return { server, capabilities, features, advertised };
  } catch {
    throw new PeerTransportError("invalid_response");
  }
}

function isTerminalRouteError(error: unknown, route: PeerRoute): boolean {
  if (!(error instanceof PeerTransportError)) return false;
  const terminalIdentity =
    error.code === "identity_changed" &&
    (error.identitySource === "instance" ||
      (route.origin === "paired" && !route.addresses?.length && error.retryableIdentity !== true));
  return (
    error.code === "authentication_required" ||
    error.code === "unsupported_protocol" ||
    terminalIdentity
  );
}

function isAnsweredClientError(error: unknown): boolean {
  return (
    error instanceof PeerTransportError &&
    error.code === "request_failed" &&
    error.status !== undefined &&
    error.status >= 400 &&
    error.status < 500
  );
}

function failed(message: string): PeerPairingOutcomeError {
  return new PeerPairingOutcomeError({ status: "failed", message });
}

function sameStrings(left: readonly string[], right: readonly string[]): boolean {
  return (
    left.length === right.length && [...left].sort().join("\n") === [...right].sort().join("\n")
  );
}

export function parseStoredPeerHosts(value: unknown): StoredPeerHost[] {
  if (!Array.isArray(value) || value.length > MAX_PEER_HOSTS)
    throw new Error("Invalid paired-host registry.");
  const ids = new Set<string>();
  return value.map((item) => {
    const record = peerRecord(item);
    const id = hostIdentifier(record.id);
    if (ids.has(id) || id === LOCAL_HOST_ID || typeof record.enabled !== "boolean")
      throw new Error("Invalid paired-host identity.");
    ids.add(id);
    const credential = peerText(record.credential, 43);
    if (!/^[A-Za-z0-9_-]{43}$/u.test(credential))
      throw new Error("Invalid paired-host credential.");
    return {
      ...validatePeerTrust({
        endpoint: peerText(record.endpoint, 2048),
        serverSpkiSha256: peerText(record.serverSpkiSha256, 51),
        ...(record.caCertificateDerBase64 === undefined
          ? {}
          : {
              caCertificateDerBase64: peerText(record.caCertificateDerBase64, 8192),
            }),
      }),
      id,
      credential,
      enabled: record.enabled,
      name: storedPeerName(record.name),
      deviceId: hostIdentifier(record.deviceId),
      capabilities: peerStrings(record.capabilities, PEER_MAX_CAPABILITIES),
      features: peerStrings(record.features, PEER_MAX_SERVER_FEATURES),
      ...(record.routes === undefined ? {} : { routes: parsePeerRoutes(record.routes) }),
      ...(record.suppressedRoutes === undefined
        ? {}
        : { suppressedRoutes: peerStrings(record.suppressedRoutes, 2) }),
    };
  });
}

interface Admitted {
  host: StoredPeerHost;
  epoch: number;
  controller: AbortController;
  pool: Map<string, Set<AbortController>>;
}

/** No mutable global target: each request captures one authenticated installation. */
export class PeerHostRegistry {
  private hosts: StoredPeerHost[] | undefined;
  private tail: Promise<unknown> = Promise.resolve();
  private active = new Map<string, Set<AbortController>>();
  private streams = new Map<string, Set<AbortController>>();
  private agents = new Map<string, https.Agent>();
  private negotiated = new Set<string>();
  private negotiating = new Map<string, symbol>();
  private listeners = new Set<() => void>();
  private stateOverride: ((id: string) => PeerHostView["state"] | undefined) | undefined;
  private states = new Map<string, PeerHostView["state"]>();
  private lastEventLoopStalls = new Map<string, PeerHostEventLoopStall>();
  private activeRoutes = new Map<string, PeerRoute>();
  /**
   * Shared route policy state. `PeerHostManager` reads this instance for
   * schedule delays and wake resets; this registry is the sole writer for
   * probe/connect outcomes so failures are counted once and re-pair clears it.
   */
  readonly routePolicy = new PeerRoutePolicy();
  private epochs = new Map<string, number>();
  private verified = new Set<string>();
  private pairings = new Map<string, AbortController>();
  private repins = new Map<string, Promise<StoredPeerHost | null>>();
  private readonly getCache = new PeerGetEtagCache();
  private closed = false;
  private queued = 0;
  constructor(
    private readonly options: {
      storage: PeerHostStorage;
      localInstanceId(): Promise<string>;
      clientVersion: string;
      deviceName: string;
      platform: "mac" | "linux";
      now?(): number;
      client?(trust: PeerTrust): PeerClient;
      /** Unauthenticated sessions for pairing routes and Tailscale re-pins. */
      bootstrap?: PeerBootstrapFactory;
      /** Bonjour addresses for `.local` endpoints. Defaults to the process-wide book. */
      lanAddresses?: PeerLanAddresses;
      changed?(): void;
      /** A Tailscale host's renewed key was confirmed and saved. */
      repinned?(): void;
    },
  ) {}

  private bootstrap(...args: Parameters<PeerBootstrapFactory>): ReturnType<PeerBootstrapFactory> {
    return (this.options.bootstrap ?? createPeerBootstrapTransport)(...args);
  }

  private locked<T>(work: () => Promise<T>): Promise<T> {
    if (this.closed) return Promise.reject(new Error("Device connections are closed."));
    if (this.queued >= 64) return Promise.reject(new Error("Too many pending device operations."));
    this.queued++;
    const run = this.tail
      .then(() => {
        if (this.closed) throw new Error("Device connections are closed.");
        return work();
      })
      .finally(() => {
        this.queued--;
      });
    this.tail = run.catch(() => undefined);
    return run;
  }
  private async load(): Promise<StoredPeerHost[]> {
    if (!this.hosts) this.hosts = parseStoredPeerHosts(await this.options.storage.load());
    return this.hosts;
  }
  private get lanAddresses(): PeerLanAddresses {
    return this.options.lanAddresses ?? peerLanAddresses;
  }
  /**
   * `instanceId` names the installation behind `trust`; it defaults to
   * `hostId`. A `.local` endpoint can then fall back to the address Bonjour
   * gave for that installation.
   */
  private client(trust: PeerTrust, hostId?: string, instanceId = hostId): PeerClient {
    const injected = this.options.client?.(trust);
    if (injected) return injected;
    const lookup =
      instanceId !== undefined && isLocalEndpoint(trust.endpoint)
        ? { lookup: this.lanAddresses.lookupFor(instanceId) }
        : {};
    // Pairing runs before a host exists and keeps a single-use connection.
    if (hostId === undefined) return new PeerTransport(trust, lookup);
    // A request admitted before a re-pin must not pool a socket on the old key.
    const stored = this.hosts?.find((host) => host.id === hostId);
    const liveTrust =
      stored &&
      [stored, ...(stored.routes ?? [])].find((route) => route.endpoint === trust.endpoint);
    if (
      liveTrust &&
      (liveTrust.serverSpkiSha256 !== trust.serverSpkiSha256 ||
        liveTrust.caCertificateDerBase64 !== trust.caCertificateDerBase64)
    )
      return new PeerTransport(trust, lookup);
    const poolId = `${hostId}:${trust.endpoint}:${trust.serverSpkiSha256}:${trust.caCertificateDerBase64 ?? "system"}`;
    let agent = this.agents.get(poolId);
    if (!agent) {
      agent = createPeerAgent(trust);
      this.agents.set(poolId, agent);
    }
    return new PeerTransport(trust, { agent, ...lookup });
  }

  /**
   * Discovery reached a paired LAN host at an IPv4 address and saw `spki`
   * there. Keep the address for its `.local` endpoint only when that is the
   * key this host is pinned to, so an impostor cannot redirect it.
   */
  async rememberLanAddress(id: string, address: string, spki: string | undefined): Promise<void> {
    if (spki === undefined || !isIPv4(address)) return;
    const host = (await this.load()).find((entry) => entry.id === id);
    if (!host || host.serverSpkiSha256 !== spki || !isLocalEndpoint(host.endpoint)) return;
    this.lanAddresses.remember(id, address);
  }
  private invalidate(id: string): void {
    this.clearVerification(id);
    this.getCache.clearHost(id);
    this.negotiated.delete(id);
    this.negotiating.delete(id);
    this.epochs.set(id, (this.epochs.get(id) ?? 0) + 1);
    for (const controller of this.active.get(id) ?? []) controller.abort();
    for (const controller of this.streams.get(id) ?? []) controller.abort();
    this.active.delete(id);
    this.streams.delete(id);
    for (const [key, agent] of this.agents)
      if (key.startsWith(`${id}:`)) {
        agent.destroy();
        this.agents.delete(key);
      }
    this.activeRoutes.delete(id);
    this.routePolicy.clear(id);
  }
  private clearVerification(id: string): void {
    for (const key of this.verified) if (key.startsWith(`${id}:`)) this.verified.delete(key);
    this.getCache.clearHost(id);
  }

  private routes(host: StoredPeerHost): PeerRoute[] {
    const advertised = host.routes?.find((route) => route.endpoint === host.endpoint);
    const paired = {
      ...peerRoute(host, "paired"),
      ...(advertised?.addresses ? { addresses: advertised.addresses } : {}),
    };
    const learned = (host.routes ?? []).filter(
      (route) => route.id !== paired.id && !host.suppressedRoutes?.includes(route.id),
    );
    return [paired, ...learned].sort((a, b) => Number(a.kind !== "lan") - Number(b.kind !== "lan"));
  }

  private async learnRoutes(
    id: string,
    routes: PeerRoute[],
    current: () => boolean,
  ): Promise<void> {
    await this.locked(async () => {
      if (!current()) return;
      const hosts = await this.load();
      const host = hosts.find((entry) => entry.id === id);
      if (!host) return;
      // Advertisements are currently available observations, not a complete
      // inventory. An optional lookup can be cold or fail while this route is
      // still useful. New observations replace trust for that endpoint; explicit
      // user suppression remains authoritative and the stored slots stay bounded.
      const observed = new Set(routes.map((route) => route.id));
      const merged = [
        ...routes,
        ...(host.routes ?? []).filter((route) => !observed.has(route.id)),
      ].slice(0, 2);
      if (JSON.stringify(host.routes) === JSON.stringify(merged)) return;
      const next = hosts.map((entry) => (entry.id === id ? { ...entry, routes: merged } : entry));
      await this.options.storage.save(next, current);
      this.hosts = next;
      this.notify();
    });
  }

  /** Main-only binding for encrypted pending delivery records. */
  async credentialIdentity(id: string): Promise<string | null> {
    return (await this.load()).find((host) => host.id === id)?.deviceId ?? null;
  }

  async removeRoute(id: string, routeId: string): Promise<void> {
    await this.locked(async () => {
      const hosts = await this.load();
      const host = hosts.find((entry) => entry.id === id);
      if (
        !host ||
        !this.routes(host).some((route) => route.id === routeId && route.origin === "learned")
      )
        throw new Error("Only a learned route can be removed.");
      const suppressedRoutes = [...new Set([...(host.suppressedRoutes ?? []), routeId])].slice(-2);
      const next = hosts.map((entry) => (entry.id === id ? { ...entry, suppressedRoutes } : entry));
      await this.options.storage.save(next);
      this.hosts = next;
      if (this.activeRoutes.get(id)?.id === routeId) this.invalidate(id);
      this.notify();
    });
  }

  async restoreRoutes(id: string): Promise<void> {
    await this.locked(async () => {
      const hosts = await this.load();
      if (!hosts.some((entry) => entry.id === id)) throw new Error("Unknown paired device.");
      const next = hosts.map((entry) =>
        entry.id === id ? { ...entry, suppressedRoutes: [] } : entry,
      );
      await this.options.storage.save(next);
      this.hosts = next;
      this.notify();
    });
  }
  private notify(): void {
    this.options.changed?.();
    for (const listener of [...this.listeners]) {
      try {
        listener();
      } catch {
        // One observer must not break host bookkeeping.
      }
    }
  }
  /** Observe pairing, enablement, removal and refreshed grants. */
  onChanged(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  /** Once a supervisor is attached, it owns each enabled host's coarse state. */
  attachConnectionState(state: (id: string) => PeerHostView["state"] | undefined): void {
    this.stateOverride = state;
  }

  /** Latest noticeable host-freeze summary observed during capability negotiation, if any. */
  lastEventLoopStall(id: string): PeerHostEventLoopStall | undefined {
    const stall = this.lastEventLoopStalls.get(id);
    return stall ? { ...stall } : undefined;
  }

  private async verify(
    host: StoredPeerHost,
    client: PeerClient,
    signal: AbortSignal,
    current: () => boolean,
  ): Promise<void> {
    const verificationKey = `${host.id}:${host.endpoint}:${host.serverSpkiSha256}:${host.caCertificateDerBase64 ?? "system"}`;
    if (this.verified.has(verificationKey)) return;
    // Only completed verification is shared. Concurrent callers retain independent cancellation.
    const rawServer = await client.json({
      path: "/server",
      credential: host.credential,
      signal,
      timeoutMs: 5_000,
    });
    if (!current()) throw new Error("Device operation was superseded.");
    const parsed = parseServerVerification(rawServer, host.id);
    await this.completeVerification(host, client, verificationKey, parsed, signal, current);
  }

  private async completeVerification(
    host: StoredPeerHost,
    client: PeerClient,
    verificationKey: string,
    parsed: ParsedServerVerification,
    signal: AbortSignal,
    current: () => boolean,
  ): Promise<void> {
    const { server, capabilities, features, advertised } = parsed;
    await this.refreshGrants(host.id, capabilities, features, current);
    if (features.includes("peer-routes-v1") && server.peerRoutes !== undefined) {
      // Route hints are optional: a malformed one is ignored, never a reason to drop the host.
      let hinted: ReturnType<typeof parsePeerRoutes> | undefined;
      try {
        hinted = parsePeerRoutes(server.peerRoutes);
      } catch {
        hinted = undefined;
      }
      if (hinted) {
        const routes = hinted.map((route) =>
          route.endpoint === host.endpoint
            ? {
                ...route,
                serverSpkiSha256: host.serverSpkiSha256,
                caCertificateDerBase64: host.caCertificateDerBase64,
              }
            : route,
        );
        await this.learnRoutes(host.id, routes, current);
      }
    }
    this.verified.add(verificationKey);
    if (this.negotiated.has(host.id) || this.negotiating.has(host.id)) return;
    const negotiationToken = Symbol();
    this.negotiating.set(host.id, negotiationToken);
    let latestCapabilities = capabilities;
    let completed = true;
    try {
      const wanted = NEGOTIATED_GRANTS.filter(
        ([grant, feature, call]) =>
          !capabilities.includes(grant) &&
          (feature === null || features.includes(feature)) &&
          // A grant asked for alone has no feature token: only the host's own list names it.
          (call === "own_call"
            ? advertised?.includes(grant) === true
            : advertised === undefined || advertised.includes(grant)),
      );
      const batch = wanted.filter(([, , call]) => call === undefined).map(([grant]) => grant);
      const alone = wanted.filter(([, , call]) => call === "own_call").map(([grant]) => [grant]);
      const fallbackGroups = batch.length > 0 ? [batch, ...alone] : alone;

      try {
        if (advertised !== undefined && fallbackGroups.length > 1) {
          // Every wanted grant is already listed in `serverCapabilities`: send them
          // in one batched POST, falling back to `batch` + per-grant `own_call`
          // probing only if the host refuses the combined request.
          const chunks = chunkCapabilityBatch(wanted.map(([grant]) => grant));
          for (const chunk of chunks) {
            if (!current()) return;
            const outcome = await this.requestGrants(host, client, chunk, signal, current);
            if (outcome.capabilities) {
              latestCapabilities = outcome.capabilities;
              continue;
            }
            if (!outcome.answered) {
              completed = false;
              break;
            }
            if (outcome.fallback) {
              const chunkSet = new Set(chunk);
              const chunkFallbacks = fallbackGroups
                .map((group) => group.filter((grant) => chunkSet.has(grant)))
                .filter((group) => group.length > 0);
              if (chunkFallbacks.length === 1 && chunkFallbacks[0]!.length === chunk.length) {
                continue;
              }
              let transportFailed = false;
              for (const accepts of chunkFallbacks) {
                if (!current()) return;
                const retry = await this.requestGrants(host, client, accepts, signal, current);
                if (retry.capabilities) latestCapabilities = retry.capabilities;
                else if (!retry.answered) {
                  transportFailed = true;
                  completed = false;
                  break;
                }
              }
              if (transportFailed) break;
            }
          }
        } else {
          for (const accepts of fallbackGroups) {
            if (!current()) return;
            const outcome = await this.requestGrants(host, client, accepts, signal, current);
            if (outcome.capabilities) latestCapabilities = outcome.capabilities;
            else if (!outcome.answered) {
              completed = false;
              break;
            }
          }
        }
      } catch (error) {
        if (current() && !sameStrings(latestCapabilities, capabilities)) {
          try {
            await this.refreshGrants(host.id, latestCapabilities, features, current);
          } catch {
            // Do not mask the primary verification or authentication failure.
          }
        }
        throw error;
      }
      if (!current()) return;
      await this.refreshGrants(host.id, latestCapabilities, features, current);
      if (completed && current()) this.negotiated.add(host.id);
    } finally {
      if (this.negotiating.get(host.id) === negotiationToken) {
        this.negotiating.delete(host.id);
      }
    }
  }
  /** One `POST /device/capabilities`; the host answers with every grant this Mac now holds. */
  private async requestGrants(
    host: StoredPeerHost,
    client: PeerClient,
    accepts: string[],
    signal: AbortSignal,
    current: () => boolean,
  ): Promise<{ capabilities?: string[]; answered: boolean; fallback: boolean }> {
    try {
      const upgraded = peerRecord(
        await client.json({
          method: "POST",
          path: "/device/capabilities",
          credential: host.credential,
          signal,
          body: { accepts },
        }),
      );
      if (!current()) return { answered: false, fallback: false };
      const stall = parseAidenRemoteEventLoopStall(upgraded.lastEventLoopStall);
      if (stall) this.lastEventLoopStalls.set(host.id, stall);
      else this.lastEventLoopStalls.delete(host.id);
      return {
        capabilities: peerStrings(upgraded.capabilities, PEER_MAX_CAPABILITIES),
        answered: true,
        fallback: false,
      };
    } catch (error) {
      // An older host without the route, or a refusal, leaves the existing grants in place.
      // A lost answer is tried again on the next reconnect.
      const answered =
        error instanceof PeerTransportError &&
        error.code === "request_failed" &&
        (error.status ?? 500) < 500;
      if (!answered) this.negotiated.delete(host.id);
      // A credential the host no longer takes fails the connection like any other call,
      // so the Mac asks to pair again instead of sending on with it.
      if (error instanceof PeerTransportError && error.code === "authentication_required") {
        this.clearVerification(host.id);
        throw error;
      }
      // A combined batch may be rejected as a whole if the host refuses one grant
      // (400 invalid_request, 403 capability_denied, 404 not_found, 413 payload_too_large).
      const fallback =
        answered &&
        (error.status === 400 ||
          error.status === 403 ||
          error.status === 404 ||
          error.status === 413);
      return { answered, fallback };
    }
  }
  /** Persist the grants and features a host reports, so views and gates stay current. */
  private async refreshGrants(
    id: string,
    capabilities: string[],
    features: string[],
    current: () => boolean,
  ): Promise<void> {
    const stored = this.hosts?.find((entry) => entry.id === id);
    if (
      !stored ||
      (sameStrings(stored.capabilities, capabilities) && sameStrings(stored.features, features))
    )
      return;
    await this.locked(async () => {
      if (!current()) return;
      const hosts = await this.load();
      if (!hosts.some((entry) => entry.id === id)) return;
      const next = hosts.map((entry) =>
        entry.id === id ? { ...entry, capabilities, features } : entry,
      );
      await this.options.storage.save(next, current);
      this.hosts = next;
      this.notify();
    });
  }
  private view(host: StoredPeerHost): PeerHostView {
    const active = this.activeRoutes.get(host.id);
    return {
      id: host.id,
      name: host.name,
      enabled: host.enabled,
      state: host.enabled
        ? (this.stateOverride?.(host.id) ?? this.states.get(host.id) ?? "disconnected")
        : "disabled",
      features: [...host.features],
      capabilities: [...host.capabilities],
      routes: this.routes(host).map((route) => ({
        id: route.id,
        kind: route.kind,
        origin: route.origin,
        active: active?.id === route.id,
      })),
      ...(active ? { activeRouteKind: active.kind } : {}),
      hasSuppressedRoutes: Boolean(host.suppressedRoutes?.length),
    };
  }
  list(): Promise<PeerHostView[]> {
    return this.locked(async () => (await this.load()).map((host) => this.view(host)));
  }

  /** Link a pairing to its caller's signal; the registry's close aborts it too. */
  private attempt(signal: AbortSignal | undefined) {
    const controller = new AbortController();
    const abort = () => controller.abort();
    if (signal?.aborted) abort();
    signal?.addEventListener("abort", abort, { once: true });
    const current = () => !this.closed && !controller.signal.aborted;
    return {
      controller,
      current,
      assertCurrent: () => {
        if (!current()) throw new PeerPairingOutcomeError({ status: "cancelled" });
      },
      detach: () => signal?.removeEventListener("abort", abort),
    };
  }

  /** Claim one of the two pairing slots for an installation before any network work. */
  private reserve(
    instanceId: string,
    attempt: ReturnType<PeerHostRegistry["attempt"]>,
    options: PeerPairingOptions,
    expiresAt?: string,
  ): Promise<void> {
    return this.locked(async () => {
      attempt.assertCurrent();
      const hosts = await this.load();
      // A credential the host issues cannot be withdrawn from here, so refuse
      // before the one-time exchange when it could not be saved.
      try {
        await this.options.storage.assertWritable?.();
      } catch {
        throw failed("Unlock secure storage before pairing devices.");
      }
      if (instanceId === (await this.options.localInstanceId()) || instanceId === LOCAL_HOST_ID)
        throw failed("This is the current Aiden installation.");
      attempt.assertCurrent();
      const replacing = options.replaceHostId !== undefined;
      if (replacing && options.replaceHostId !== instanceId)
        throw failed("A different device answered. Pair it as a new device.");
      const saved = hosts.some((host) => host.id === instanceId);
      if (replacing && !saved) throw failed("This device is no longer paired.");
      if ((!replacing && saved) || this.pairings.has(instanceId))
        throw failed("This device is already paired or pairing.");
      if (
        (!replacing && hosts.length + this.pairings.size >= MAX_PEER_HOSTS) ||
        this.pairings.size >= 2
      )
        throw failed("The saved or pairing device limit has been reached.");
      if (expiresAt !== undefined) assertPeerPairingExpiry(expiresAt);
      this.pairings.set(instanceId, attempt.controller);
    });
  }

  /**
   * Confirm a new credential over the pinned transport, then persist it
   * before the host becomes visible. A failed save publishes nothing.
   */
  private async finish(
    input: {
      trust: PeerTrust;
      instanceId: string;
      deviceId: unknown;
      credential: string;
      grants: string[];
    },
    attempt: ReturnType<PeerHostRegistry["attempt"]>,
    options: PeerPairingOptions,
  ): Promise<PeerHostView> {
    const server = peerRecord(
      await this.client(input.trust, undefined, input.instanceId).json({
        path: "/server",
        credential: input.credential,
        signal: attempt.controller.signal,
      }),
    );
    attempt.assertCurrent();
    if (server.instanceId !== input.instanceId || server.protocolVersion !== 1)
      throw failed("The paired server identity changed.");
    const serverGrants = peerStrings(server.capabilities, PEER_MAX_CAPABILITIES);
    const paired = parseStoredPeerHosts([
      {
        id: input.instanceId,
        name: peerDisplayName(server.name),
        deviceId: input.deviceId,
        credential: input.credential,
        enabled: true,
        endpoint: input.trust.endpoint,
        serverSpkiSha256: input.trust.serverSpkiSha256,
        ...(input.trust.caCertificateDerBase64
          ? { caCertificateDerBase64: input.trust.caCertificateDerBase64 }
          : {}),
        capabilities: input.grants.filter((grant) => serverGrants.includes(grant)),
        features: peerStrings(server.features ?? [], PEER_MAX_SERVER_FEATURES),
      },
    ])[0]!;
    return this.locked(async () => {
      attempt.assertCurrent();
      const hosts = await this.load();
      const previous = hosts.find((entry) => entry.id === paired.id);
      let host = paired;
      let next: StoredPeerHost[];
      if (options.replaceHostId !== undefined) {
        if (!previous) throw failed("Paired devices changed during pairing.");
        host = { ...paired, name: previous.name };
        next = hosts.map((entry) => (entry.id === host.id ? host : entry));
      } else {
        if (previous || hosts.length >= MAX_PEER_HOSTS)
          throw failed("Paired devices changed during pairing.");
        next = [...hosts, host];
      }
      await this.options.storage.save(next, attempt.current);
      this.hosts = next;
      // Connections still holding the replaced credential or pin are retired.
      if (previous) this.invalidate(host.id);
      this.states.set(host.id, "connected");
      this.notify();
      return this.view(host);
    });
  }

  /** Pair from a pairing link or a decrypted setup code. */
  async pair(
    pairing: PeerPairing,
    signal?: AbortSignal,
    options: PeerPairingOptions = {},
  ): Promise<PeerHostView> {
    const host = await this.exchangePairing(pairing, signal, options);
    reportAnalyticsEvent("peer_mac_paired", { method: "link" });
    return host;
  }

  private async exchangePairing(
    pairing: PeerPairing,
    signal: AbortSignal | undefined,
    options: PeerPairingOptions,
  ): Promise<PeerHostView> {
    const attempt = this.attempt(signal);
    let reserved = false;
    try {
      await this.reserve(pairing.instanceId, attempt, options, pairing.expiresAt);
      reserved = true;
      const exchange = peerRecord(
        await this.client(pairing, undefined, pairing.instanceId).json({
          method: "POST",
          path: "/pairing/exchange",
          signal: attempt.controller.signal,
          body: {
            secret: pairing.secret,
            deviceName: this.options.deviceName,
            deviceType: this.options.platform,
            clientVersion: this.options.clientVersion,
            acceptsDisplayName: true,
            // Desktop controllers opt into Bot and progress grants, which carry the
            // revision 19 host feed, run-stream and run-control capabilities.
            acceptsBotCapabilities: true,
            acceptsProgressCapabilities: true,
          },
        }),
      );
      attempt.assertCurrent();
      if (
        exchange.protocolVersion !== 1 ||
        exchange.instanceId !== pairing.instanceId ||
        exchange.endpoint !== pairing.endpoint ||
        exchange.serverSpkiSha256 !== pairing.serverSpkiSha256
      )
        throw failed("The pairing identity did not match.");
      return await this.finish(
        {
          trust: pairing,
          instanceId: pairing.instanceId,
          deviceId: exchange.deviceId,
          credential: peerText(exchange.credential, 43),
          grants: peerStrings(exchange.capabilities, PEER_MAX_CAPABILITIES),
        },
        attempt,
        options,
      );
    } finally {
      attempt.detach();
      if (reserved) this.pairings.delete(pairing.instanceId);
    }
  }

  /**
   * Send a connection request to a discovered desktop and wait for the
   * person there to allow it. `onMatchCode` fires once both screens can show
   * the same code. Every ending other than a paired host throws
   * `PeerPairingOutcomeError`.
   */
  async pairWithRequest(
    target: PeerPairingTarget,
    onMatchCode: (code: string, expiresAt: string) => void,
    signal?: AbortSignal,
    options: PeerPairingOptions = {},
  ): Promise<PeerHostView> {
    const attempt = this.attempt(signal);
    let reserved = false;
    try {
      const instanceId = hostIdentifier(target.instanceId);
      await this.reserve(instanceId, attempt, options);
      reserved = true;
      const host = await requestPeerPairing({
        session: this.bootstrap({
          endpoint: target.endpoint,
          mode: target.route === "tailscale" ? "webpki" : "unverified",
        }),
        instanceId,
        ...(target.route === "tailscale" ? { endpoint: target.endpoint } : {}),
        deviceName: this.options.deviceName,
        deviceType: this.options.platform,
        clientVersion: this.options.clientVersion,
        signal: attempt.controller.signal,
        onMatchCode,
        // The request is withdrawn (revoking the credential) unless this
        // confirms and saves the host.
        install: async (grant) => {
          attempt.assertCurrent();
          // The match code covered the key seen at this address, and TLS checks
          // the sealed `.local` name against it, so the address may stand in for
          // a name this device cannot resolve.
          const address = target.route === "lan" ? endpointIPv4(target.endpoint) : undefined;
          if (address) this.lanAddresses.remember(instanceId, address);
          return await this.finish(
            {
              trust: {
                endpoint: grant.endpoint,
                serverSpkiSha256: grant.serverSpkiSha256,
                ...(grant.caCertificateDerBase64
                  ? { caCertificateDerBase64: grant.caCertificateDerBase64 }
                  : {}),
              },
              instanceId: grant.instanceId,
              deviceId: grant.deviceId,
              credential: grant.credential,
              grants: grant.capabilities,
            },
            attempt,
            options,
          );
        },
      });
      reportAnalyticsEvent("peer_mac_paired", { method: "discovery" });
      return host;
    } catch (error) {
      if (!attempt.current()) throw new PeerPairingOutcomeError({ status: "cancelled" });
      throw error instanceof PeerPairingOutcomeError
        ? error
        : new PeerPairingOutcomeError(peerPairingFailure(error));
    } finally {
      attempt.detach();
      if (reserved) this.pairings.delete(target.instanceId);
    }
  }

  /**
   * Fetch the sealed setup payload from an address and open it with the code
   * shown on the other device. The code authenticates the whole trust
   * payload, so the first connection is not verified.
   */
  async pairWithSetupCode(
    input: {
      endpoint: string;
      code: string;
      /** Set for a discovered device: the payload must name this installation. */
      instanceId?: string;
    },
    signal?: AbortSignal,
    options: PeerPairingOptions = {},
  ): Promise<PeerHostView> {
    try {
      let envelope: unknown;
      try {
        envelope = await this.bootstrap({
          endpoint: input.endpoint,
          mode: "unverified",
        }).json({
          method: "POST",
          path: "/pairing/manual-bootstrap",
          body: {},
          ...(signal ? { signal } : {}),
        });
      } catch (error) {
        if (error instanceof PeerTransportError && error.status === 404)
          throw new PeerPairingOutcomeError({ status: "unsupported" });
        throw error;
      }
      let pairing: PeerPairing;
      try {
        pairing = decryptPeerPairing(
          envelope,
          input.code,
          input.instanceId === undefined ? input.endpoint : { instanceId: input.instanceId },
        );
      } catch {
        throw new PeerPairingOutcomeError({ status: "invalid_code" });
      }
      // A discovered device may be reachable only at the address it was
      // found at. The exchange still verifies the sealed name, CA and key.
      const address = input.instanceId === undefined ? undefined : endpointIPv4(input.endpoint);
      if (address) this.lanAddresses.remember(pairing.instanceId, address);
      const host = await this.exchangePairing(pairing, signal, options);
      reportAnalyticsEvent("peer_mac_paired", { method: "code" });
      return host;
    } catch (error) {
      if (signal?.aborted || this.closed)
        throw new PeerPairingOutcomeError({ status: "cancelled" });
      throw error instanceof PeerPairingOutcomeError
        ? error
        : new PeerPairingOutcomeError(peerPairingFailure(error));
    }
  }

  /** Rename a paired host on this device only. */
  rename(id: string, name: string): Promise<PeerHostView> {
    const trimmed = name.replace(/\s+/gu, " ").trim();
    if (!trimmed || [...trimmed].length > 80 || /\p{Cc}/u.test(trimmed))
      return Promise.reject(new Error("Enter a name of up to 80 characters."));
    return this.locked(async () => {
      const hosts = await this.load();
      const found = hosts.find((host) => host.id === id);
      if (!found) throw new Error("Unknown paired device.");
      const renamed = { ...found, name: trimmed };
      const next = hosts.map((host) => (host.id === id ? renamed : host));
      await this.options.storage.save(next);
      this.hosts = next;
      this.notify();
      return this.view(renamed);
    });
  }

  setEnabled(id: string, enabled: boolean): Promise<void> {
    return this.locked(async () => {
      const hosts = await this.load();
      if (!hosts.some((host) => host.id === id)) throw new Error("Unknown paired device.");
      const next = hosts.map((host) => (host.id === id ? { ...host, enabled } : host));
      await this.options.storage.save(next);
      this.hosts = next;
      this.invalidate(id);
      this.states.set(id, "disconnected");
      this.notify();
    });
  }
  remove(id: string): Promise<void> {
    return this.locked(async () => {
      const next = (await this.load()).filter((host) => host.id !== id);
      await this.options.storage.save(next);
      this.hosts = next;
      this.invalidate(id);
      this.states.delete(id);
      this.lastEventLoopStalls.delete(id);
      this.epochs.delete(id);
      this.notify();
    });
  }

  /**
   * Verify one enabled host now: identity, protocol, refreshed grants and one
   * negotiation attempt per session. This is the supervisor's connect step.
   */
  async connect(id: string, signal?: AbortSignal): Promise<PeerHostView> {
    const stored = (await this.load()).find((entry) => entry.id === id);
    if (!stored?.enabled) throw new Error("This device is disabled or unavailable.");
    const candidates = this.routes(stored);
    if (candidates.length <= 1) {
      return this.connectSequential(id, candidates, signal);
    }
    return this.connectConcurrent(id, candidates, signal);
  }

  private async cleanupStaleLanAddresses(
    id: string,
    deviceId: string,
    route: PeerRoute,
    error: unknown,
  ): Promise<void> {
    if (
      error instanceof PeerTransportError &&
      error.code === "identity_changed" &&
      error.identitySource !== "instance" &&
      route.kind === "lan" &&
      (route.origin === "learned" || route.addresses?.length)
    ) {
      this.lanAddresses.forget(id);
      await this.locked(async () => {
        const hosts = await this.load();
        const next = hosts.map((host) =>
          host.id === id && host.deviceId === deviceId
            ? {
                ...host,
                routes: host.routes?.map((candidate) =>
                  candidate.id === route.id ? { ...candidate, addresses: [] } : candidate,
                ),
              }
            : host,
        );
        await this.options.storage.save(next);
        this.hosts = next;
      });
    }
  }

  private finalizeConnectedRoute(id: string, route: PeerRoute): PeerHostView {
    const latest = this.hosts?.find((entry) => entry.id === id);
    if (!latest?.enabled) throw new Error("This device is disabled or unavailable.");
    const resolvedRoute =
      this.routes(latest).find((candidate) => candidate.id === route.id) ?? route;
    this.activeRoutes.set(id, resolvedRoute);
    this.routePolicy.recordConnectedRoute(
      id,
      resolvedRoute.kind,
      this.options.now?.() ?? Date.now(),
    );
    this.notify();
    return this.view(latest);
  }

  private async connectSequential(
    id: string,
    candidates: PeerRoute[],
    signal?: AbortSignal,
  ): Promise<PeerHostView> {
    let lastError: unknown;
    let pairedError: unknown;
    for (const route of candidates) {
      if (signal?.aborted) throw new Error("Device operation was superseded.");
      const admitted = await this.admit(id, "unary");
      admitted.host = routeHost(admitted.host, route);
      this.clearVerification(id);
      if (route.addresses?.length) this.lanAddresses.rememberAll(id, route.addresses);
      try {
        await this.run(id, admitted, signal, async () => undefined);
        return this.finalizeConnectedRoute(id, route);
      } catch (error) {
        lastError = error;
        if (route.origin === "paired") pairedError = error;
        await this.cleanupStaleLanAddresses(id, admitted.host.deviceId, route, error);
        if (isTerminalRouteError(error, route)) throw error;
      }
    }
    // A non-retryable TLS failure on a learned fallback must not turn a
    // retryable paired route failure into a permanent identity block.
    const fallbackBlocked =
      lastError instanceof PeerTransportError &&
      lastError.code === "identity_changed" &&
      lastError.retryableIdentity !== true &&
      pairedError !== undefined &&
      pairedError !== lastError;
    throw (fallbackBlocked ? pairedError : lastError) ?? new PeerTransportError("unavailable");
  }

  private releaseAdmitted(id: string, admitted: Admitted): void {
    admitted.pool.get(id)?.delete(admitted.controller);
    if (admitted.pool.get(id)?.size === 0) admitted.pool.delete(id);
  }

  private async connectConcurrent(
    id: string,
    candidates: PeerRoute[],
    signal?: AbortSignal,
  ): Promise<PeerHostView> {
    if (signal?.aborted || this.closed) throw new Error("Device operation was superseded.");
    const startEpoch = this.epochs.get(id) ?? 0;
    this.clearVerification(id);

    interface ProbeSuccess {
      route: PeerRoute;
      attempt: StoredPeerHost;
      client: PeerClient;
      parsed: ParsedServerVerification;
      admitted: Admitted;
      release: () => void;
    }

    type ProbeOutcome =
      | { ok: true; winner: ProbeSuccess }
      | { ok: false; error: unknown; terminal: boolean };

    const raceStartedAt = Date.now();
    const headStartDeadline = raceStartedAt + ROUTE_CHECK_HEAD_START_MS;
    const routeControllers = candidates.map(() => new AbortController());
    const outcomes: Array<ProbeOutcome | undefined> = candidates.map(() => undefined);
    const cleanupPromises: Promise<void>[] = [];
    const staggerTimers: Array<ReturnType<typeof setTimeout> | undefined> = candidates.map(
      () => undefined,
    );
    const started = candidates.map(() => false);
    let graceTimer: ReturnType<typeof setTimeout> | undefined;
    let settled = false;

    const clearTimers = () => {
      if (graceTimer !== undefined) {
        clearTimeout(graceTimer);
        graceTimer = undefined;
      }
      for (let i = 0; i < staggerTimers.length; i++) {
        if (staggerTimers[i] !== undefined) {
          clearTimeout(staggerTimers[i]);
          staggerTimers[i] = undefined;
        }
      }
    };

    const abortOthers = (keepIndex = -1) => {
      for (let i = 0; i < routeControllers.length; i++) {
        if (i !== keepIndex) routeControllers[i]!.abort();
      }
    };

    const winner = await new Promise<ProbeSuccess>((resolve, reject) => {
      const detachCallerAbort = () => {
        signal?.removeEventListener("abort", onCallerAbort);
      };

      const settleError = (error: unknown) => {
        if (settled) return;
        settled = true;
        clearTimers();
        detachCallerAbort();
        abortOthers();
        for (const outcome of outcomes) {
          if (outcome?.ok) outcome.winner.release();
        }
        reject(error);
      };

      const settleWinner = (winIndex: number) => {
        if (settled) return;
        const chosen = outcomes[winIndex];
        if (!chosen?.ok) return;
        settled = true;
        clearTimers();
        detachCallerAbort();
        abortOthers(winIndex);
        for (let i = 0; i < outcomes.length; i++) {
          if (i !== winIndex) {
            const other = outcomes[i];
            if (other?.ok) other.winner.release();
          }
        }
        resolve(chosen.winner);
      };

      const onCallerAbort = () => {
        settleError(new Error("Device operation was superseded."));
      };
      if (signal?.aborted) {
        onCallerAbort();
        return;
      }
      signal?.addEventListener("abort", onCallerAbort, { once: true });

      const evaluate = () => {
        if (settled) return;
        if (signal?.aborted || this.closed || (this.epochs.get(id) ?? 0) !== startEpoch) {
          settleError(new Error("Device operation was superseded."));
          return;
        }
        for (const outcome of outcomes) {
          if (outcome && !outcome.ok && outcome.terminal) {
            settleError(outcome.error);
            return;
          }
        }
        const winIndex = outcomes.findIndex((outcome) => outcome?.ok === true);
        if (winIndex !== -1) {
          const hasPendingLan = candidates.some(
            (candidate, index) =>
              index < winIndex && candidate.kind === "lan" && outcomes[index] === undefined,
          );
          if (!hasPendingLan) {
            settleWinner(winIndex);
            return;
          }
          if (graceTimer === undefined) {
            const remainingHeadStart = Math.max(0, headStartDeadline - Date.now());
            const graceMs = Math.min(NEARBY_ROUTE_GRACE_MS, remainingHeadStart);
            if (graceMs <= 0) {
              settleWinner(winIndex);
              return;
            }
            graceTimer = setTimeout(() => {
              graceTimer = undefined;
              if (settled) return;
              const bestIndex = outcomes.findIndex((outcome) => outcome?.ok === true);
              if (bestIndex !== -1) settleWinner(bestIndex);
            }, graceMs);
          }
          return;
        }
        if (outcomes.every((outcome) => outcome !== undefined)) {
          const lastOutcome = outcomes[candidates.length - 1];
          const lastError = lastOutcome && !lastOutcome.ok ? lastOutcome.error : undefined;
          const pairedIndex = candidates.findIndex((candidate) => candidate.origin === "paired");
          const pairedOutcome = pairedIndex >= 0 ? outcomes[pairedIndex] : undefined;
          const pairedError = pairedOutcome && !pairedOutcome.ok ? pairedOutcome.error : undefined;
          const fallbackBlocked =
            lastError instanceof PeerTransportError &&
            lastError.code === "identity_changed" &&
            lastError.retryableIdentity !== true &&
            pairedError !== undefined &&
            pairedError !== lastError;
          const finalError =
            (fallbackBlocked ? pairedError : lastError) ?? new PeerTransportError("unavailable");
          settleError(finalError);
        }
      };

      const startProbe = (index: number) => {
        if (started[index] || settled) return;
        started[index] = true;
        if (staggerTimers[index] !== undefined) {
          clearTimeout(staggerTimers[index]);
          staggerTimers[index] = undefined;
        }
        const route = candidates[index]!;
        const routeController = routeControllers[index]!;

        void (async () => {
          if (
            routeController.signal.aborted ||
            settled ||
            this.closed ||
            (this.epochs.get(id) ?? 0) !== startEpoch
          ) {
            outcomes[index] = {
              ok: false,
              error: new Error("Device operation was superseded."),
              terminal: false,
            };
            evaluate();
            return;
          }
          let admitted: Admitted | undefined;
          let released = false;
          let abortAdmitted: (() => void) | undefined;
          const release = () => {
            if (abortAdmitted) {
              routeController.signal.removeEventListener("abort", abortAdmitted);
              abortAdmitted = undefined;
            }
            if (admitted && !released) {
              released = true;
              this.releaseAdmitted(id, admitted);
            }
          };
          try {
            admitted = await this.admit(id, "unary");
            if (
              routeController.signal.aborted ||
              settled ||
              this.closed ||
              (this.epochs.get(id) ?? 0) !== startEpoch
            ) {
              admitted.controller.abort();
              release();
              outcomes[index] = {
                ok: false,
                error: new Error("Device operation was superseded."),
                terminal: false,
              };
              evaluate();
              return;
            }
            abortAdmitted = () => {
              admitted?.controller.abort();
              release();
            };
            routeController.signal.addEventListener("abort", abortAdmitted, { once: true });

            const current = () =>
              !this.closed &&
              !settled &&
              !routeController.signal.aborted &&
              !admitted!.controller.signal.aborted &&
              (this.epochs.get(id) ?? 0) === admitted!.epoch;

            let attempt = routeHost(admitted.host, route);
            if (route.addresses?.length) this.lanAddresses.rememberAll(id, route.addresses);

            for (let retried = false; ; retried = true) {
              try {
                if (!current()) throw new Error("Device operation was superseded.");
                const client = this.client(attempt, attempt.id);
                const rawServer = await client.json({
                  path: "/server",
                  credential: attempt.credential,
                  signal: admitted.controller.signal,
                  timeoutMs: 5_000,
                });
                if (!current()) throw new Error("Device operation was superseded.");
                const parsed = parseServerVerification(rawServer, attempt.id);
                outcomes[index] = {
                  ok: true,
                  winner: { route, attempt, client, parsed, admitted, release },
                };
                evaluate();
                return;
              } catch (error) {
                const repinnable =
                  !retried &&
                  current() &&
                  error instanceof PeerTransportError &&
                  error.code === "identity_changed" &&
                  error.identitySource !== "instance" &&
                  attempt.caCertificateDerBase64 === undefined;
                const repinned = repinnable ? await this.repin(attempt) : null;
                if (!repinned || !current()) {
                  const finalError =
                    error instanceof PeerTransportError && error.code === "identity_changed"
                      ? error.withRetryableIdentity(isRetryableLanTlsIdentityError(error, attempt))
                      : error;
                  if (!routeController.signal.aborted && !settled && !this.closed) {
                    cleanupPromises.push(
                      this.cleanupStaleLanAddresses(id, attempt.deviceId, route, finalError).catch(
                        () => undefined,
                      ),
                    );
                  }
                  release();
                  outcomes[index] = {
                    ok: false,
                    error: finalError,
                    terminal:
                      !routeController.signal.aborted && isTerminalRouteError(finalError, route),
                  };
                  // If a higher-priority route fails non-terminally before staggered routes start, launch them now.
                  if (!outcomes[index]!.terminal && !settled) {
                    for (let next = index + 1; next < candidates.length; next++) {
                      if (!started[next]) startProbe(next);
                    }
                  }
                  evaluate();
                  return;
                }
                attempt = repinned;
              }
            }
          } catch (error) {
            release();
            outcomes[index] = {
              ok: false,
              error,
              terminal: !routeController.signal.aborted && isTerminalRouteError(error, route),
            };
            if (!outcomes[index]!.terminal && !settled) {
              for (let next = index + 1; next < candidates.length; next++) {
                if (!started[next]) startProbe(next);
              }
            }
            evaluate();
          }
        })();
      };

      // Launch highest-priority route immediately; stagger lower-priority routes by one macrotask
      // so synchronous terminal failures (e.g. revocation, instance mismatch) never start fallbacks.
      startProbe(0);
      for (let i = 1; i < candidates.length; i++) {
        staggerTimers[i] = setTimeout(() => {
          staggerTimers[i] = undefined;
          startProbe(i);
        }, 0);
      }
    }).catch(async (error) => {
      if (cleanupPromises.length > 0) await Promise.all(cleanupPromises);
      const stillCurrent =
        !this.closed && !signal?.aborted && (this.epochs.get(id) ?? 0) === startEpoch;
      if (stillCurrent) {
        if (isAnsweredClientError(error)) {
          this.states.set(id, "connected");
        } else {
          this.states.set(id, "unavailable");
          this.clearVerification(id);
        }
      }
      throw error;
    });

    if (cleanupPromises.length > 0) await Promise.all(cleanupPromises);

    const { route, attempt, client, parsed, admitted, release } = winner;
    const onWinnerAbort = () => admitted.controller.abort();
    if (signal?.aborted) onWinnerAbort();
    signal?.addEventListener("abort", onWinnerAbort, { once: true });
    const current = () =>
      !this.closed &&
      !admitted.controller.signal.aborted &&
      (this.epochs.get(id) ?? 0) === admitted.epoch;
    try {
      if (!current()) throw new Error("Device operation was superseded.");
      const verificationKey = `${attempt.id}:${attempt.endpoint}:${attempt.serverSpkiSha256}:${attempt.caCertificateDerBase64 ?? "system"}`;
      await this.completeVerification(
        attempt,
        client,
        verificationKey,
        parsed,
        admitted.controller.signal,
        current,
      );
      if (!current()) throw new Error("Device operation was superseded.");
      this.states.set(id, "connected");
      return this.finalizeConnectedRoute(id, route);
    } catch (error) {
      if (!current()) throw new Error("Device operation was superseded.");
      if (isAnsweredClientError(error)) {
        this.states.set(id, "connected");
      } else {
        this.states.set(id, "unavailable");
        this.clearVerification(id);
      }
      throw error;
    } finally {
      signal?.removeEventListener("abort", onWinnerAbort);
      release();
    }
  }

  /** Bounded identity check that leaves healthy streams and their cursors intact. */
  async probe(id: string, signal?: AbortSignal): Promise<void> {
    const credentialIdentity = await this.credentialIdentity(id);
    const rawServer = await this.request(id, { path: "/server", timeoutMs: 5_000, signal });
    let server: Record<string, unknown>;
    try {
      server = peerRecord(rawServer);
    } catch {
      this.states.set(id, "unavailable");
      this.clearVerification(id);
      throw new PeerTransportError("invalid_response");
    }
    if (server.protocolVersion !== 1) {
      this.states.set(id, "unavailable");
      this.clearVerification(id);
      throw new PeerTransportError("unsupported_protocol");
    }
    if (server.instanceId !== id) {
      this.states.set(id, "unavailable");
      this.clearVerification(id);
      throw new PeerTransportError("identity_changed", undefined, undefined, undefined, {
        identitySource: "instance",
        retryableIdentity: false,
      });
    }
    const current = () =>
      !signal?.aborted &&
      !this.closed &&
      this.hosts?.some((host) => host.id === id && host.deviceId === credentialIdentity) === true;
    let capabilities: string[];
    let features: string[];
    try {
      capabilities = peerStrings(server.capabilities, PEER_MAX_CAPABILITIES);
      features = peerStrings(server.features ?? [], PEER_MAX_SERVER_FEATURES);
    } catch {
      this.states.set(id, "unavailable");
      this.clearVerification(id);
      throw new PeerTransportError("invalid_response");
    }
    await this.refreshGrants(id, capabilities, features, current);
    if (features.includes("peer-routes-v1") && server.peerRoutes !== undefined) {
      let hinted: ReturnType<typeof parsePeerRoutes> | undefined;
      try {
        hinted = parsePeerRoutes(server.peerRoutes);
      } catch {
        // A malformed hint must not drop a host whose identity just checked out.
      }
      if (hinted) await this.learnRoutes(id, hinted, current);
    }
  }

  /**
   * A fallback checks a better route subject to PeerRoutePolicy floor and
   * failed-switch cooldown; failures do not disturb it. Aborted probes and
   * wake resets are not new LAN failures.
   */
  async preferReachableRoute(
    id: string,
    signal?: AbortSignal,
    options: { countUnreachable?: boolean } = {},
  ): Promise<boolean> {
    const active = this.activeRoutes.get(id);
    const now = this.options.now?.() ?? Date.now();
    if (signal?.aborted || !active || active.kind === "lan" || !this.routePolicy.canProbe(id, now))
      return false;
    const host = (await this.load()).find((entry) => entry.id === id);
    const preferred = host && this.routes(host).find((route) => route.kind === "lan");
    if (!host || !preferred) return false;
    if (signal?.aborted) return false;
    this.routePolicy.recordProbeStart(id, now);
    if (preferred.addresses?.length) this.lanAddresses.rememberAll(id, preferred.addresses);
    try {
      const server = peerRecord(
        await this.client(preferred, undefined, id).json({
          path: "/server",
          credential: host.credential,
          timeoutMs: 3_000,
          signal,
        }),
      );
      if (signal?.aborted) return false;
      const reachable = server.protocolVersion === 1 && server.instanceId === id;
      if (reachable) this.routePolicy.recordSwitchAttempt(id);
      else if (options.countUnreachable !== false) this.routePolicy.recordUnreachable(id);
      return reachable;
    } catch (error) {
      if (signal?.aborted) return false;
      if (options.countUnreachable !== false) this.routePolicy.recordUnreachable(id);
      if (
        preferred.addresses?.length &&
        error instanceof PeerTransportError &&
        error.code === "identity_changed"
      )
        this.lanAddresses.forget(id);
      return false;
    }
  }

  private admit(
    id: string,
    partition: PeerRequestPartition,
    credentialIdentity?: string,
  ): Promise<Admitted> {
    return this.locked(async () => {
      const found = (await this.load()).find((candidate) => candidate.id === hostIdentifier(id));
      if (this.closed) throw new Error("Device connections are closed.");
      if (!found?.enabled) throw new Error("This device is disabled or unavailable.");
      if (credentialIdentity !== undefined && found.deviceId !== credentialIdentity)
        throw new Error(
          "The saved request belongs to an earlier pairing. Its delivery must be checked before sending again.",
        );
      const pool = partition === "stream" ? this.streams : this.active;
      const pending = pool.get(id) ?? new Set<AbortController>();
      const total = [...pool.values()].reduce((sum, set) => sum + set.size, 0);
      const full =
        partition === "stream"
          ? pending.size >= PEER_STREAMS_PER_HOST || total >= PEER_STREAMS_TOTAL
          : pending.size >= PEER_UNARY_PER_HOST || total >= PEER_UNARY_TOTAL;
      if (full) throw new Error("Too many pending device operations.");
      const controller = new AbortController();
      pending.add(controller);
      pool.set(id, pending);
      return {
        host: this.activeRoutes.has(id)
          ? routeHost(found, this.activeRoutes.get(id)!)
          : { ...found },
        epoch: this.epochs.get(id) ?? 0,
        controller,
        pool,
      };
    });
  }

  private async run<T>(
    id: string,
    admitted: Admitted,
    signal: AbortSignal | undefined,
    work: (host: StoredPeerHost, client: PeerClient, current: () => boolean) => Promise<T>,
  ): Promise<T> {
    const { host, epoch, controller, pool } = admitted;
    const abort = () => controller.abort();
    if (signal?.aborted) abort();
    signal?.addEventListener("abort", abort, { once: true });
    const current = () =>
      !this.closed && !controller.signal.aborted && (this.epochs.get(id) ?? 0) === epoch;
    let attempt = host;
    try {
      for (let retried = false; ; retried = true) {
        try {
          if (!current()) throw new Error("Device operation was superseded.");
          const client = this.client(attempt, attempt.id);
          await this.verify(attempt, client, controller.signal, current);
          if (!current()) throw new Error("Device operation was superseded.");
          const result = await work(attempt, client, current);
          if (!current()) throw new Error("Device operation was superseded.");
          this.states.set(id, "connected");
          return result;
        } catch (error) {
          // A TLS identity failure happens before any request byte is sent,
          // so retrying once on a confirmed new key is safe for mutations.
          const repinnable =
            !retried &&
            current() &&
            error instanceof PeerTransportError &&
            error.code === "identity_changed" &&
            error.identitySource !== "instance" &&
            attempt.caCertificateDerBase64 === undefined;
          const repinned = repinnable ? await this.repin(attempt) : null;
          if (!repinned || !current()) throw error;
          attempt = repinned;
        }
      }
    } catch (error) {
      const finalError =
        error instanceof PeerTransportError && error.code === "identity_changed"
          ? error.withRetryableIdentity(isRetryableLanTlsIdentityError(error, attempt))
          : error;
      // A 4xx is an answer from a reachable, verified peer, e.g. an older Aiden
      // without an optional route. 401/403 arrive as authentication_required.
      const answered =
        finalError instanceof PeerTransportError &&
        finalError.code === "request_failed" &&
        finalError.status !== undefined &&
        finalError.status >= 400 &&
        finalError.status < 500;
      if (current() && answered) {
        this.states.set(id, "connected");
      } else if (current()) {
        this.states.set(id, "unavailable");
        this.clearVerification(id);
      }
      throw finalError;
    } finally {
      signal?.removeEventListener("abort", abort);
      pool.get(id)?.delete(controller);
      if (pool.get(id)?.size === 0) pool.delete(id);
    }
  }

  /**
   * A system-trust (Tailscale) host presented a key other than its pin. Its
   * certificate may simply have been renewed, so ask the exact paired name
   * over WebPKI, with our credential, which installation it is. Only the same
   * installation, answering with a different key, is re-pinned. Private-CA
   * LAN hosts never reach this path and stay strictly pinned.
   */
  private repin(snapshot: StoredPeerHost): Promise<StoredPeerHost | null> {
    let pending = this.repins.get(snapshot.id);
    if (!pending) {
      pending = this.confirmRepin(snapshot)
        .catch(() => null)
        .finally(() => this.repins.delete(snapshot.id));
      this.repins.set(snapshot.id, pending);
    }
    return pending;
  }
  private async confirmRepin(snapshot: StoredPeerHost): Promise<StoredPeerHost | null> {
    const stored = this.hosts?.find((entry) => entry.id === snapshot.id);
    const route =
      stored && this.routes(stored).find((candidate) => candidate.endpoint === snapshot.endpoint);
    if (!stored?.enabled || !route || route.caCertificateDerBase64 !== undefined) return null;
    // Another request already confirmed the renewed key.
    if (route.serverSpkiSha256 !== snapshot.serverSpkiSha256) return routeHost(stored, route);
    const session = this.bootstrap({ endpoint: route.endpoint, mode: "webpki" });
    const server = peerRecord(
      await session.json({
        path: "/server",
        credential: stored.credential,
        timeoutMs: REPIN_TIMEOUT_MS,
      }),
    );
    const observed = session.observedSpki;
    if (
      server.protocolVersion !== 1 ||
      server.instanceId !== stored.id ||
      !observed ||
      observed === route.serverSpkiSha256
    )
      return null;
    return this.locked(async () => {
      const hosts = await this.load();
      const latest = hosts.find((entry) => entry.id === stored.id);
      const latestRoute =
        latest && this.routes(latest).find((candidate) => candidate.id === route.id);
      if (
        !latest?.enabled ||
        !latestRoute ||
        latestRoute.caCertificateDerBase64 !== undefined ||
        latest.credential !== stored.credential ||
        latestRoute.serverSpkiSha256 !== route.serverSpkiSha256
      )
        return null;
      const updatedRoute = { ...latestRoute, serverSpkiSha256: observed };
      const updated =
        latest.endpoint === route.endpoint
          ? { ...latest, serverSpkiSha256: observed }
          : {
              ...latest,
              routes: latest.routes?.map((candidate) =>
                candidate.id === route.id ? updatedRoute : candidate,
              ),
            };
      const next = hosts.map((entry) => (entry.id === updated.id ? updated : entry));
      await this.options.storage.save(next);
      this.hosts = next;
      // Pooled sockets were pinned to the old key; in-flight work keeps its epoch.
      for (const [key, agent] of this.agents)
        if (key.startsWith(`${updated.id}:${route.endpoint}:`)) {
          agent.destroy();
          this.agents.delete(key);
        }
      for (const key of this.verified)
        if (key.startsWith(`${updated.id}:${route.endpoint}:`)) this.verified.delete(key);
      const active = this.activeRoutes.get(updated.id);
      if (!active || active.id === route.id) {
        this.activeRoutes.set(updated.id, updatedRoute);
      }
      try {
        this.options.repinned?.();
      } catch {
        // Diagnostics must not undo a saved pin.
      }
      return routeHost(updated, updatedRoute);
    });
  }

  /**
   * One authenticated request to an enabled host. With `onFrame` it is a
   * stream and resolves with how the stream ended; streams normally use the
   * `stream` partition so they never starve unary operations.
   */
  async request(
    id: string,
    input: Omit<PeerRequest, "credential">,
    onFrame?: (frame: string) => void,
    options: {
      partition?: PeerRequestPartition;
      binary?: boolean;
      credentialIdentity?: string;
    } = {},
  ): Promise<unknown> {
    const admitted = await this.admit(id, options.partition ?? "unary", options.credentialIdentity);
    return this.run(id, admitted, input.signal, async (host, client, current) => {
      const request = {
        ...input,
        credential: host.credential,
        signal: admitted.controller.signal,
      };
      if (onFrame) {
        const end = await client.events(request, (frame) => {
          if (current()) onFrame(frame);
        });
        return end ?? ({ reason: "eof" } satisfies PeerStreamEnd);
      }
      if (options.binary) {
        if (!client.binary) throw new PeerTransportError("invalid_response");
        return client.binary(request);
      }
      const cacheableGet =
        (input.method ?? "GET") === "GET" &&
        input.body === undefined &&
        input.rawBody === undefined &&
        input.ifNoneMatch === undefined &&
        typeof client.jsonResponse === "function";
      if (!cacheableGet) return client.json(request);
      const cached = this.getCache.get(id, input.path);
      const result = await client.jsonResponse!({
        ...request,
        ...(cached ? { ifNoneMatch: cached.etag } : {}),
      });
      if (result.notModified) {
        if (!cached) throw new PeerTransportError("invalid_response", 304);
        if (current()) {
          this.getCache.set(
            id,
            input.path,
            result.etag ?? cached.etag,
            cached.payload,
            cached.bytes,
          );
        }
        return this.getCache.clonePayload(cached);
      }
      if (current()) {
        if (result.etag !== undefined && result.value !== undefined) {
          this.getCache.set(id, input.path, result.etag, result.value, result.bytes);
        } else {
          this.getCache.delete(id, input.path);
        }
      }
      return result.value;
    });
  }

  /**
   * Pinned trust and credential for an enabled host, for main's simulator relay
   * upstream. Callers must never pass either to a renderer.
   */
  relayTarget(id: string): Promise<{ trust: PeerTrust; credential: string } | null> {
    return this.locked(async () => {
      const found = (await this.load()).find((host) => host.id === id);
      if (!found?.enabled) return null;
      const route = this.activeRoutes.get(id) ?? found;
      return {
        trust: {
          endpoint: route.endpoint,
          serverSpkiSha256: route.serverSpkiSha256,
          ...(route.caCertificateDerBase64
            ? { caCertificateDerBase64: route.caCertificateDerBase64 }
            : {}),
        },
        credential: found.credential,
      };
    });
  }

  close(): void {
    this.closed = true;
    for (const controller of this.pairings.values()) controller.abort();
    for (const id of new Set([
      ...this.active.keys(),
      ...this.streams.keys(),
      ...(this.hosts ?? []).map((host) => host.id),
    ]))
      this.invalidate(id);
    for (const agent of this.agents.values()) agent.destroy();
    this.agents.clear();
    this.getCache.clearAll();
  }
}
