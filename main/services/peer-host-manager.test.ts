import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import type { ServerResponse } from "node:http";
import test from "node:test";
import {
  AidenRemoteHostFeedService,
  type AidenRemoteHostFeedState,
} from "./aiden-remote-host-feed.js";
import { AidenRemoteHostRunService } from "./aiden-remote-host-runs.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AIDEN_REMOTE_HOST_FEED_SNAPSHOT_CHUNK_BYTES,
  AIDEN_REMOTE_SSE_HEARTBEAT_MS,
  type AidenRemoteCapability,
} from "./aiden-remote-protocol.js";
import type { AidenRemoteChatSummaryProjection } from "./aiden-remote-chats.js";
import { HostRunRegistry } from "./host-run-registry.js";
import { PEER_FEED_MAX_CHATS } from "./peer-host-feed-cache.js";
import { PeerHostRegistry, type PeerClient, type StoredPeerHost } from "./peer-host-registry.js";
import {
  PEER_BACKOFF_STEPS_MS,
  PEER_FEED_BACKOFF_STEPS_MS,
  PEER_FEED_RETRY_LIMIT,
  PEER_HOST_FEED_CHANNEL,
  PEER_HOST_STATE_CHANNEL,
  PEER_RECYCLE_RECONNECT_JITTER_MS,
  PEER_RUN_FRAME_CHANNEL,
  PEER_STABLE_MS,
  PEER_WAKE_COALESCE_MS,
  PeerHostManager,
  peerBackoffDelay,
  peerFeedBackoffDelay,
  peerNetworkFingerprint,
  type PeerManagerRegistry,
} from "./peer-host-manager.js";
import { PEER_BOT_SESSION_CHANNEL } from "./peer-bot-sessions.js";
import {
  PEER_ROUTE_CHECK_INITIAL_MS,
  PEER_ROUTE_CHECK_MAX_MS,
  PEER_ROUTE_SWITCH_COOLDOWN_MS,
  PeerRoutePolicy,
} from "./peer-route-policy.js";
import {
  PEER_STREAM_LIVENESS_LAN_MS,
  PEER_STREAM_LIVENESS_TAILSCALE_MS,
} from "./peer-stream-liveness.js";
import { PEER_RUN_EVICT_MS } from "./peer-run-subscriptions.js";
import {
  PeerEventFrames,
  PeerTransportError,
  type PeerRequest,
  type PeerStreamEnd,
  type PeerTrust,
} from "./peer-transport.js";
import type {
  PeerHostFeedMessage,
  PeerHostStatus,
  PeerHostView,
  PeerRunFrameMessage,
} from "../../renderer/shared/peer-host.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";
import { FakeTimers } from "./peer-timers-test-support.js";

const CAPABILITIES = ["chat:read", "chat:write", "host:events", "runs:observe", "runs:control"];
const FEATURES = ["host-events-v1", "run-streams-v1", "run-control-v1"];
const CREDENTIAL = "c".repeat(43);
const ENDPOINT = "https://server.example/api/aiden/v1";

const last = <T>(items: readonly T[]): T | undefined => items[items.length - 1];

/** The most recent stream state a window was told about. */
function streamState(messages: readonly PeerRunFrameMessage[]): string | undefined {
  const states = messages.flatMap((message) => (message.kind === "state" ? [message.state] : []));
  return last(states);
}

/** Lets promise chains and SSE pumps run to quiescence. */
async function settle(): Promise<void> {
  for (let round = 0; round < 25; round += 1) await new Promise((resolve) => setImmediate(resolve));
}

/** The `ServerResponse` surface the real host SSE writers use. */
class Wire extends EventEmitter {
  destroyed = false;
  writableEnded = false;
  constructor(
    private readonly hooks: { write(chunk: string): void; end(): void; destroy(): void },
  ) {
    super();
  }
  writeHead(): this {
    return this;
  }
  write(chunk: string): boolean {
    this.hooks.write(chunk);
    return true;
  }
  end(): this {
    this.writableEnded = true;
    queueMicrotask(() => {
      this.emit("finish");
      this.hooks.end();
    });
    return this;
  }
  destroy(): this {
    if (this.destroyed) return this;
    this.destroyed = true;
    this.emit("close");
    this.hooks.destroy();
    return this;
  }
}

interface Session {
  path: string;
  /** The transport's five-minute session cap. */
  cap(): void;
  /** The connection drops without the cap. */
  drop(): void;
}

function summary(id: string, title: string, updatedAt = 2_000): AidenRemoteChatSummaryProjection {
  return {
    id,
    workspaceId: "workspace-1",
    title,
    titlePending: false,
    createdAt: new Date(1_000).toISOString(),
    updatedAt: new Date(updatedAt).toISOString(),
    revision: `rev_${id}_${updatedAt}`,
    activity: "idle",
  } as AidenRemoteChatSummaryProjection;
}

function peerError(error: unknown): unknown {
  if (error instanceof PeerTransportError) return error;
  if (error instanceof AidenRemoteServiceError) {
    if ((error.status === 401 || error.status === 403) && error.code !== "capability_denied")
      return new PeerTransportError("authentication_required", error.status);
    return new PeerTransportError("request_failed", error.status, {
      code: error.code,
      retryable: error.retryable,
    });
  }
  return new PeerTransportError("unavailable");
}

/**
 * One paired host built from the real host-side services: run registry, run
 * streams and host feed. Its client speaks the transport's contract.
 */
class FakeHost {
  readonly calls: string[] = [];
  /** Every SSE chunk the host wrote, by request path. */
  readonly written: { path: string; chunk: string }[] = [];
  readonly sessions = new Set<Session>();
  readonly runs: HostRunRegistry;
  readonly service: AidenRemoteHostRunService;
  readonly feed: AidenRemoteHostFeedService;
  readonly state: { current: AidenRemoteHostFeedState };
  server: () => unknown = () => ({
    protocolVersion: 1,
    instanceId: this.id,
    capabilities: CAPABILITIES,
    features: FEATURES,
  });
  json: (input: PeerRequest) => Promise<unknown> = async () => {
    throw new PeerTransportError("request_failed", 404, { code: "not_found", retryable: false });
  };
  /** Holds a finished stream's resolution until the returned promise settles. */
  endGate: ((path: string) => Promise<void> | undefined) | undefined;
  private readonly device = {
    id: "desktop",
    capabilities: new Set<AidenRemoteCapability>(CAPABILITIES as AidenRemoteCapability[]),
  };

  constructor(
    readonly id: string,
    title: string,
  ) {
    const now = () => 5_000;
    this.runs = new HostRunRegistry({ now, epoch: `runs_${id}` });
    this.service = new AidenRemoteHostRunService({
      registry: this.runs,
      controls: {
        cancel: () => false,
        approve: () => false,
        answer: () => "rejected",
        admitInput: async () => ({ admitted: false }) as never,
      },
      now,
      heartbeatMs: 3_600_000,
    });
    this.state = {
      current: {
        summaries: [summary("chat-1", title)],
        botChatIds: new Set(),
        workspaces: [],
        bots: [],
      } as unknown as AidenRemoteHostFeedState,
    };
    this.feed = new AidenRemoteHostFeedService({
      source: { read: async () => this.state.current },
      now,
      epoch: `epoch_${id}`,
      debounceMs: 3_600_000,
      heartbeatMs: 3_600_000,
    });
  }

  client(): PeerClient {
    return {
      json: async (input) => {
        this.calls.push(`${input.method ?? "GET"} ${input.path}`);
        if (input.path === "/server") return this.server();
        if (input.path === "/device/capabilities") return { capabilities: CAPABILITIES };
        return this.json(input);
      },
      events: (input, onFrame) => this.events(input, onFrame),
    };
  }

  /** Requests other than identity checks. */
  traffic(): string[] {
    return this.calls.filter((call) => call !== "GET /server");
  }

  streams(prefix: string): Session[] {
    return [...this.sessions].filter((session) => session.path.startsWith(prefix));
  }

  async change(next: Partial<AidenRemoteHostFeedState>): Promise<void> {
    this.state.current = { ...this.state.current, ...next };
    this.feed.invalidate();
    await this.feed.refresh();
  }

  async noteRun(runId: string): Promise<void> {
    this.feed.noteRun(this.runs.summary(runId)!, false);
    await this.feed.refresh();
  }

  close(): void {
    this.feed.close();
    this.service.revokeDevice("desktop");
  }

  private events(input: PeerRequest, onFrame: (frame: string) => void): Promise<PeerStreamEnd> {
    this.calls.push(`EVENTS ${input.path}${input.lastEventId ? ` @${input.lastEventId}` : ""}`);
    return new Promise<PeerStreamEnd>((resolve, reject) => {
      const reader = new PeerEventFrames();
      const pending: string[] = [];
      let opened = false;
      let endPending = false;
      let done = false;
      const finish = (settleWith: () => void) => {
        if (done) return;
        done = true;
        this.sessions.delete(session);
        input.signal?.removeEventListener("abort", onAbort);
        settleWith();
      };
      const deliver = (chunk: string) =>
        reader.push(Buffer.from(chunk), onFrame, () => {
          input.onActivity?.();
        });
      const wire = new Wire({
        write: (chunk) => {
          if (done) return;
          this.written.push({ path: input.path, chunk });
          if (opened) deliver(chunk);
          else pending.push(chunk);
        },
        end: () => {
          if (!opened) {
            endPending = true;
            return;
          }
          const gate = this.endGate?.(input.path);
          if (gate) void gate.then(() => finish(() => resolve({ reason: "eof" })));
          else finish(() => resolve({ reason: "eof" }));
        },
        destroy: () => finish(() => reject(new PeerTransportError("unavailable"))),
      });
      const session: Session = {
        path: input.path,
        cap: () => {
          finish(() => resolve({ reason: "capped" }));
          wire.destroy();
        },
        drop: () => wire.destroy(),
      };
      const onAbort = () => {
        finish(() => reject(new PeerTransportError("unavailable")));
        wire.destroy();
      };
      if (input.signal?.aborted) return onAbort();
      input.signal?.addEventListener("abort", onAbort, { once: true });
      this.sessions.add(session);
      this.route(input, wire as unknown as ServerResponse).then(
        () => {
          if (done) return;
          opened = true;
          input.onOpen?.();
          for (const chunk of pending.splice(0)) deliver(chunk);
          if (endPending) finish(() => resolve({ reason: "eof" }));
        },
        (error: unknown) => finish(() => reject(peerError(error))),
      );
    });
  }

  private async route(input: PeerRequest, wire: ServerResponse): Promise<void> {
    const path = input.path;
    if (path === "/host/events") {
      await this.feed.open(this.device, input.lastEventId, wire);
      return;
    }
    const run = /^\/runs\/([^/]+)\/events$/u.exec(path);
    if (run) {
      this.service.openRunEvents(
        this.device,
        decodeURIComponent(run[1]!),
        Number(input.lastEventId ?? 0),
        wire,
      );
      return;
    }
    const chat = /^\/chats\/([^/]+)\/runs\/current\/events$/u.exec(path);
    if (chat) {
      if (input.lastEventId !== undefined && input.lastEventId !== "0")
        throw new AidenRemoteServiceError(
          "invalid_request",
          "Resume a run through its run ID.",
          400,
        );
      const runId = this.service.currentRunId(decodeURIComponent(chat[1]!));
      this.service.openRunEvents(this.device, runId, 0, wire);
      return;
    }
    throw new AidenRemoteServiceError("run_gone", "Not found.", 404);
  }
}

function stored(id: string, enabled = true): StoredPeerHost {
  return {
    id,
    name: id,
    endpoint: ENDPOINT,
    serverSpkiSha256: `sha256/${Buffer.alloc(32, 7).toString("base64")}`,
    deviceId: `device_${id}`,
    credential: CREDENTIAL,
    enabled,
    capabilities: CAPABILITIES,
    features: FEATURES,
  };
}

function setup(
  hosts: FakeHost[],
  records = hosts.map((host) => stored(host.id)),
  client?: (host: FakeHost, trust: PeerTrust) => PeerClient,
) {
  const timers = new FakeTimers(1_000_000);
  const byId = new Map(hosts.map((host) => [host.id, host]));
  let saved = records;
  const registry = new PeerHostRegistry({
    storage: {
      load: async () => saved,
      save: async (next) => {
        saved = next;
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: (trust) => {
      const host = byId.get((trust as StoredPeerHost).id)!;
      return client ? client(host, trust) : host.client();
    },
    // No fake host presents a WebPKI-valid renewed key, so a pin mismatch is never re-pinned.
    bootstrap: () => ({
      observedSpki: undefined,
      json: async () => {
        throw new PeerTransportError("identity_changed");
      },
    }),
  });
  const sent: { channel: string; payload: unknown }[] = [];
  const manager = new PeerHostManager({
    registry,
    broadcast: (channel, payload) => sent.push({ channel, payload }),
    now: () => timers.now,
    random: () => 0.5,
    timers,
  });
  const advance = async (ms: number) => {
    timers.advance(ms);
    await settle();
  };
  const statuses = (hostId: string) =>
    sent
      .filter((entry) => entry.channel === PEER_HOST_STATE_CHANNEL)
      .map((entry) => entry.payload as PeerHostStatus)
      .filter((status) => status.hostId === hostId);
  const status = (hostId: string) => manager.statuses().find((entry) => entry.hostId === hostId)!;
  const feed = (hostId: string) =>
    sent
      .filter((entry) => entry.channel === PEER_HOST_FEED_CHANNEL)
      .map((entry) => entry.payload as PeerHostFeedMessage)
      .filter((message) => message.hostId === hostId);
  const frames = (hostId: string) =>
    sent
      .filter((entry) => entry.channel === PEER_RUN_FRAME_CHANNEL)
      .map((entry) => entry.payload as PeerRunFrameMessage)
      .filter((message) => message.hostId === hostId);
  const events = (hostId: string) =>
    frames(hostId).flatMap((message) => (message.kind === "event" ? [message.event] : []));
  const close = () => {
    manager.close();
    for (const host of hosts) host.close();
  };
  return {
    timers,
    registry,
    manager,
    sent,
    advance,
    statuses,
    status,
    feed,
    frames,
    events,
    close,
  };
}

test("two hosts with colliding chat and run IDs keep separate feeds and live runs", async () => {
  const a = new FakeHost("host_a", "Plans on A");
  const b = new FakeHost("host_b", "Plans on B");
  for (const host of [a, b])
    host.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([a, b]);
  try {
    await harness.manager.whenReady();
    await settle();
    assert.equal(harness.status("host_a").state.kind, "connected");
    assert.equal(harness.status("host_a").feed, "live");
    assert.equal(harness.status("host_b").feed, "live");
    assert.equal(harness.manager.feedSnapshot("host_a")?.summaries[0]?.title, "Plans on A");
    assert.equal(harness.manager.feedSnapshot("host_b")?.summaries[0]?.title, "Plans on B");

    const onA = await harness.manager.runSubscribe("host_a", { chatId: "chat-1" }, 0, "window-1");
    const onB = await harness.manager.runSubscribe("host_b", { chatId: "chat-1" }, 0, "window-1");
    assert.notEqual(onA.subscriptionId, onB.subscriptionId);
    a.runs.publish("run-1", "chat:delta", { delta: "written on A" });
    b.runs.publish("run-1", "chat:delta", { delta: "written on B" });
    await settle();
    const textA = JSON.stringify(harness.events("host_a"));
    const textB = JSON.stringify(harness.events("host_b"));
    assert.match(textA, /written on A/);
    assert.doesNotMatch(textA, /written on B/);
    assert.match(textB, /written on B/);
    assert.doesNotMatch(textB, /written on A/);
    assert.deepEqual(a.streams("/chats/"), a.streams("/chats/").slice(0, 1), "one stream per host");

    // Nothing that reaches a window carries the pairing secret or the address.
    const everything = JSON.stringify(harness.sent);
    assert.equal(everything.includes(CREDENTIAL), false);
    assert.equal(everything.includes("server.example"), false);
  } finally {
    harness.close();
  }
});

test("a pin or identity mismatch blocks without retrying and only re-enabling clears it", async () => {
  const host = new FakeHost("host_a", "Plans");
  const revoked = new FakeHost("host_b", "Other");
  // The pinned transport reports a certificate that no longer matches as identity_changed.
  host.server = () => {
    throw new PeerTransportError("identity_changed");
  };
  // A revoked credential is a terminal 403 the transport maps to authentication_required.
  revoked.server = () => {
    throw new PeerTransportError("authentication_required", 403, {
      code: "credential_revoked",
      retryable: false,
    });
  };
  const harness = setup([host, revoked]);
  try {
    await harness.manager.whenReady();
    await settle();
    assert.deepEqual(harness.status("host_a").state, {
      kind: "blocked",
      reason: "identity_changed",
    });
    assert.deepEqual(harness.status("host_b").state, { kind: "blocked", reason: "auth" });

    harness.manager.wake();
    await harness.advance(10 * 60_000);
    assert.deepEqual(host.calls, ["GET /server"], "a blocked host is never retried");
    assert.deepEqual(revoked.calls, ["GET /server"]);
    const outcome = await harness.manager.call("host_a", { operation: "summaries" });
    assert.deepEqual(outcome, {
      ok: false,
      error: {
        code: "identity_changed",
        message: new PeerTransportError("identity_changed").message,
      },
    });
    assert.deepEqual(host.calls, ["GET /server"], "operations on a blocked host make no traffic");

    host.server = () => ({
      protocolVersion: 1,
      instanceId: "host_a",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    await harness.manager.setEnabled("host_a", false);
    await harness.manager.setEnabled("host_a", true);
    await settle();
    assert.equal(harness.status("host_a").state.kind, "connected");
    assert.equal(harness.status("host_b").state.kind, "blocked");

    // A plain Reconnect leaves an auth block alone...
    revoked.server = () => ({
      protocolVersion: 1,
      instanceId: "host_b",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    await harness.manager.reconnect("host_b");
    await settle();
    assert.deepEqual(harness.status("host_b").state, { kind: "blocked", reason: "auth" });
    assert.deepEqual(revoked.calls, ["GET /server"]);

    // ...while the reconnect that follows a re-pair clears it at once.
    await harness.manager.reconnect("host_b", { repaired: true });
    await settle();
    assert.equal(harness.status("host_b").state.kind, "connected");
    assert.deepEqual(revoked.calls.slice(0, 2), ["GET /server", "GET /server"]);
  } finally {
    harness.close();
  }
});

test("transport failure categories survive supervision and clear after successful synchronization", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.server = () => {
    throw new PeerTransportError("unavailable", undefined, undefined, "dns");
  };
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    assert.equal(harness.status("host_a").state.kind, "backoff");
    assert.equal(harness.status("host_a").failure, "dns");
    host.server = () => ({
      protocolVersion: 1,
      instanceId: "host_a",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    await harness.advance(3_000);
    assert.equal(harness.status("host_a").state.kind, "connected");
    assert.equal(harness.status("host_a").failure, undefined);
  } finally {
    harness.close();
  }
});

test("reconnects back off 3, 4, 8, 16 and 30 seconds and reset after 30 seconds connected", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.server = () => {
    throw new PeerTransportError("unavailable");
  };
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    const delays: number[] = [];
    for (let attempt = 0; attempt < 6; attempt += 1) {
      const state = harness.status("host_a").state;
      assert.equal(state.kind, "backoff");
      const delay = (state as { retryAt: number }).retryAt - harness.timers.now;
      delays.push(delay);
      await harness.advance(delay - 1);
      assert.equal(harness.status("host_a").state.kind, "backoff", "no attempt before the delay");
      await harness.advance(1);
    }
    assert.deepEqual(delays, [...PEER_BACKOFF_STEPS_MS, 30_000]);
    assert.equal(host.calls.length, 7);

    host.server = () => ({
      protocolVersion: 1,
      instanceId: "host_a",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    await harness.advance(30_000);
    assert.equal(harness.status("host_a").state.kind, "connected");

    // A drop inside the stable window keeps the long delay...
    const okServer = host.server;
    host.server = () => {
      throw new PeerTransportError("unavailable");
    };
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    let state = harness.status("host_a").state as { kind: string; retryAt: number };
    assert.equal(state.kind, "backoff");
    assert.equal(state.retryAt - harness.timers.now, 30_000);
    host.server = okServer;
    await harness.advance(30_000);
    assert.equal(harness.status("host_a").state.kind, "connected");

    // ...while one after 30 seconds connected starts the schedule again.
    await harness.advance(PEER_STABLE_MS);
    host.server = () => {
      throw new PeerTransportError("unavailable");
    };
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    state = harness.status("host_a").state as { kind: string; retryAt: number };
    assert.equal(state.retryAt - harness.timers.now, PEER_BACKOFF_STEPS_MS[0]);
  } finally {
    harness.close();
  }
  // Jitter stays within a fifth of the step either way.
  assert.equal(
    peerBackoffDelay(1, () => 0),
    2_400,
  );
  assert.equal(
    peerBackoffDelay(1, () => 1),
    3_600,
  );
  assert.equal(
    peerBackoffDelay(9, () => 0.5),
    30_000,
  );
});

test("Reconnect restarts a backing-off or outdated host at once and leaves a host blocked on trust alone", async () => {
  const offline = new FakeHost("host_a", "Plans");
  const blocked = new FakeHost("host_b", "Other");
  const outdated = new FakeHost("host_c", "Older");
  offline.server = () => {
    throw new PeerTransportError("unavailable");
  };
  blocked.server = () => {
    throw new PeerTransportError("identity_changed");
  };
  outdated.server = () => {
    throw new PeerTransportError("unsupported_protocol");
  };
  const harness = setup([offline, blocked, outdated]);
  try {
    await harness.manager.whenReady();
    await settle();
    // Two failures stretch the schedule beyond its first step.
    let state = harness.status("host_a").state as { kind: string; retryAt: number };
    await harness.advance(state.retryAt - harness.timers.now);
    state = harness.status("host_a").state as { kind: string; retryAt: number };
    assert.equal(state.kind, "backoff");
    assert.equal(offline.calls.length, 2);

    offline.server = () => ({
      protocolVersion: 1,
      instanceId: "host_a",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    harness.manager.reconnect("host_a");
    await settle();
    assert.equal(
      offline.calls.filter((call) => call === "GET /server").length,
      3,
      "no wait for the backoff",
    );
    assert.equal(harness.status("host_a").state.kind, "connected");

    harness.manager.reconnect("host_b");
    harness.manager.reconnect("host_unknown");
    await harness.advance(10 * 60_000);
    assert.deepEqual(blocked.calls, ["GET /server"], "a blocked host is never retried");
    assert.deepEqual(harness.status("host_b").state, {
      kind: "blocked",
      reason: "identity_changed",
    });

    // A version mismatch waits too, until the person updates and asks again.
    assert.deepEqual(harness.status("host_c").state, { kind: "blocked", reason: "protocol" });
    assert.deepEqual(outdated.calls, ["GET /server"]);
    outdated.server = () => ({
      protocolVersion: 1,
      instanceId: "host_c",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    await harness.manager.reconnect("host_c");
    await settle();
    assert.equal(harness.status("host_c").state.kind, "connected");

    // A connected host is not torn down by a stray reconnect.
    const generation = harness.status("host_a").generation;
    harness.manager.reconnect("host_a");
    await settle();
    assert.equal(harness.status("host_a").generation, generation);

    // Failing again after a manual reconnect starts the schedule from its first step.
    offline.server = () => {
      throw new PeerTransportError("unavailable");
    };
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    await harness.advance(PEER_STABLE_MS);
    state = harness.status("host_a").state as { kind: string; retryAt: number };
    assert.equal(state.kind, "backoff");
    harness.manager.reconnect("host_a");
    await settle();
    state = harness.status("host_a").state as { kind: string; retryAt: number };
    assert.equal(state.retryAt - harness.timers.now, PEER_BACKOFF_STEPS_MS[0]);
  } finally {
    harness.close();
  }
});

test("a superseded connection attempt cannot move the host, and generations only increase", async () => {
  const host = new FakeHost("host_a", "Plans");
  let release!: () => void;
  const late = new Promise<void>((resolve) => {
    release = resolve;
  });
  let first = true;
  host.server = () => {
    const answer = {
      protocolVersion: 1,
      instanceId: "host_a",
      capabilities: CAPABILITIES,
      features: FEATURES,
    };
    if (!first) return answer;
    first = false;
    return late.then(() => answer);
  };
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    assert.equal(harness.status("host_a").state.kind, "connecting");
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    assert.equal(harness.status("host_a").state.kind, "connected");
    release();
    await settle();
    assert.equal(harness.status("host_a").state.kind, "connected");
    const seen = harness.statuses("host_a");
    assert.equal(
      seen.some((status) => status.state.kind === "backoff"),
      false,
    );
    for (let index = 1; index < seen.length; index += 1)
      assert.ok(
        seen[index]!.generation >= seen[index - 1]!.generation,
        "generations never go back",
      );
    assert.equal(
      host.streams("/host/events").length,
      1,
      "only the current connection opened a feed",
    );
  } finally {
    harness.close();
  }
});

test("feed and run streams cross the five-minute cap without gaps or duplicates", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    await harness.manager.runSubscribe("host_a", { runId: "run-1" }, 0, "window-1");
    await settle();
    host.runs.publish("run-1", "chat:delta", { delta: "one" });
    await settle();
    const before = last(harness.events("host_a"))!.sequence;

    for (const session of [...host.sessions]) session.cap();
    await settle();
    // Silent resumptions still count as live.
    assert.equal(harness.status("host_a").feed, "live");
    assert.equal(harness.status("host_a").state.kind, "connected");
    host.runs.publish("run-1", "chat:delta", { delta: "two" });
    host.runs.publish("run-1", "chat:done", { chat: { messages: [] } });
    await host.change({ summaries: [summary("chat-1", "Renamed", 9_000)] });
    await settle();

    assert.ok(
      host.calls.includes(`EVENTS /runs/run-1/events @${before}`),
      "the run resumed from its cursor",
    );
    const sequences = harness.events("host_a").map((event) => [event.sequence, event.type]);
    const expected = sequences.map((_, index) => index + 1);
    // run.ended repeats the terminal sequence; everything else is consecutive.
    assert.deepEqual(
      sequences.map(([sequence]) => sequence),
      [...expected.slice(0, -1), expected[expected.length - 2]],
    );
    assert.equal(last(sequences)![1], "run.ended");
    const runFrames = harness.frames("host_a");
    assert.equal(streamState(runFrames), "ended");

    const feed = harness.feed("host_a");
    assert.deepEqual(
      feed.filter((message) => message.change.type === "reset").length,
      1,
      "the resumed feed did not resend its snapshot",
    );
    assert.ok(host.calls.some((call) => call.startsWith("EVENTS /host/events @epoch_host_a:")));
    assert.equal(harness.manager.feedSnapshot("host_a")?.summaries[0]?.title, "Renamed");
  } finally {
    harness.close();
  }
});

test("a chat's stream parks after its run, ignores the replay on reconnect and follows the next run", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    await harness.manager.runSubscribe("host_a", { chatId: "chat-1" }, 0, "window-1");
    await settle();
    host.runs.publish("run-1", "chat:delta", { delta: "first answer" });
    host.runs.publish("run-1", "chat:done", { chat: { messages: [] } });
    await settle();
    const ended = harness.events("host_a").length;
    assert.equal(last(harness.events("host_a"))?.type, "run.ended");
    assert.equal(streamState(harness.frames("host_a")), "idle");

    // A host disconnect forces reconnection; the host replays the finished run.
    const okServer = host.server;
    host.server = () => {
      throw new PeerTransportError("unavailable");
    };
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    host.server = okServer;
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    assert.equal(
      host.calls.filter((call) => call === "EVENTS /chats/chat-1/runs/current/events").length,
      2,
    );
    const serverCallsAfterReconnect = host.calls.filter((call) => call === "GET /server").length;
    assert.equal(harness.events("host_a").length, ended, "nothing already shown is repeated");

    // The feed announces the chat's next run and the stream follows it.
    host.runs.begin({ runId: "run-2", chatId: "chat-1", origin: "renderer" });
    host.runs.publish("run-2", "chat:delta", { delta: "second answer" });
    await host.noteRun("run-2");
    await settle();
    const next = harness.events("host_a").slice(ended);
    assert.ok(next.length > 0);
    assert.deepEqual(new Set(next.map((event) => event.streamId)), new Set(["run-2"]));
    assert.match(JSON.stringify(next), /second answer/);

    // Repeated terminal updates for the run already shown change nothing.
    host.runs.publish("run-2", "chat:done", { chat: { messages: [] } });
    await settle();
    await host.noteRun("run-2");
    await settle();
    assert.equal(streamState(harness.frames("host_a")), "idle");
    const probes = () =>
      host.calls.filter((call) => call === "EVENTS /chats/chat-1/runs/current/events").length;
    const probed = probes();
    const shown = harness.events("host_a").length;

    // A short run can first appear in the feed already finished; it is still followed.
    host.runs.begin({ runId: "run-3", chatId: "chat-1", origin: "renderer" });
    host.runs.publish("run-3", "chat:delta", { delta: "third answer" });
    host.runs.publish("run-3", "chat:done", { chat: { messages: [] } });
    await host.noteRun("run-3");
    await settle();
    assert.equal(probes(), probed + 1);
    const third = harness.events("host_a").slice(shown);
    assert.deepEqual(new Set(third.map((event) => event.streamId)), new Set(["run-3"]));
    assert.match(JSON.stringify(third), /third answer/);
    assert.equal(last(third)?.type, "run.ended");
    assert.equal(streamState(harness.frames("host_a")), "idle");
    assert.equal(
      host.calls.filter((call) => call === "GET /server").length,
      serverCallsAfterReconnect,
      "no reconnect was needed",
    );
  } finally {
    harness.close();
  }
});

test("windows share one live stream that closes five minutes after its last viewer leaves", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    const first = await harness.manager.runSubscribe("host_a", { runId: "run-1" }, 0, "window-1");
    const second = await harness.manager.runSubscribe("host_a", { runId: "run-1" }, 0, "window-2");
    await settle();
    assert.equal(first.key, second.key);
    assert.equal(host.streams("/runs/").length, 1);
    assert.equal(
      harness.manager.runUnsubscribe(first.subscriptionId, "window-2"),
      false,
      "only its owner releases it",
    );
    assert.equal(harness.manager.runUnsubscribe(first.subscriptionId, "window-1"), true);
    harness.manager.releaseOwner("window-2");

    await harness.advance(PEER_RUN_EVICT_MS - 1);
    assert.equal(host.streams("/runs/").length, 1, "a returning viewer can still rejoin");
    await harness.advance(1);
    assert.equal(host.streams("/runs/").length, 0);

    // A late viewer reopens and replays from the host.
    const again = await harness.manager.runSubscribe("host_a", { runId: "run-1" }, 0, "window-1");
    await settle();
    assert.equal(host.streams("/runs/").length, 1);
    assert.equal(
      host.calls.filter((call) => call.startsWith("EVENTS /runs/run-1/events")).length,
      2,
    );
    assert.equal(again.events.length, 0, "a fresh stream starts empty and fills by broadcast");
  } finally {
    harness.close();
  }
});

test("a disabled host makes no requests at all", async () => {
  const active = new FakeHost("host_a", "Plans");
  const idle = new FakeHost("host_b", "Other");
  active.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([active, idle], [stored("host_a"), stored("host_b", false)]);
  try {
    await harness.manager.whenReady();
    await settle();
    await assert.rejects(
      harness.manager.runSubscribe("host_b", { runId: "run-1" }, 0, "window-1"),
      /disabled/,
    );
    const outcome = await harness.manager.call("host_b", { operation: "summaries" });
    assert.equal(outcome.ok, false);
    harness.manager.wake();
    await harness.advance(10 * 60_000);
    assert.deepEqual(idle.calls, []);
    assert.equal(harness.status("host_b").state.kind, "disabled");

    await harness.manager.runSubscribe("host_a", { runId: "run-1" }, 0, "window-1");
    await settle();
    assert.equal(active.sessions.size, 2);
    await harness.manager.setEnabled("host_a", false);
    await settle();
    const after = active.calls.length;
    harness.manager.wake();
    await harness.advance(10 * 60_000);
    assert.equal(active.calls.length, after);
    assert.equal(active.sessions.size, 0);
    assert.equal(harness.status("host_a").state.kind, "disabled");
    assert.equal(last(harness.statuses("host_a"))?.state.kind, "disabled");
    assert.equal(streamState(harness.frames("host_a")), "gone");
    assert.equal(harness.manager.feedSnapshot("host_a"), null, "a disabled host keeps no rows");
  } finally {
    harness.close();
  }
});

test("sleep, unlock and network changes probe the healthy connection without stale flashes", async () => {
  const host = new FakeHost("host_a", "Plans");
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    const resets = () =>
      harness.feed("host_a").filter((message) => message.change.type === "reset").length;
    assert.equal(resets(), 1);
    harness.manager.wake();
    await harness.advance(100);
    harness.manager.wake();
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    assert.deepEqual(host.calls.filter((call) => call === "GET /server").length, 2);
    assert.equal(host.calls.filter((call) => call.startsWith("EVENTS /host/events @")).length, 0);
    assert.equal(resets(), 1);
    assert.deepEqual(
      harness
        .feed("host_a")
        .flatMap((message) => (message.change.type === "stale" ? [message.change.stale] : [])),
      [],
      "healthy rows never become stale during a wake probe",
    );
  } finally {
    harness.close();
  }
  assert.equal(
    peerNetworkFingerprint({
      en0: [{ address: "10.0.0.2", internal: false }],
      lo0: [{ address: "127.0.0.1", internal: true }],
    }),
    peerNetworkFingerprint({ lo0: [], en0: [{ address: "10.0.0.2", internal: false }] }),
  );
  assert.notEqual(
    peerNetworkFingerprint({ en0: [{ address: "10.0.0.2", internal: false }] }),
    peerNetworkFingerprint({ en0: [{ address: "10.0.0.3", internal: false }] }),
  );
});

test("an ambiguous mutation is reconciled with one read and never replayed", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    await host.noteRun("run-1");
    await settle();
    host.json = async (input) => {
      if (input.method === "GET")
        throw new PeerTransportError("request_failed", 404, {
          code: "chat_not_found",
          retryable: false,
        });
      throw new PeerTransportError("unavailable");
    };
    const cancel = await harness.manager.call("host_a", {
      operation: "runCancel",
      resourceId: "run-1",
      idempotencyKey: "key-cancel-000000001",
      body: {},
    });
    assert.equal(cancel.ok, false);
    assert.equal(!cancel.ok && cancel.error.code, "outcome_unknown");
    assert.deepEqual(!cancel.ok && cancel.error.reconciled, {
      run: harness.manager.feedSnapshot("host_a")!.runs.find((run) => run.runId === "run-1"),
    });
    assert.deepEqual(
      host.traffic().filter((call) => !call.startsWith("EVENTS")),
      ["POST /runs/run-1/cancel"],
    );

    const rename = await harness.manager.call("host_a", {
      operation: "renameChat",
      resourceId: "chat-1",
      revision: "rev_1",
      body: { title: "New" },
    });
    assert.deepEqual(
      !rename.ok && rename.error.reconciled,
      { chat: null },
      "the chat no longer exists",
    );
    assert.deepEqual(
      host.traffic().filter((call) => !call.startsWith("EVENTS")),
      ["POST /runs/run-1/cancel", "PATCH /chats/chat-1", "GET /chats/chat-1"],
    );

    // A failed read is just an error: reads are not reconciled.
    const read = await harness.manager.call("host_a", { operation: "chat", resourceId: "chat-1" });
    assert.equal(!read.ok && read.error.code, "request_failed");
    assert.equal(!read.ok && read.error.status, 404);
    const invalid = await harness.manager.call("host_a", { operation: "send", resourceId: "../x" });
    assert.equal(!invalid.ok && invalid.error.code, "invalid_request");
    assert.equal(
      harness.status("host_a").state.kind,
      "connected",
      "a failed operation does not drop the host",
    );
  } finally {
    harness.close();
  }
});

test("a newer run announced while the previous stream is still closing is followed", async () => {
  const host = new FakeHost("host_a", "Plans");
  host.runs.begin({ runId: "run-1", chatId: "chat-1", origin: "renderer" });
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    await harness.manager.runSubscribe("host_a", { chatId: "chat-1" }, 0, "window-1");
    await settle();
    let release!: () => void;
    host.endGate = (path) =>
      path === "/chats/chat-1/runs/current/events"
        ? new Promise<void>((resolve) => {
            release = resolve;
          })
        : undefined;
    host.runs.publish("run-1", "chat:done", { chat: { messages: [] } });
    await settle();
    assert.equal(last(harness.events("host_a"))?.type, "run.ended");

    // Run 2 is announced after run 1's terminal frame, before its request settles.
    host.endGate = undefined;
    host.runs.begin({ runId: "run-2", chatId: "chat-1", origin: "renderer" });
    host.runs.publish("run-2", "chat:delta", { delta: "second answer" });
    await host.noteRun("run-2");
    await settle();
    release();
    await settle();

    const next = harness.events("host_a").filter((event) => event.streamId === "run-2");
    assert.match(JSON.stringify(next), /second answer/);
    assert.equal(streamState(harness.frames("host_a")), "streaming");
  } finally {
    harness.close();
  }
});

test("a request admitted by a superseded connection cannot block the reconnected host", async () => {
  const host = new FakeHost("host_a", "Plans");
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    let reject!: (error: unknown) => void;
    host.json = () =>
      new Promise((_resolve, fail) => {
        reject = fail;
      });
    const held = harness.manager.call("host_a", { operation: "summaries" });
    await settle();

    const okServer = host.server;
    host.server = () => {
      throw new PeerTransportError("unavailable");
    };
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    host.server = okServer;
    harness.manager.wake();
    await harness.advance(PEER_WAKE_COALESCE_MS);
    const reconnected = harness.status("host_a");
    assert.equal(reconnected.state.kind, "connected");

    reject(new PeerTransportError("authentication_required", 401));
    const outcome = await held;
    assert.equal(
      !outcome.ok && outcome.error.code,
      "authentication_required",
      "the caller still learns why",
    );
    await harness.advance(60_000);
    assert.equal(harness.status("host_a").state.kind, "connected");
    assert.equal(harness.status("host_a").generation, reconnected.generation);

    // The same failure on the current connection does block it.
    host.json = async () => {
      throw new PeerTransportError("authentication_required", 401);
    };
    await harness.manager.call("host_a", { operation: "summaries" });
    assert.deepEqual(harness.status("host_a").state, { kind: "blocked", reason: "auth" });
  } finally {
    harness.close();
  }
});

/** The SSE frames a host wrote on one path, as sent. */
function sseFrames(host: FakeHost, path: string): string[] {
  return host.written
    .filter((entry) => entry.path === path)
    .map((entry) => entry.chunk)
    .join("")
    .split("\n\n")
    .filter((frame) => frame.length > 0)
    .map((frame) => `${frame}\n\n`);
}

/** A host with more chats than one Mac keeps; chat-i was last active at 10,000 + i. */
function crowdedHost(id: string, chats: number): FakeHost {
  const host = new FakeHost(id, "Crowded");
  host.state.current = {
    ...host.state.current,
    summaries: Array.from({ length: chats }, (_, index) =>
      summary(`chat-${index}`, `Chat ${index} on ${id}`, 10_000 + index),
    ),
  };
  return host;
}

for (const hostCount of [1, 5, 10]) {
  test(`${hostCount} crowded host(s) each cost one bounded snapshot and keep only their newest chats`, async () => {
    const chats = PEER_FEED_MAX_CHATS + 500;
    const hosts = Array.from({ length: hostCount }, (_, index) =>
      crowdedHost(`host_${index}`, chats),
    );
    const harness = setup(hosts);
    try {
      await harness.manager.whenReady();
      await settle();
      const newest = new Set(
        Array.from({ length: PEER_FEED_MAX_CHATS }, (_, index) => `chat-${chats - 1 - index}`),
      );
      const perHostBytes = new Set<number>();
      for (const host of hosts) {
        // The sidebar is built from the feed alone: no transcript or list reads.
        assert.deepEqual(host.traffic(), ["EVENTS /host/events"]);
        const snapshot = harness.manager.feedSnapshot(host.id);
        assert.ok(snapshot);
        assert.equal(snapshot.summaries.length, PEER_FEED_MAX_CHATS);
        assert.ok(
          snapshot.summaries.every((row) => newest.has(row.id)),
          "the oldest chats are the ones left out",
        );
        // One reset reaches the windows per host, however many hosts there are.
        const resets = harness.feed(host.id).filter((message) => message.change.type === "reset");
        assert.equal(resets.length, 1);

        const frames = sseFrames(host, "/host/events").filter((frame) =>
          frame.includes("event: snapshot"),
        );
        const bytes = frames.map((frame) => Buffer.byteLength(frame));
        // Every snapshot frame fits the chunk budget plus its envelope, far
        // inside the transport's 1 MiB frame limit, and only the last has an id.
        assert.ok(frames.length > 1, "a crowded host's snapshot is split");
        for (const size of bytes)
          assert.ok(size <= AIDEN_REMOTE_HOST_FEED_SNAPSHOT_CHUNK_BYTES + 4_096, `${size}`);
        assert.deepEqual(
          frames.map((frame) => frame.startsWith("id: ")),
          frames.map((_, index) => index === frames.length - 1),
        );
        perHostBytes.add(bytes.reduce((sum, size) => sum + size, 0));
      }
      // A host's wire cost does not depend on how many other hosts are paired.
      assert.equal(perHostBytes.size, 1);
    } finally {
      harness.close();
    }
  });

  test(`one wake checks ${hostCount} healthy host(s) without reopening feeds`, async () => {
    const hosts = Array.from(
      { length: hostCount },
      (_, index) => new FakeHost(`host_${index}`, `Chat ${index}`),
    );
    const off = new FakeHost("host_off", "Off");
    const harness = setup(
      [...hosts, off],
      [...hosts.map((host) => stored(host.id)), stored(off.id, false)],
    );
    try {
      await harness.manager.whenReady();
      await settle();
      for (const host of hosts) host.calls.length = 0;
      // Sleep, unlock and a network change land together.
      harness.manager.wake();
      await harness.advance(100);
      harness.manager.wake();
      harness.manager.wake();
      await harness.advance(PEER_WAKE_COALESCE_MS);
      const requests = hosts.flatMap((host) => host.calls);
      assert.equal(requests.length, hostCount, requests.join("\n"));
      for (const host of hosts) {
        assert.equal(host.calls.length, 1, host.calls.join("\n"));
        assert.equal(host.calls[0], "GET /server");
        // The existing feed remained live without reading a new snapshot.
        assert.equal(
          harness.feed(host.id).filter((message) => message.change.type === "reset").length,
          1,
        );
        assert.equal(harness.status(host.id).state.kind, "connected");
      }
      assert.deepEqual(off.calls, []);
    } finally {
      harness.close();
    }
  });
}

for (const timing of ["early", "delayed", "slow"] as const) {
  test(`cold LAN automatically learns its alternate without replacing the feed (${timing} discovery)`, async () => {
    const host = new FakeHost("host_discovery", "Cold discovery");
    const record = { ...stored(host.id), endpoint: "https://studio.local/api/aiden/v1" };
    const alternate = {
      endpoint: "https://studio.tail123.ts.net/api/aiden/v1",
      serverSpkiSha256: record.serverSpkiSha256,
    };
    let discovered = false;
    let lanDown = false;
    const attempted: string[] = [];
    host.server = () => ({
      protocolVersion: 1,
      instanceId: host.id,
      capabilities: CAPABILITIES,
      features: [...FEATURES, "peer-routes-v1"],
      peerRoutes: discovered ? [alternate] : [],
    });
    const harness = setup([host], [record], (server, trust) => {
      const client = server.client();
      return {
        ...client,
        json: async (input) => {
          attempted.push(trust.endpoint);
          if (lanDown && trust.endpoint === record.endpoint)
            throw new PeerTransportError("unavailable");
          return client.json(input);
        },
      };
    });
    try {
      await harness.manager.whenReady();
      await settle();
      const generation = harness.status(host.id).generation;
      const stream = host.streams("/host/events")[0]!;
      assert.equal(harness.status(host.id).feed, "live");
      await harness.advance(24_999);
      assert.equal(host.calls.filter((call) => call === "GET /server").length, 1);
      if (timing === "slow") {
        await harness.advance(1);
        assert.equal(
          (await harness.registry.list())[0]!.routes?.some((route) => route.kind === "tailscale"),
          false,
        );
        assert.equal(host.calls.filter((call) => call === "GET /server").length, 2);
        await harness.advance(5_000);
        discovered = true;
        await harness.advance(69_999);
        assert.equal(host.calls.filter((call) => call === "GET /server").length, 2);
        await harness.advance(1);
      } else {
        discovered = true;
        await harness.advance(timing === "delayed" ? 40_000 : 1);
      }
      const expectedReads = timing === "slow" ? 3 : 2;
      assert.equal(
        (await harness.registry.list())[0]!.routes?.some((route) => route.kind === "tailscale"),
        true,
      );
      assert.equal(harness.status(host.id).generation, generation);
      assert.equal(host.streams("/host/events")[0], stream);
      assert.equal(host.calls.filter((call) => call === "GET /server").length, expectedReads);
      await harness.advance(300_000);
      assert.equal(
        host.calls.filter((call) => call === "GET /server").length,
        expectedReads,
        "discovery never becomes idle polling",
      );
      lanDown = true;
      harness.manager.wake();
      await harness.advance(PEER_WAKE_COALESCE_MS);
      await harness.advance(3_000);
      assert.equal(harness.status(host.id).state.kind, "connected");
      assert.equal(harness.status(host.id).feed, "live");
      assert.equal((await harness.registry.list())[0]!.activeRouteKind, "tailscale");
      assert.equal(last(attempted), alternate.endpoint);
    } finally {
      harness.close();
    }
  });
}

for (const disableAt of [0, 25_000])
  test(`disabling a cold LAN connection at ${disableAt} cancels remaining discovery reads`, async () => {
    const host = new FakeHost("host_disabled_discovery", "Disabled discovery");
    host.server = () => ({
      protocolVersion: 1,
      instanceId: host.id,
      capabilities: CAPABILITIES,
      features: [...FEATURES, "peer-routes-v1"],
      peerRoutes: [],
    });
    const harness = setup(
      [host],
      [{ ...stored(host.id), endpoint: "https://studio.local/api/aiden/v1" }],
    );
    try {
      await harness.manager.whenReady();
      await settle();
      assert.equal(harness.status(host.id).state.kind, "connected");
      await harness.advance(disableAt);
      await harness.manager.setEnabled(host.id, false);
      await harness.advance(120_000);
      assert.equal(host.calls.filter((call) => call === "GET /server").length, disableAt ? 2 : 1);
      assert.equal(harness.status(host.id).state.kind, "disabled");
    } finally {
      harness.close();
    }
  });

test("unavailable alternate discovery stops after its two bounded collection reads", async () => {
  const host = new FakeHost("host_no_alternate", "No alternate");
  host.server = () => ({
    protocolVersion: 1,
    instanceId: host.id,
    capabilities: CAPABILITIES,
    features: [...FEATURES, "peer-routes-v1"],
    peerRoutes: [],
  });
  const harness = setup(
    [host],
    [{ ...stored(host.id), endpoint: "https://studio.local/api/aiden/v1" }],
  );
  try {
    await harness.manager.whenReady();
    await settle();
    await harness.advance(25_000);
    await harness.advance(75_000);
    assert.equal(host.calls.filter((call) => call === "GET /server").length, 3);
    await harness.advance(600_000);
    assert.equal(host.calls.filter((call) => call === "GET /server").length, 3);
    assert.equal(harness.status(host.id).feed, "live");
    assert.equal(
      (await harness.registry.list())[0]!.routes?.some((route) => route.kind === "tailscale"),
      false,
    );
  } finally {
    harness.close();
  }
});

test("a registry change during a preferred-route check keeps one backed-off check chain per generation", async () => {
  const timers = new FakeTimers(1_000_000);
  const view: PeerHostView = {
    id: "host_route_check",
    name: "Route check",
    enabled: true,
    state: "connected",
    features: ["peer-routes-v1"],
    capabilities: [],
    routes: [
      { id: "route_lan", kind: "lan", origin: "learned", active: false },
      { id: "route_tailscale", kind: "tailscale", origin: "paired", active: true },
    ],
    activeRouteKind: "tailscale",
    hasSuppressedRoutes: false,
  };
  let notifyChanged = () => {};
  let checks = 0;
  const routePolicy = new PeerRoutePolicy();
  const inFlight: Array<() => void> = [];
  const finishChecks = () => {
    for (const finish of inFlight.splice(0)) finish();
  };
  const registry: PeerManagerRegistry = {
    routePolicy,
    list: async () => [view],
    connect: async () => view,
    request: async () => {
      throw new Error("unused");
    },
    setEnabled: async () => undefined,
    remove: async () => undefined,
    onChanged: (listener) => {
      notifyChanged = listener;
      return () => undefined;
    },
    attachConnectionState: () => undefined,
    preferReachableRoute: () => {
      checks += 1;
      return new Promise<boolean>((resolve) => {
        inFlight.push(() => {
          routePolicy.recordUnreachable("host_route_check");
          resolve(false);
        });
      });
    },
  };
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    timers,
    now: () => timers.now,
    random: () => 0.5,
  });
  try {
    await manager.whenReady();
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "connected");

    timers.advance(60_000);
    await settle();
    assert.equal(checks, 1);
    // A grant refresh or learned route lands while the probe is still running.
    notifyChanged();
    await settle();
    finishChecks();
    await settle();

    for (const [delay, expected] of [
      [120_000, 2],
      [240_000, 3],
      [480_000, 4],
    ] as const) {
      timers.advance(delay - 1);
      await settle();
      assert.equal(checks, expected - 1);
      timers.advance(1);
      await settle();
      assert.equal(checks, expected);
      finishChecks();
      await settle();
    }
  } finally {
    manager.close();
  }
});

test("a paired private-CA .local host retries TLS collisions via backoff, Reconnect, wake and local feed resume without concurrent loops, while /server instance mismatches stay terminal", async (t) => {
  const { X509Certificate } = await import("node:crypto");
  const { loadOrCreateAidenRemoteTlsIdentity } = await import("./aiden-remote-tls-identity.js");

  const tlsDir = await temporaryDirectory(t, "aiden-mgr-lan-ca-");
  const identity = await loadOrCreateAidenRemoteTlsIdentity({
    directory: tlsDir,
    hostnames: ["studio.local"],
  });
  const caCertificateDerBase64 = new X509Certificate(identity.caCertificate).raw.toString("base64");
  const lanRecord = (id: string): StoredPeerHost => ({
    ...stored(id),
    endpoint: "https://studio.local:7319/api/aiden/v1",
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64,
  });
  const tlsIdentityCollision = () =>
    new PeerTransportError("identity_changed", undefined, undefined, "tls", {
      identitySource: "tls",
    });

  // 1. Fails TLS once, then recovers via scheduled backoff, explicit Reconnect, and wake() separately.
  for (const recovery of ["backoff", "reconnect", "wake"] as const) {
    const host = new FakeHost("host_lan", "Studio LAN");
    let rejectTls = true;
    const harness = setup([host], [lanRecord(host.id)], (server) => {
      const inner = server.client();
      return {
        ...inner,
        json: async (input) => {
          if (rejectTls) throw tlsIdentityCollision();
          return inner.json(input);
        },
      };
    });
    try {
      await harness.manager.whenReady();
      await settle();
      assert.equal(harness.status("host_lan").state.kind, "backoff", recovery);
      assert.equal(harness.status("host_lan").failure, "tls", recovery);
      assert.equal(host.calls.length, 0, "TLS failure occurred before any HTTP request");

      rejectTls = false;
      if (recovery === "backoff") {
        await harness.advance(PEER_BACKOFF_STEPS_MS[0] - 1);
        assert.equal(harness.status("host_lan").state.kind, "backoff");
        await harness.advance(1);
      } else if (recovery === "reconnect") {
        await harness.manager.reconnect("host_lan");
        await settle();
      } else {
        harness.manager.wake();
        await harness.advance(PEER_WAKE_COALESCE_MS);
      }
      assert.equal(harness.status("host_lan").state.kind, "connected", recovery);
      assert.equal(harness.status("host_lan").feed, "live", recovery);
      assert.equal(harness.status("host_lan").failure, undefined, recovery);
    } finally {
      harness.close();
    }
  }

  // 2. Persistent TLS rejection backs off 3/4/8/16/30s without concurrent retry loops.
  {
    const host = new FakeHost("host_persistent", "Persistent collision");
    let attempts = 0;
    let inFlight = 0;
    let maxInFlight = 0;
    const harness = setup([host], [lanRecord(host.id)], () => ({
      json: async () => {
        attempts += 1;
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        try {
          await new Promise((resolve) => setImmediate(resolve));
          throw tlsIdentityCollision();
        } finally {
          inFlight -= 1;
        }
      },
      events: async () => {
        throw tlsIdentityCollision();
      },
    }));
    try {
      await harness.manager.whenReady();
      await settle();
      const delays: number[] = [];
      for (let step = 0; step < 6; step += 1) {
        const current = harness.status("host_persistent");
        assert.equal(current.state.kind, "backoff");
        assert.equal(current.failure, "tls");
        const delay = (current.state as { retryAt: number }).retryAt - harness.timers.now;
        delays.push(delay);
        await harness.advance(delay - 1);
        assert.equal(attempts, step + 1, "no retry fires early or in a concurrent loop");
        await harness.advance(1);
      }
      assert.deepEqual(delays, [...PEER_BACKOFF_STEPS_MS, 30_000]);
      assert.equal(attempts, 7);
      assert.equal(maxInFlight, 1, "never more than one connection attempt in flight");
    } finally {
      harness.close();
    }
  }

  // 3. Pre-HTTP TLS rejection on a mutation is NOT outcome_unknown, makes no reconcile/replay, and wake/feed TLS failures recover.
  {
    const host = new FakeHost("host_ops", "Operations");
    let rejectUnaryTls = false;
    let rejectStreamTls = false;
    const harness = setup([host], [lanRecord(host.id)], (server) => {
      const inner = server.client();
      return {
        json: async (input) => {
          if (rejectUnaryTls) throw tlsIdentityCollision();
          return inner.json(input);
        },
        events: async (input, onFrame) => {
          if (rejectStreamTls) throw tlsIdentityCollision();
          return inner.events(input, onFrame);
        },
      };
    });
    try {
      await harness.manager.whenReady();
      await settle();
      assert.equal(harness.status("host_ops").state.kind, "connected");
      const callsBeforeSend = host.calls.length;

      // A pre-HTTP TLS rejection on a mutation must report identity_changed, never outcome_unknown.
      rejectUnaryTls = true;
      const sendOutcome = await harness.manager.call("host_ops", {
        operation: "send",
        resourceId: "chat-1",
        idempotencyKey: "key-send-00000000001",
        body: { text: "Do not mark unknown" },
      });
      assert.deepEqual(sendOutcome, {
        ok: false,
        error: {
          code: "identity_changed",
          message: new PeerTransportError("identity_changed").message,
        },
      });
      assert.equal(
        host.calls.length,
        callsBeforeSend,
        "no HTTP mutation, reconcile read or replay reached the host",
      );
      assert.equal(
        harness.status("host_ops").state.kind,
        "connected",
        "a single failed unary socket does not block the host",
      );

      // A wake probe hitting a .local TLS collision moves the host to backoff (not blocked), then recovers.
      harness.manager.wake();
      await harness.advance(PEER_WAKE_COALESCE_MS);
      assert.equal(harness.status("host_ops").state.kind, "backoff");
      assert.equal(harness.status("host_ops").failure, "tls");
      rejectUnaryTls = false;
      await harness.advance(PEER_BACKOFF_STEPS_MS[0]);
      assert.equal(harness.status("host_ops").state.kind, "connected");
      assert.equal(harness.status("host_ops").feed, "live");

      // A dropped feed hitting a .local TLS collision on reopen retries locally without dropping the host supervisor and resumes from its cursor.
      await harness.advance(PEER_STABLE_MS);
      rejectStreamTls = true;
      host.streams("/host/events")[0]!.drop();
      await settle();
      assert.equal(harness.status("host_ops").state.kind, "connected");
      assert.equal(harness.status("host_ops").feed, "syncing");
      await harness.advance(250);
      assert.equal(harness.status("host_ops").state.kind, "connected");
      assert.equal(harness.status("host_ops").feed, "syncing");
      rejectStreamTls = false;
      await harness.advance(500);
      assert.equal(harness.status("host_ops").state.kind, "connected");
      assert.equal(harness.status("host_ops").feed, "live");
    } finally {
      harness.close();
    }
  }

  // 4. Authenticated /server instance mismatches during connect() and wake probe() stay terminal with zero retry traffic.
  {
    const initialMismatch = new FakeHost("host_connect_mismatch", "Wrong install at connect");
    initialMismatch.server = () => ({
      protocolVersion: 1,
      instanceId: "another_installation",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    const probeMismatch = new FakeHost("host_probe_mismatch", "Wrong install on wake");
    const harness = setup(
      [initialMismatch, probeMismatch],
      [lanRecord(initialMismatch.id), lanRecord(probeMismatch.id)],
    );
    try {
      await harness.manager.whenReady();
      await settle();
      assert.deepEqual(harness.status(initialMismatch.id).state, {
        kind: "blocked",
        reason: "identity_changed",
      });
      assert.equal(harness.status(probeMismatch.id).state.kind, "connected");

      // Swap the second host's instanceId before a wake probe.
      probeMismatch.server = () => ({
        protocolVersion: 1,
        instanceId: "replaced_on_wake",
        capabilities: CAPABILITIES,
        features: FEATURES,
      });
      harness.manager.wake();
      await harness.advance(PEER_WAKE_COALESCE_MS);
      assert.deepEqual(harness.status(probeMismatch.id).state, {
        kind: "blocked",
        reason: "identity_changed",
      });

      const connectCalls = initialMismatch.calls.length;
      const probeCalls = probeMismatch.calls.length;
      await harness.manager.reconnect(initialMismatch.id);
      await harness.manager.reconnect(probeMismatch.id);
      harness.manager.wake();
      await harness.advance(10 * 60_000);
      assert.equal(
        initialMismatch.calls.length,
        connectCalls,
        "connect instance mismatch makes no retry traffic",
      );
      assert.equal(
        probeMismatch.calls.length,
        probeCalls,
        "probe instance mismatch makes no retry traffic",
      );
    } finally {
      harness.close();
    }
  }

  // 5. A standalone PeerManagerRegistry stub also distinguishes TLS-sourced LAN failures from instance mismatches.
  {
    const timers = new FakeTimers(1_000_000);
    const lanView: PeerHostView = {
      id: "host_stub_lan",
      name: "Stub LAN",
      enabled: true,
      state: "disconnected",
      features: [],
      capabilities: [],
      routes: [{ id: "route_lan", kind: "lan", origin: "paired", active: true }],
    };
    let connectMode: "tls" | "ok" | "instance" = "tls";
    const stubRegistry: PeerManagerRegistry = {
      list: async () => [lanView],
      connect: async () => {
        if (connectMode === "tls") throw tlsIdentityCollision();
        if (connectMode === "instance") {
          throw new PeerTransportError("identity_changed", undefined, undefined, undefined, {
            identitySource: "instance",
          });
        }
        return { ...lanView, state: "connected", activeRouteKind: "lan" };
      },
      request: async () => ({}),
      setEnabled: async () => undefined,
      remove: async () => undefined,
      onChanged: () => () => undefined,
      attachConnectionState: () => undefined,
    };
    const stubManager = new PeerHostManager({
      registry: stubRegistry,
      broadcast: () => undefined,
      timers,
      now: () => timers.now,
      random: () => 0.5,
    });
    try {
      await stubManager.whenReady();
      await settle();
      assert.equal(stubManager.statuses()[0]?.state.kind, "backoff");
      assert.equal(stubManager.statuses()[0]?.failure, "tls");
      connectMode = "ok";
      await stubManager.reconnect("host_stub_lan");
      await settle();
      assert.equal(stubManager.statuses()[0]?.state.kind, "connected");

      connectMode = "instance";
      // Force a fresh connect via setEnabled cycle on stub.
      await stubManager.setEnabled("host_stub_lan", false);
      await stubManager.setEnabled("host_stub_lan", true);
      await settle();
      assert.deepEqual(stubManager.statuses()[0]?.state, {
        kind: "blocked",
        reason: "identity_changed",
      });
    } finally {
      stubManager.close();
    }
  }
});

test("real-TLS key rotation on a paired .local LAN host keeps rejecting while retrying until explicitly re-paired", async (t) => {
  const { PeerLanAddresses } = await import("./peer-lan-addresses.js");
  const { PeerBootstrapTransport } = await import("./peer-bootstrap-transport.js");
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");

  const host = await startPeerTestHost({ lanHostname: "studio-real.local" });
  const timers = new FakeTimers(1_000_000);
  const lanAddresses = new PeerLanAddresses((hostname, options, callback) => {
    assert.equal(hostname, "studio-real.local");
    if (options.all) callback(null, [{ address: "127.0.0.1", family: 4 }]);
    else callback(null, "127.0.0.1", 4);
  });
  let saved: StoredPeerHost[] = [];
  const registry = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(saved),
      save: async (next) => {
        saved = structuredClone(next);
      },
    },
    localInstanceId: async () => "install_travel",
    deviceName: "Travel MacBook",
    clientVersion: "0.66.0",
    platform: "mac",
    lanAddresses,
    bootstrap: (session) => new PeerBootstrapTransport({ ...session, ca: host.caPem }),
  });
  await registry.pairWithSetupCode({
    endpoint: host.lanAddressEndpoint,
    code: host.openSetupCode("lan"),
    instanceId: host.instanceId,
  });
  lanAddresses.forget(host.instanceId);

  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    now: () => timers.now,
    random: () => 0.5,
    timers,
  });
  t.after(async () => {
    manager.close();
    registry.close();
    await host.close();
  });

  const waitState = async (predicate: () => boolean) => {
    for (let i = 0; i < 200 && !predicate(); i += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.ok(predicate());
  };

  await waitState(() => manager.statuses()[0]?.state.kind === "connected");
  const originalPin = saved[0]!.serverSpkiSha256;

  // Rotate the LAN host's leaf key: the .local supervisor backs off and keeps rejecting the new key without trusting it.
  await host.rotateLeaf();
  const receivedAfterRotate = host.received.length;
  manager.wake();
  timers.advance(PEER_WAKE_COALESCE_MS);
  await waitState(() => manager.statuses()[0]?.state.kind === "backoff");
  assert.equal(manager.statuses()[0]?.failure, "tls");

  await manager.reconnect(host.instanceId);
  await waitState(() => manager.statuses()[0]?.state.kind === "backoff");
  assert.equal(
    saved[0]!.serverSpkiSha256,
    originalPin,
    "retrying never re-pins a private-CA LAN key",
  );
  assert.equal(
    host.received.length,
    receivedAfterRotate,
    "rejected TLS retries send no HTTP requests or credentials",
  );

  // Re-pairing replaces the pin and restores supervision.
  await registry.pairWithSetupCode(
    {
      endpoint: host.lanAddressEndpoint,
      code: host.openSetupCode("lan"),
      instanceId: host.instanceId,
    },
    undefined,
    { replaceHostId: host.instanceId },
  );
  await manager.reconnect(host.instanceId, { repaired: true });
  await waitState(() => manager.statuses()[0]?.state.kind === "connected");
  assert.equal(saved[0]!.serverSpkiSha256, host.serverSpkiSha256());
});

test("onSupervisingChange tracks supervisor transitions between 0 and active hosts", async () => {
  const host = new FakeHost("host_a", "Plans");
  let saved = [stored("host_a", false)];
  const registry = new PeerHostRegistry({
    storage: {
      load: async () => saved,
      save: async (next) => {
        saved = next;
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => host.client(),
    bootstrap: () => ({
      observedSpki: undefined,
      json: async () => {
        throw new PeerTransportError("identity_changed");
      },
    }),
  });
  const transitions: number[] = [];
  const timers = new FakeTimers(1_000_000);
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    onSupervisingChange: (count) => transitions.push(count),
    now: () => timers.now,
    random: () => 0.5,
    timers,
  });
  try {
    await manager.whenReady();
    assert.equal(manager.supervising, 0);
    assert.deepEqual(transitions, []);

    await manager.setEnabled("host_a", true);
    await settle();
    assert.equal(manager.supervising, 1);

    await manager.setEnabled("host_a", false);
    await settle();
    assert.equal(manager.supervising, 0);
    assert.deepEqual(transitions, [1, 0]);
  } finally {
    manager.close();
    host.close();
  }
});

test("malformed /server responses report invalid_response and deduplicate sanitized failure diagnostics until recovery", async () => {
  const host = new FakeHost("host_a", "Studio");
  let mode: "malformed" | "dns" | "ok" = "malformed";
  let saved: StoredPeerHost[] = [
    {
      ...stored("host_a", true),
      endpoint: "https://studio.taile1def.ts.net/api/aiden/v1",
    },
  ];
  const registry = new PeerHostRegistry({
    storage: {
      load: async () => saved,
      save: async (next) => {
        saved = next;
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    client: () => {
      const inner = host.client();
      return {
        json: async (input) => {
          if (input.path === "/server" && mode === "malformed") {
            return { protocolVersion: 1, instanceId: "host_a", capabilities: "bad" };
          }
          if (input.path === "/server" && mode === "dns") {
            throw new PeerTransportError("unavailable", undefined, undefined, "dns");
          }
          return inner.json(input);
        },
        events: (input, onFrame) => inner.events(input, onFrame),
      };
    },
  });
  const diagnostics: Array<import("./peer-host-manager.js").PeerHostFailureDiagnostic> = [];
  const timers = new FakeTimers(1_000_000);
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    onConnectionFailure: (info) => diagnostics.push(info),
    now: () => timers.now,
    random: () => 0.5,
    timers,
  });
  try {
    await manager.whenReady();
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "backoff");
    assert.equal(manager.statuses()[0]?.failure, "invalid_response");
    assert.deepEqual(diagnostics, [
      {
        phase: "peer-connect",
        failure: "invalid_response",
        blocked: false,
        attempt: 1,
        route: "tailscale",
        errorType: "PeerTransportError",
      },
    ]);

    // A repeated identical backoff failure is deduplicated instead of spamming logs.
    timers.advance(PEER_BACKOFF_STEPS_MS[0]! + 50);
    await settle();
    assert.equal(diagnostics.length, 1);

    // A different failure category emits a fresh diagnostic record.
    mode = "dns";
    timers.advance(PEER_BACKOFF_STEPS_MS[1]! + 50);
    await settle();
    assert.equal(manager.statuses()[0]?.failure, "dns");
    assert.equal(diagnostics.length, 2);
    assert.equal(diagnostics[1]?.failure, "dns");

    // Once the host connects and goes live, failure deduplication resets.
    mode = "ok";
    await manager.reconnect("host_a");
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "connected");
    assert.equal(manager.statuses()[0]?.feed, "live");
    assert.equal(manager.statuses()[0]?.failure, undefined);
  } finally {
    manager.close();
    host.close();
  }
});

test("transient host feed errors and non-capped EOF retry locally from cursor without aborting sibling run or bot streams", async () => {
  const timers = new FakeTimers(1_000_000);
  const view: PeerHostView = {
    id: "host_a",
    name: "Studio",
    enabled: true,
    state: "connected",
    features: [...FEATURES, "bot-durable-session-v1"],
    capabilities: [...CAPABILITIES, "bot:read", "bot:write"],
    activeRouteKind: "lan",
  };
  interface ControlledStream {
    path: string;
    lastEventId?: string;
    aborted: boolean;
    onFrame?: (frame: string) => void;
    onActivity?: () => void;
    resolve(end: PeerStreamEnd): void;
    reject(error: unknown): void;
  }
  const streams: ControlledStream[] = [];
  const runStates: PeerRunFrameMessage[] = [];
  const botMessages: Array<{ kind: string; state?: string }> = [];
  const snapshot = (sequence: number) =>
    `id: epoch_1:${sequence}\nevent: snapshot\ndata: ${JSON.stringify({
      protocolVersion: 1,
      streamId: "host",
      sequence,
      timestamp: new Date(1_000).toISOString(),
      type: "snapshot",
      terminal: false,
      payload: {
        epoch: "epoch_1",
        sequence,
        summaries: [],
        runs: [],
        workspaces: [],
        bots: [],
      },
    })}`;

  const registry: PeerManagerRegistry = {
    list: async () => [view],
    connect: async () => view,
    probe: async () => undefined,
    request: (
      _id: string,
      input: Omit<PeerRequest, "credential">,
      onFrame?: (frame: string) => void,
    ) =>
      new Promise<unknown>((resolve, reject) => {
        const entry: ControlledStream = {
          path: input.path,
          lastEventId: input.lastEventId,
          aborted: false,
          onFrame,
          onActivity: input.onActivity,
          resolve,
          reject,
        };
        input.signal?.addEventListener("abort", () => {
          entry.aborted = true;
          reject(new PeerTransportError("unavailable"));
        });
        streams.push(entry);
        input.onOpen?.();
      }),
    setEnabled: async () => undefined,
    remove: async () => undefined,
    onChanged: () => () => undefined,
    attachConnectionState: () => undefined,
  };

  const manager = new PeerHostManager({
    registry,
    broadcast: (channel, payload) => {
      if (channel === PEER_RUN_FRAME_CHANNEL) runStates.push(payload as PeerRunFrameMessage);
      if (channel === PEER_BOT_SESSION_CHANNEL)
        botMessages.push(payload as { kind: string; state?: string });
    },
    timers,
    now: () => timers.now,
    random: () => 0.5,
  });

  try {
    await manager.whenReady();
    await settle();
    const feed0 = streams.find((s) => s.path === "/host/events")!;
    assert.ok(feed0);
    // Deliver a complete snapshot so cursor is established.
    feed0.onFrame?.(snapshot(1));
    await settle();
    assert.equal(manager.statuses()[0]?.feed, "live");

    // Open sibling run stream and bot session stream.
    await manager.runSubscribe("host_a", { runId: "run-1" }, 0, "win-1");
    await manager.botSessionSubscribe("host_a", "bot-1", "win-1");
    await settle();
    const runStream = streams.find((s) => s.path === "/runs/run-1/events")!;
    const botStream = streams.find((s) => s.path === "/bots/bot-1/session/events")!;
    assert.ok(runStream && botStream);
    assert.equal(streamState(runStates), "streaming");
    assert.equal(last(botMessages.filter((m) => m.kind === "state"))?.state, "streaming");

    // 1. Simulated transient error on /host/events retries locally after 250 ms.
    const genBefore = manager.statuses()[0]!.generation;
    feed0.reject(new PeerTransportError("unavailable"));
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "connected");
    assert.equal(manager.statuses()[0]?.generation, genBefore);
    assert.equal(manager.statuses()[0]?.feed, "syncing");
    assert.equal(runStream.aborted, false, "sibling run stream survives transient feed error");
    assert.equal(botStream.aborted, false, "sibling bot stream survives transient feed error");
    assert.equal(streamState(runStates), "streaming");
    assert.equal(last(botMessages.filter((m) => m.kind === "state"))?.state, "streaming");

    timers.advance(PEER_FEED_BACKOFF_STEPS_MS[0] - 1);
    await settle();
    assert.equal(streams.filter((s) => s.path === "/host/events").length, 1);
    timers.advance(1);
    await settle();
    const feed1 = streams.filter((s) => s.path === "/host/events")[1]!;
    assert.ok(feed1);
    assert.equal(feed1.lastEventId, "epoch_1:1", "resumes from cursor");
    assert.equal(manager.statuses()[0]?.feed, "live");

    // 2. An accept-then-close feed advances the backoff: opening without a frame
    // does not reset the retry counter, so the next retry is 500 ms, not 250 ms.
    feed1.resolve({ reason: "eof" });
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "connected");
    assert.equal(manager.statuses()[0]?.feed, "syncing");
    assert.equal(runStream.aborted, false);
    assert.equal(botStream.aborted, false);
    timers.advance(PEER_FEED_BACKOFF_STEPS_MS[1] - 1);
    await settle();
    assert.equal(streams.filter((s) => s.path === "/host/events").length, 2);
    timers.advance(1);
    await settle();
    const feed2 = streams.filter((s) => s.path === "/host/events")[2]!;
    assert.ok(feed2);
    assert.equal(feed2.lastEventId, "epoch_1:1");
    assert.equal(manager.statuses()[0]?.feed, "live");

    // 3. A real frame resets the counter; the following failure retries at 250 ms again.
    feed2.onFrame?.(snapshot(2));
    await settle();
    feed2.reject(new PeerTransportError("unavailable"));
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "connected");
    timers.advance(PEER_FEED_BACKOFF_STEPS_MS[0] - 1);
    await settle();
    assert.equal(streams.filter((s) => s.path === "/host/events").length, 3);
    timers.advance(1);
    await settle();
    const feed3 = streams.filter((s) => s.path === "/host/events")[3]!;
    assert.ok(feed3);
    assert.equal(feed3.lastEventId, "epoch_1:2");
    assert.equal(manager.statuses()[0]?.feed, "live");
  } finally {
    manager.close();
  }
});

test("a dead host feed goes offline, marks rows stale, reports diagnostics and retries on host backoff within the bounded window", async () => {
  const timers = new FakeTimers(1_000_000);
  const view: PeerHostView = {
    id: "host_dead",
    name: "Dead",
    enabled: true,
    state: "connected",
    features: FEATURES,
    capabilities: CAPABILITIES,
    activeRouteKind: "lan",
  };
  interface ControlledStream {
    path: string;
    lastEventId?: string;
    aborted: boolean;
    onFrame?: (frame: string) => void;
    resolve(end: PeerStreamEnd): void;
    reject(error: unknown): void;
  }
  const streams: ControlledStream[] = [];
  let connects = 0;
  let failFeed = false;
  const diagnostics: Array<{ phase: string; failure: string; blocked: boolean }> = [];
  const snapshot = (sequence: number) =>
    `id: epoch_1:${sequence}\nevent: snapshot\ndata: ${JSON.stringify({
      protocolVersion: 1,
      streamId: "host",
      sequence,
      timestamp: new Date(1_000).toISOString(),
      type: "snapshot",
      terminal: false,
      payload: {
        epoch: "epoch_1",
        sequence,
        summaries: [],
        runs: [],
        workspaces: [],
        bots: [],
      },
    })}`;
  const registry: PeerManagerRegistry = {
    list: async () => [view],
    connect: async () => {
      connects += 1;
      return view;
    },
    probe: async () => undefined,
    request: (
      _id: string,
      input: Omit<PeerRequest, "credential">,
      onFrame?: (frame: string) => void,
    ) =>
      new Promise<unknown>((resolve, reject) => {
        if (failFeed) {
          reject(new PeerTransportError("unavailable"));
          return;
        }
        const entry: ControlledStream = {
          path: input.path,
          lastEventId: input.lastEventId,
          aborted: false,
          onFrame,
          resolve,
          reject,
        };
        input.signal?.addEventListener("abort", () => {
          entry.aborted = true;
          reject(new PeerTransportError("unavailable"));
        });
        streams.push(entry);
        input.onOpen?.();
      }),
    setEnabled: async () => undefined,
    remove: async () => undefined,
    onChanged: () => () => undefined,
    attachConnectionState: () => undefined,
  };
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    timers,
    now: () => timers.now,
    random: () => 0.5,
    onConnectionFailure: (info) => diagnostics.push(info),
  });
  try {
    await manager.whenReady();
    await settle();
    const initial = streams.find((s) => s.path === "/host/events")!;
    assert.ok(initial);
    initial.onFrame?.(snapshot(1));
    await settle();
    assert.equal(manager.statuses()[0]?.feed, "live");
    assert.equal(manager.feedSnapshot("host_dead")?.stale, false);

    // The link is dead: the initial failure plus enough retries to reach the ceiling.
    failFeed = true;
    const started = timers.now;
    initial.reject(new PeerTransportError("unavailable"));
    await settle();
    for (let step = 1; step < PEER_FEED_RETRY_LIMIT; step += 1) {
      assert.equal(manager.statuses()[0]?.state.kind, "connected");
      assert.equal(manager.statuses()[0]?.feed, "syncing");
      assert.equal(manager.statuses()[0]?.stale, false);
      const delay = peerFeedBackoffDelay(step, () => 0.5);
      timers.advance(delay - 1);
      await settle();
      assert.equal(manager.statuses()[0]?.state.kind, "connected");
      timers.advance(1);
      await settle();
    }
    const bounded = PEER_FEED_BACKOFF_STEPS_MS.slice(0, PEER_FEED_RETRY_LIMIT - 1).reduce(
      (sum, step) => sum + step,
      0,
    );
    assert.ok(timers.now - started <= bounded, "dead feed is bounded by the retry ladder");
    const failed = manager.statuses()[0]!;
    assert.equal(failed.state.kind, "backoff");
    assert.equal(failed.feed, "off");
    assert.equal(failed.failure, "unreachable");
    assert.equal(failed.stale, true);
    assert.equal(manager.feedSnapshot("host_dead")?.stale, true);
    assert.equal(
      (failed.state as { retryAt: number }).retryAt - timers.now,
      peerBackoffDelay(1, () => 0.5),
    );
    const lastDiagnostic = diagnostics[diagnostics.length - 1]!;
    assert.equal(lastDiagnostic.phase, "peer-feed");
    assert.equal(lastDiagnostic.failure, "unreachable");
    assert.equal(lastDiagnostic.blocked, false);
    assert.equal(connects, 1);

    // Host-level backoff retries the connection; a fresh snapshot marks rows current again.
    failFeed = false;
    timers.advance((failed.state as { retryAt: number }).retryAt - timers.now);
    await settle();
    assert.equal(connects, 2);
    assert.equal(manager.statuses()[0]?.state.kind, "connected");
    const resumed = streams[streams.length - 1]!;
    resumed.onFrame?.(snapshot(2));
    await settle();
    assert.equal(manager.statuses()[0]?.feed, "live");
    assert.equal(manager.feedSnapshot("host_dead")?.stale, false);
  } finally {
    manager.close();
  }
});

test("blocking errors on /host/events still transition the host supervisor to blocked", async () => {
  for (const [error, expectedReason] of [
    [new PeerTransportError("authentication_required", 401), "auth"],
    [
      new PeerTransportError("identity_changed", undefined, undefined, "tls", {
        identitySource: "instance",
        retryableIdentity: false,
      }),
      "identity_changed",
    ],
    [new PeerTransportError("unsupported_protocol"), "protocol"],
  ] as const) {
    const timers = new FakeTimers(1_000_000);
    const view: PeerHostView = {
      id: "host_block",
      name: "Block",
      enabled: true,
      state: "connected",
      features: FEATURES,
      capabilities: CAPABILITIES,
      activeRouteKind: "tailscale",
    };
    const registry: PeerManagerRegistry = {
      list: async () => [view],
      connect: async () => view,
      request: async () => {
        throw error;
      },
      setEnabled: async () => undefined,
      remove: async () => undefined,
      onChanged: () => () => undefined,
      attachConnectionState: () => undefined,
    };
    const manager = new PeerHostManager({
      registry,
      broadcast: () => undefined,
      timers,
      now: () => timers.now,
      random: () => 0.5,
    });
    try {
      await manager.whenReady();
      await settle();
      assert.deepEqual(manager.statuses()[0]?.state, {
        kind: "blocked",
        reason: expectedReason,
      });
    } finally {
      manager.close();
    }
  }
});

for (const [routeKind, graceMs] of [
  ["lan", PEER_STREAM_LIVENESS_LAN_MS],
  ["tailscale", PEER_STREAM_LIVENESS_TAILSCALE_MS],
] as const) {
  test(`wake recycles only silent SSE streams within ${graceMs} ms on ${routeKind} while active streams stay open`, async () => {
    assert.ok(graceMs > AIDEN_REMOTE_SSE_HEARTBEAT_MS);
    const timers = new FakeTimers(1_000_000);
    const view: PeerHostView = {
      id: "host_wake",
      name: "Wake",
      enabled: true,
      state: "connected",
      features: [...FEATURES, "bot-durable-session-v1"],
      capabilities: [...CAPABILITIES, "bot:read", "bot:write"],
      activeRouteKind: routeKind,
    };
    interface OpenReq {
      path: string;
      aborted: boolean;
      onActivity?: () => void;
    }
    const requests: OpenReq[] = [];
    let probes = 0;

    const registry: PeerManagerRegistry = {
      list: async () => [view],
      connect: async () => view,
      probe: async () => {
        probes += 1;
      },
      request: (_id: string, input: Omit<PeerRequest, "credential">) =>
        new Promise<unknown>((_resolve, reject) => {
          const req: OpenReq = {
            path: input.path,
            aborted: false,
            onActivity: input.onActivity,
          };
          input.signal?.addEventListener("abort", () => {
            req.aborted = true;
            reject(new PeerTransportError("unavailable"));
          });
          requests.push(req);
          input.onOpen?.();
        }),
      setEnabled: async () => undefined,
      remove: async () => undefined,
      onChanged: () => () => undefined,
      attachConnectionState: () => undefined,
    };

    const manager = new PeerHostManager({
      registry,
      broadcast: () => undefined,
      timers,
      now: () => timers.now,
      random: () => 0.5,
    });

    try {
      await manager.whenReady();
      await settle();
      await manager.runSubscribe("host_wake", { runId: "run-1" }, 0, "win-1");
      await manager.botSessionSubscribe("host_wake", "bot-1", "win-1");
      await settle();

      const feedReq = requests.find((r) => r.path === "/host/events")!;
      const runReq = requests.find((r) => r.path === "/runs/run-1/events")!;
      const botReq = requests.find((r) => r.path === "/bots/bot-1/session/events")!;
      assert.ok(feedReq && runReq && botReq);

      const genBefore = manager.statuses()[0]!.generation;
      manager.wake();
      timers.advance(PEER_WAKE_COALESCE_MS);
      await settle();
      assert.equal(probes, 1);

      // A live quiet stream gets its real 15 s heartbeat during the grace window;
      // feed and bot stay silent throughout.
      timers.advance(AIDEN_REMOTE_SSE_HEARTBEAT_MS - 1);
      await settle();
      assert.equal(feedReq.aborted, false, "nothing recycles before the heartbeat");
      timers.advance(1);
      runReq.onActivity?.();
      await settle();
      timers.advance(graceMs - AIDEN_REMOTE_SSE_HEARTBEAT_MS - 1);
      await settle();
      assert.equal(feedReq.aborted, false, "nothing recycles before grace window expires");
      assert.equal(botReq.aborted, false);
      assert.equal(runReq.aborted, false);

      timers.advance(1);
      await settle();
      assert.equal(feedReq.aborted, true, "silent host feed recycled");
      assert.equal(botReq.aborted, true, "silent bot session stream recycled");
      assert.equal(runReq.aborted, false, "active run stream stayed open");
      assert.equal(manager.statuses()[0]?.state.kind, "connected");
      assert.equal(
        manager.statuses()[0]?.generation,
        genBefore,
        "host supervisor stayed connected without teardown",
      );
      // Recycled streams reopen after the jittered delay, not in a thundering herd.
      const recycleDelay = PEER_RECYCLE_RECONNECT_JITTER_MS / 2;
      assert.equal(requests.filter((r) => r.path === "/host/events").length, 1);
      assert.equal(requests.filter((r) => r.path === "/bots/bot-1/session/events").length, 1);
      timers.advance(recycleDelay - 1);
      await settle();
      assert.equal(requests.filter((r) => r.path === "/host/events").length, 1);
      timers.advance(1);
      await settle();
      assert.equal(requests.filter((r) => r.path === "/host/events").length, 2);
      assert.equal(requests.filter((r) => r.path === "/bots/bot-1/session/events").length, 2);
      assert.equal(requests.filter((r) => r.path === "/runs/run-1/events").length, 1);
    } finally {
      manager.close();
    }
  });
}

test("a stream opening during the wake grace window records activity on open and stays open", async () => {
  const timers = new FakeTimers(1_000_000);
  const view: PeerHostView = {
    id: "host_open",
    name: "Open",
    enabled: true,
    state: "connected",
    features: FEATURES,
    capabilities: CAPABILITIES,
    activeRouteKind: "lan",
  };
  let feedAborted = false;
  let openFeed: (() => void) | undefined;
  const registry: PeerManagerRegistry = {
    list: async () => [view],
    connect: async () => view,
    probe: async () => undefined,
    request: (_id: string, input: Omit<PeerRequest, "credential">) =>
      new Promise<unknown>((_resolve, reject) => {
        input.signal?.addEventListener("abort", () => {
          feedAborted = true;
          reject(new PeerTransportError("unavailable"));
        });
        openFeed = () => input.onOpen?.();
      }),
    setEnabled: async () => undefined,
    remove: async () => undefined,
    onChanged: () => () => undefined,
    attachConnectionState: () => undefined,
  };
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    timers,
    now: () => timers.now,
    random: () => 0.5,
  });
  try {
    await manager.whenReady();
    await settle();
    assert.ok(openFeed, "feed request is registered before opening");
    manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS);
    await settle();
    // The stream accepted its connection 5 s into the grace window, then stayed quiet.
    timers.advance(5_000);
    openFeed?.();
    await settle();
    timers.advance(PEER_STREAM_LIVENESS_LAN_MS - 5_000 - 1);
    await settle();
    assert.equal(feedAborted, false);
    timers.advance(1);
    await settle();
    assert.equal(feedAborted, false, "activity recorded on open protects the new stream");
  } finally {
    manager.close();
  }
});

test("preferred-route checks apply jitter to backoff without shortening cooldown", async () => {
  const timers = new FakeTimers(1_000_000);
  const view: PeerHostView = {
    id: "host_route_jitter",
    name: "Route jitter",
    enabled: true,
    state: "connected",
    features: ["peer-routes-v1"],
    capabilities: [],
    routes: [
      { id: "route_lan", kind: "lan", origin: "learned", active: false },
      { id: "route_tailscale", kind: "tailscale", origin: "paired", active: true },
    ],
    activeRouteKind: "tailscale",
    hasSuppressedRoutes: false,
  };
  const routePolicy = new PeerRoutePolicy();
  let checks = 0;
  const registry: PeerManagerRegistry = {
    routePolicy,
    list: async () => [view],
    connect: async () => view,
    request: async () => {
      throw new Error("unused");
    },
    setEnabled: async () => undefined,
    remove: async () => undefined,
    onChanged: () => () => undefined,
    attachConnectionState: () => undefined,
    preferReachableRoute: async () => {
      checks += 1;
      routePolicy.recordUnreachable("host_route_jitter");
      return false;
    },
  };
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    timers,
    now: () => timers.now,
    random: () => 1,
  });
  try {
    await manager.whenReady();
    await settle();
    // 60 s backoff + 20% jitter.
    timers.advance(72_000 - 1);
    await settle();
    assert.equal(checks, 0);
    timers.advance(1);
    await settle();
    assert.equal(checks, 1);
    // 120 s backoff + 20% jitter.
    timers.advance(144_000 - 1);
    await settle();
    assert.equal(checks, 1);
    timers.advance(1);
    await settle();
    assert.equal(checks, 2);
  } finally {
    manager.close();
  }
});

test("real registry preferred-route checks back off once per failure from 60 s to 30 min, reset on wake, ignore wake failures, and enforce the 5-minute bounced-switch cooldown", async (t) => {
  const { startPeerTestHost } = await import("./peer-pairing-test-host.js");
  const { peerRoute } = await import("./peer-routes.js");
  const fixture = await startPeerTestHost({ lanHostname: "route-backoff.local" });
  t.after(() => fixture.close());
  const timers = new FakeTimers(1_000_000);
  const hostId = "host_route";
  const lanTrust = {
    endpoint: fixture.lanEndpoint,
    serverSpkiSha256: fixture.serverSpkiSha256(),
    caCertificateDerBase64: fixture.caDerBase64,
  };
  const tailnet = {
    endpoint: "https://route-backoff.example.ts.net/api/aiden/v1",
    serverSpkiSha256: `sha256/${Buffer.alloc(32, 7).toString("base64")}`,
  };
  let storedHosts: StoredPeerHost[] = [
    {
      ...stored(hostId),
      ...tailnet,
      features: [],
      capabilities: ["chat:read"],
      routes: [peerRoute(lanTrust, "learned")],
    },
  ];
  let lanProbes = 0;
  let lanConnects = 0;
  let tailnetConnects = 0;
  let lanProbeReachable = false;
  const server = {
    protocolVersion: 1,
    instanceId: hostId,
    capabilities: ["chat:read"],
    features: ["peer-routes-v1"],
  };
  const registry = new PeerHostRegistry({
    storage: {
      load: async () => structuredClone(storedHosts),
      save: async (next) => {
        storedHosts = structuredClone(next);
      },
    },
    localInstanceId: async () => "self",
    deviceName: "Desktop",
    clientVersion: "1",
    platform: "mac",
    now: () => timers.now,
    client: (trust) => ({
      json: async (request) => {
        if (request.path === "/server") {
          if (trust.endpoint === lanTrust.endpoint) {
            if (request.timeoutMs === 3_000) {
              lanProbes += 1;
              if (lanProbeReachable) return server;
            } else {
              lanConnects += 1;
            }
            throw new PeerTransportError("unavailable");
          }
          tailnetConnects += 1;
          return server;
        }
        if (request.path === "/device/capabilities") return { capabilities: ["chat:read"] };
        throw new PeerTransportError("request_failed", 404, {
          code: "not_found",
          retryable: false,
        });
      },
      events: async () => {
        throw new PeerTransportError("request_failed", 404, {
          code: "not_found",
          retryable: false,
        });
      },
    }),
  });
  const manager = new PeerHostManager({
    registry,
    broadcast: () => undefined,
    timers,
    now: () => timers.now,
    random: () => 0.5,
  });
  try {
    await manager.whenReady();
    await settle();
    assert.equal(manager.statuses()[0]?.state.kind, "connected");
    assert.equal((await registry.list())[0]?.activeRouteKind, "tailscale");
    assert.equal(lanConnects, 1);
    assert.equal(tailnetConnects, 1);
    assert.equal(lanProbes, 0);

    // 1. Exponential backoff, counted once by the real registry: 60 s, 120 s,
    // 240 s, 480 s, 960 s, 1,800 s (cap), 1,800 s. The old 30 s floor and
    // double-counting would have skipped 120 s or reached the cap early.
    const schedule = [
      PEER_ROUTE_CHECK_INITIAL_MS,
      120_000,
      240_000,
      480_000,
      960_000,
      PEER_ROUTE_CHECK_MAX_MS,
      PEER_ROUTE_CHECK_MAX_MS,
    ];
    for (let i = 0; i < schedule.length; i += 1) {
      timers.advance(schedule[i]! - 1);
      await settle();
      assert.equal(lanProbes, i, `no probe before step ${i} (${schedule[i]} ms)`);
      timers.advance(1);
      await settle();
      assert.equal(lanProbes, i + 1);
    }

    // 2. wake() resets backoff to 60 s and its immediate probe failure does not re-inflate it.
    // The 30 s probe floor has elapsed since the last scheduled check.
    timers.advance(30_000);
    await settle();
    const beforeWake = lanProbes;
    manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS);
    await settle();
    assert.equal(lanProbes, beforeWake + 1, "wake runs an immediate preferred-route probe");
    timers.advance(PEER_ROUTE_CHECK_INITIAL_MS - 1);
    await settle();
    assert.equal(lanProbes, beforeWake + 1, "next scheduled check after wake is 60 s");
    timers.advance(1);
    await settle();
    assert.equal(lanProbes, beforeWake + 2);

    // 3. A reachable LAN probe starts a switch; the reconnect falling back to
    // Tailscale enforces the 5-minute cooldown.
    const tailnetBeforeBounce = tailnetConnects;
    lanProbeReachable = true;
    timers.advance(120_000);
    await settle();
    assert.equal(lanProbes, beforeWake + 3);
    lanProbeReachable = false;
    assert.equal((await registry.list())[0]?.activeRouteKind, "tailscale");
    assert.equal(tailnetConnects, tailnetBeforeBounce + 1, "reconnect fell back to Tailscale");
    const probesAfterBounce = lanProbes;
    const bounceAt = timers.now;

    // Even a wake during the cooldown must not probe LAN.
    timers.advance(60_000);
    manager.wake();
    timers.advance(PEER_WAKE_COALESCE_MS);
    await settle();
    assert.equal(lanProbes, probesAfterBounce, "LAN probes suppressed during 5-minute cooldown");

    // No probe before the cooldown ends; one at 5 minutes.
    timers.advance(bounceAt + PEER_ROUTE_SWITCH_COOLDOWN_MS - timers.now - 1);
    await settle();
    assert.equal(lanProbes, probesAfterBounce);
    timers.advance(1);
    await settle();
    assert.equal(lanProbes, probesAfterBounce + 1, "LAN check resumes after 5-minute cooldown");
  } finally {
    manager.close();
    registry.close();
  }
});

test("reconnecting after a failure propagates lastEventLoopStall onto PeerHostStatus", async () => {
  const stall = {
    detectedAt: "2026-12-19T21:10:00.000Z",
    durationMs: 6_200,
    loadAverage: 11.2,
    cpuCount: 8,
  };
  const host = new FakeHost("host_freeze", "Freeze Lab");
  host.server = () => {
    throw new PeerTransportError("unavailable", undefined, undefined, "timeout");
  };
  host.json = async (input) => {
    if (input.path === "/health?detail=host") {
      return {
        ok: true,
        protocolVersion: 1,
        instanceId: "host_freeze",
        displayName: "Freeze Lab",
        contractRevision: 1,
        pairingRequests: false,
        lastEventLoopStall: stall,
      };
    }
    return {};
  };
  const harness = setup([host]);
  try {
    await harness.manager.whenReady();
    await settle();
    assert.equal(harness.status("host_freeze").state.kind, "backoff");
    assert.equal(harness.status("host_freeze").failure, "timeout");

    // Host recovers after the freeze; reconnect fetches GET /health?detail=host and propagates stall.
    host.server = () => ({
      protocolVersion: 1,
      instanceId: "host_freeze",
      capabilities: CAPABILITIES,
      features: FEATURES,
    });
    const retryAt = (harness.status("host_freeze").state as { retryAt: number }).retryAt;
    await harness.advance(retryAt - harness.timers.now);
    await settle();

    const status = harness.status("host_freeze");
    assert.equal(status.state.kind, "connected");
    assert.deepEqual(status.lastEventLoopStall, stall);
  } finally {
    harness.close();
  }
});
