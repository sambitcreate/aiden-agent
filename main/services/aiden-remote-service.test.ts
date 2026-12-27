import assert from "node:assert/strict";
import { randomBytes, X509Certificate } from "node:crypto";
import { once } from "node:events";
import { createConnection, createServer, Server as NetServer, type Socket } from "node:net";
import * as fs from "node:fs/promises";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  AidenRemotePortInUseError,
  AidenRemoteService,
  aidenRemoteBonjourBackend,
  aidenRemoteBonjourServiceName,
  aidenRemotePortCandidates,
  memoizeAidenRemoteWorkspaceApi,
  type AidenRemoteServiceOptions,
  type AidenRemoteWorkspaceApi,
} from "./aiden-remote-service.js";

import {
  AidenRemoteStateRegistry,
  createDefaultAidenRemoteState,
  type AidenRemoteStateDocument,
} from "./aiden-remote-state.js";
import {
  loadOrCreateAidenRemoteTlsIdentity,
  AidenRemoteTlsEndpointError,
} from "./aiden-remote-tls-identity.js";
import type { AidenTailscaleStatus } from "./aiden-remote-tailscale-route.js";
import { revokeAidenRemoteRuntimeDevice } from "./aiden-remote-revocation.js";
import { AidenRemoteHostFeedService } from "./aiden-remote-host-feed.js";
import {
  generatePairingRequestKeyPair,
  pairingRequestMatchCode,
} from "./aiden-remote-sealed-envelope.js";
import { openPeerPairingRequestGrant } from "./peer-pairing.js";
import { aidenLoopbackPorts } from "./loopback-ports.js";
import { temporaryDirectory } from "../shared/temp-dir-test-support.js";

test("Remote discovery selects the Node Bonjour backend on Linux", () => {
  assert.equal(aidenRemoteBonjourBackend("darwin"), "dns-sd");
  assert.equal(aidenRemoteBonjourBackend("linux"), "node");
});

async function canBind(
  port: number,
  host: "::" | "0.0.0.0" | "127.0.0.1" = "127.0.0.1",
): Promise<boolean> {
  const server = createServer();
  return new Promise((resolve) => {
    server.once("error", (error: NodeJS.ErrnoException) => {
      if (host === "::" && (error.code === "EAFNOSUPPORT" || error.code === "EADDRNOTAVAIL")) {
        void canBind(port, "0.0.0.0").then(resolve);
        return;
      }
      resolve(false);
    });
    server.listen(port, host, () => {
      server.close(() => resolve(true));
    });
  });
}

async function canBindPortPair(port: number): Promise<boolean> {
  return (
    (await canBind(port, "127.0.0.1")) &&
    (await canBind(port, "::")) &&
    (await canBind(port + 1, "127.0.0.1"))
  );
}

// Stay below Linux's default ephemeral range (32768-60999) so concurrent test
// files using listen(0) cannot claim a port between probing and binding, and
// advance a cursor so consecutive tests don't collide with TIME_WAIT sockets.
const PORT_POOL_START = 21_000;
const PORT_POOL_END = 31_000;
let nextEvenPort = PORT_POOL_START;
let nextOddPort = 31_001;

async function availablePortPairs(count: number): Promise<number[]> {
  const ports: number[] = [];
  const totalSlots = (PORT_POOL_END - PORT_POOL_START) / 2;
  for (let checked = 0; checked < totalSlots && ports.length < count; checked += 1) {
    const port = nextEvenPort;
    nextEvenPort = nextEvenPort + 2 < PORT_POOL_END ? nextEvenPort + 2 : PORT_POOL_START;
    if (await canBindPortPair(port)) ports.push(port);
  }
  if (ports.length !== count)
    throw new Error(`Only ${ports.length} test port pairs were available.`);
  return ports;
}

async function availablePortPair(): Promise<number> {
  const [port] = await availablePortPairs(1);
  if (port === undefined) throw new Error("No test port pair was available.");
  return port;
}

async function availableLegacyOddPort(): Promise<number> {
  const start = 31_001;
  const end = 32_501;
  const totalSlots = (end - start) / 2;
  for (let checked = 0; checked < totalSlots; checked += 1) {
    const port = nextOddPort;
    nextOddPort = nextOddPort + 2 < end ? nextOddPort + 2 : start;
    if (await canBindPortPair(port)) return port;
  }
  throw new Error("No legacy odd test port pair was available.");
}

async function reservePort(
  port: number,
  host: "::" | "127.0.0.1" = "127.0.0.1",
): Promise<ReturnType<typeof createServer>> {
  const server = createServer();
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, host, resolve);
  });
  return server;
}

async function closeReservedPort(server: ReturnType<typeof createServer>): Promise<void> {
  await new Promise<void>((resolve) => server.close(() => resolve()));
}

async function heldConnection(port: number): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = createConnection({ host: "127.0.0.1", port });
    socket.once("connect", () => resolve(socket));
    socket.once("error", reject);
  });
}

function socketClosed(socket: Socket): Promise<void> {
  return new Promise((resolve) => {
    socket.on("error", () => undefined);
    socket.once("close", () => resolve());
  });
}

async function within<T>(promise: Promise<T>, milliseconds = 1_000): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<never>((_resolve, reject) => {
        timer = setTimeout(() => reject(new Error("operation timed out")), milliseconds);
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

interface FixtureOptions {
  mode?: "lan" | "tailscale" | "both";
  lanPort?: number;
  initial?: (state: AidenRemoteStateDocument) => void;
  portCandidates?: readonly number[];
  failSaveWhen?: (document: AidenRemoteStateDocument) => boolean;
  failBonjourStart?: boolean;
  failTailscaleDisconnect?: boolean;
  tailscaleServeStatus?: AidenTailscaleStatus;
  tailscaleStatusFailureAtCall?: number;
  enableTailscaleTakeover?: boolean;
  tailscaleAssessment?: {
    state:
      | "available"
      | "owned"
      | "other_aiden_live"
      | "other_aiden_stale"
      | "unrelated_conflict"
      | "funnel_conflict"
      | "unavailable";
    errorCode?: "not_installed" | "not_connected" | "https_unavailable" | "status_unavailable";
  };
  tailscaleInspection?: {
    connectionStatus: {
      installed: boolean;
      dnsName?: string;
      httpsAvailable?: boolean;
      serveStatus?: AidenTailscaleStatus;
      errorCode?: "not_installed" | "not_connected" | "https_unavailable" | "status_unavailable";
    };
    assessment: NonNullable<FixtureOptions["tailscaleAssessment"]>;
  };
  afterListenerBound?: (input: { transport: "lan" | "tailscale"; port: number }) => Promise<void>;
  connectFailsWith?: string;
  resolveTlsEndpointPin?: (hostname: string, port?: number) => Promise<string>;
  beforeTailscaleInspection?: () => Promise<void>;
  now?: () => number;
  /** Wire the persisted "Accept connection requests" setting (in memory). */
  pairingRequests?: { accept?: boolean };
  workspaceApi?: AidenRemoteServiceOptions["workspaceApi"];
  revokeDevice?: (deviceId: string) => Promise<boolean>;
  /** Clock the TLS identity loader renews against. */
  identityNow?: () => Date;
  tlsRefreshIntervalMs?: number;
}

async function fixture(modeOrOptions: "lan" | "tailscale" | "both" | FixtureOptions = "lan") {
  const options = typeof modeOrOptions === "string" ? { mode: modeOrOptions } : modeOrOptions;
  const directory = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-service-"));
  const initial = createDefaultAidenRemoteState();
  initial.connectionMode = options.mode ?? "lan";
  initial.lanPort = options.lanPort ?? (await availablePortPair());
  options.initial?.(initial);
  let persisted = structuredClone(initial);
  const state = new AidenRemoteStateRegistry({
    load: async () => structuredClone(persisted),
    save: async (document) => {
      if (options.failSaveWhen?.(document)) throw new Error("disk unavailable");
      persisted = structuredClone(document);
    },
  });
  const bonjour: {
    starts: number;
    stops: number;
    inputs: Array<{ instanceId: string; displayName: string; port: number; hostname?: string }>;
    failure?: (error: Error) => void;
    start(
      input: { instanceId: string; displayName: string; port: number },
      onUnexpectedFailure: (error: Error) => void,
    ): Promise<void>;
    stop(): void;
  } = {
    starts: 0,
    stops: 0,
    inputs: [],
    start: async (input, onUnexpectedFailure) => {
      bonjour.starts += 1;
      bonjour.inputs.push(input);
      if (options.failBonjourStart) throw new Error("dns-sd unavailable");
      bonjour.failure = onUnexpectedFailure;
    },
    stop: () => {
      bonjour.stops += 1;
      bonjour.failure = undefined;
    },
  };
  const tailscale = {
    connects: 0,
    disconnects: 0,
    reconciles: 0,
    statusCalls: 0,
    assessmentCalls: 0,
    inspectionCalls: 0,
    targets: [] as string[],
    disconnectTargets: [] as string[],
    status: async () => {
      tailscale.statusCalls += 1;
      if (
        options.tailscaleStatusFailureAtCall !== undefined &&
        tailscale.statusCalls === options.tailscaleStatusFailureAtCall
      ) {
        throw new Error("tailscale status unavailable");
      }
      return {
        installed: true,
        httpsAvailable: true,
        dnsName: "aiden.tailnet.ts.net",
        ...(options.tailscaleServeStatus ? { serveStatus: options.tailscaleServeStatus } : {}),
      };
    },
    connect: async (
      target: string,
      _ownership?: { path: "/api/aiden/v1"; target: string },
      persistOwnership?: (ownership: { path: "/api/aiden/v1"; target: string }) => Promise<void>,
    ) => {
      tailscale.connects += 1;
      tailscale.targets.push(target);
      if (options.connectFailsWith) throw new Error(options.connectFailsWith);
      const ownership = { path: "/api/aiden/v1" as const, target };
      await persistOwnership?.(ownership);
      return ownership;
    },
    disconnect: async (
      target: string,
      _ownership?: { path: "/api/aiden/v1"; target: string },
      clearOwnership?: () => Promise<void>,
    ) => {
      tailscale.disconnects += 1;
      tailscale.disconnectTargets.push(target);
      if (options.failTailscaleDisconnect) throw new Error("tailscale route unavailable");
      await clearOwnership?.();
    },
    reconcilePendingOutcome: async () => {
      tailscale.reconciles += 1;
      const pending = (await state.snapshot()).tailscalePendingOutcome;
      if (!pending) throw new Error("tailscale_reconciliation_unavailable");
      await state.commitTailscaleOutcome(
        pending.operation === "disconnect"
          ? undefined
          : { path: "/api/aiden/v1", target: pending.target },
      );
      return pending.operation === "disconnect"
        ? ("disconnected" as const)
        : ("connected" as const);
    },
    ...(options.enableTailscaleTakeover
      ? {
          assessRoute: async () => {
            tailscale.assessmentCalls += 1;
            return { state: "other_aiden_stale" as const };
          },
          reviewTakeover: async () => ({ token: "A".repeat(32), expiresAt: Date.now() + 30_000 }),
          takeOver: async (
            target: string,
            token: string,
            persistOwnership: (ownership: {
              path: "/api/aiden/v1";
              target: string;
            }) => Promise<void>,
          ) => {
            assert.equal(token, "A".repeat(32));
            const ownership = { path: "/api/aiden/v1" as const, target };
            await persistOwnership(ownership);
            return ownership;
          },
        }
      : {}),
    ...(options.tailscaleAssessment
      ? {
          assessRoute: async () => {
            tailscale.assessmentCalls += 1;
            return options.tailscaleAssessment!;
          },
        }
      : {}),
    ...(options.tailscaleInspection
      ? {
          inspectRoute: async () => {
            tailscale.inspectionCalls += 1;
            await options.beforeTailscaleInspection?.();
            return options.tailscaleInspection!;
          },
        }
      : {}),
  };
  let identityLoads = 0;
  let acceptPairingRequests = options.pairingRequests?.accept ?? true;
  let pairingRequestNotifications = 0;
  const service = new AidenRemoteService({
    state,
    appVersion: "0.30.0",
    hostname: "Aiden-Test",
    ...(options.now ? { now: options.now } : {}),
    bonjour,
    tailscale,
    resolveTlsEndpointPin:
      options.resolveTlsEndpointPin ??
      (async () => `sha256/${Buffer.alloc(32, 9).toString("base64")}`),
    loadTlsIdentity: async () => {
      identityLoads += 1;
      return loadOrCreateAidenRemoteTlsIdentity({
        directory: path.join(directory, "identity"),
        hostnames: ["aiden-test", "aiden-test.local"],
        ...(options.identityNow ? { now: options.identityNow() } : {}),
      });
    },
    ...(options.tlsRefreshIntervalMs === undefined
      ? {}
      : { tlsRefreshIntervalMs: options.tlsRefreshIntervalMs }),
    ...(options.portCandidates === undefined
      ? {}
      : { portCandidates: () => options.portCandidates ?? [] }),
    ...(options.afterListenerBound === undefined
      ? {}
      : { afterListenerBound: options.afterListenerBound }),
    ...(options.workspaceApi ? { workspaceApi: options.workspaceApi } : {}),
    ...(options.pairingRequests
      ? {
          pairingRequestSettings: {
            revokeDevice: options.revokeDevice ?? ((deviceId) => state.revokeDevice(deviceId)),
            load: async () => acceptPairingRequests,
            save: async (accept: boolean) => {
              acceptPairingRequests = accept;
            },
          },
          notifyPairingRequestsChanged: () => {
            pairingRequestNotifications += 1;
          },
        }
      : {}),
  });
  return {
    acceptPairingRequests: () => acceptPairingRequests,
    pairingRequestNotifications: () => pairingRequestNotifications,
    service,
    state,
    bonjour,
    tailscale,
    identityLoads: () => identityLoads,
    persisted: () => structuredClone(persisted),
    directory,
    cleanup: async () => {
      await service.stopAndSettle();
      await fs.rm(directory, { recursive: true, force: true });
    },
  };
}

test("Bot-only roots do not contribute to the phone-folder settings count", async () => {
  const root = {
    id: "root_phone",
    label: "Phone",
    folderPath: "/test/phone",
    device: "1",
    inode: "2",
    policyRevision: "test",
    createdAt: 1,
  };
  const app = await fixture({
    initial: (state) => {
      state.approvedRoots = [
        root,
        { ...root, id: "root_bot", folderPath: "/test/bot", botsOnly: true },
      ];
    },
  });
  try {
    assert.equal((await app.service.status()).approvedRootCount, 1);
  } finally {
    await app.cleanup();
  }
});

async function insecureHealth(port: number): Promise<{ status: number; body: unknown }> {
  return new Promise((resolve, reject) => {
    const request = https.get(
      `https://127.0.0.1:${port}/api/aiden/v1/health`,
      { rejectUnauthorized: false, timeout: 3_000 },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        response.on("end", () => {
          try {
            resolve({
              status: response.statusCode ?? 0,
              body: JSON.parse(Buffer.concat(chunks).toString("utf8")),
            });
          } catch (error) {
            reject(error);
          }
        });
      },
    );
    request.once("error", reject);
  });
}

async function plainHealth(port: number): Promise<number> {
  return new Promise((resolve, reject) => {
    const request = http.get(
      `http://127.0.0.1:${port}/api/aiden/v1/health`,
      { timeout: 1_000 },
      (response) => {
        response.resume();
        response.once("end", () => resolve(response.statusCode ?? 0));
      },
    );
    request.once("error", reject);
  });
}

async function healthWithAgent(
  port: number,
  transport: "lan" | "tailscale",
  agent: http.Agent | https.Agent,
): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    const request = (transport === "lan" ? https : http).get(
      {
        host: "127.0.0.1",
        port,
        path: "/api/aiden/v1/health",
        agent,
        ...(transport === "lan" ? { rejectUnauthorized: false } : {}),
      },
      (response) => {
        response.resume();
        response.once("end", resolve);
      },
    );
    request.once("error", reject);
  });
}

async function insecureJson<T>(
  port: number,
  requestPath: string,
  options: {
    method?: string;
    headers?: Record<string, string>;
    body?: unknown;
  } = {},
): Promise<{ status: number; body: T }> {
  const encodedBody =
    options.body === undefined ? undefined : Buffer.from(JSON.stringify(options.body));
  return new Promise((resolve, reject) => {
    const request = https.request(
      {
        host: "127.0.0.1",
        port,
        path: requestPath,
        method: options.method ?? "GET",
        rejectUnauthorized: false,
        timeout: 3_000,
        headers: {
          ...options.headers,
          ...(encodedBody === undefined
            ? {}
            : {
                "content-type": "application/json",
                "content-length": String(encodedBody.length),
              }),
        },
      },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        response.on("end", () => {
          try {
            resolve({
              status: response.statusCode ?? 0,
              body: JSON.parse(Buffer.concat(chunks).toString("utf8")) as T,
            });
          } catch (error) {
            reject(error);
          }
        });
      },
    );
    request.once("error", reject);
    if (encodedBody !== undefined) request.write(encodedBody);
    request.end();
  });
}

test("fresh endpoint candidates are bounded, unique, and reserve a loopback companion", () => {
  const candidates = aidenRemotePortCandidates(52_000);
  assert.equal(candidates[0], 52_000);
  assert.equal(candidates.length, 64);
  assert.equal(new Set(candidates).size, candidates.length);
  assert.equal(
    candidates.every((port) => port > 0 && port < 65_535),
    true,
  );
  assert.equal(
    candidates.every((port) => port + 1 <= 65_535),
    true,
  );
  assert.equal(
    candidates.every((port) => port % 2 === 0),
    true,
  );
  assert.notEqual(aidenRemotePortCandidates(52_001)[0], 52_001);
});

test("a fresh profile moves to the next complete port pair and advertises only the committed port", async () => {
  const [blockedPort, fallbackPort] = await availablePortPairs(2);
  const blocker = await reservePort(blockedPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: blockedPort,
    portCandidates: [blockedPort, fallbackPort],
  });
  try {
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, fallbackPort);
    assert.equal(app.persisted().lanPortCommitted, true);
    assert.deepEqual(
      app.bonjour.inputs.map((input) => input.port),
      [fallbackPort],
    );
    assert.equal(
      app.bonjour.inputs[0]?.hostname,
      "aiden-test.local",
      "discovery carries the certificate hostname, never an IP substitute",
    );
    assert.deepEqual(await insecureHealth(fallbackPort), {
      status: 200,
      body: { ok: true, protocolVersion: 1 },
    });
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("a fresh profile skips a LAN candidate occupied only on IPv4 loopback", async () => {
  const [blockedPort, fallbackPort] = await availablePortPairs(2);
  const blocker = await reservePort(blockedPort, "127.0.0.1");
  const app = await fixture({
    mode: "both",
    lanPort: blockedPort,
    portCandidates: [blockedPort, fallbackPort],
  });
  try {
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, fallbackPort);
    assert.equal(app.persisted().lanPortCommitted, true);
    assert.deepEqual(
      app.bonjour.inputs.map((input) => input.port),
      [fallbackPort],
    );
    assert.deepEqual(await insecureHealth(fallbackPort), {
      status: 200,
      body: { ok: true, protocolVersion: 1 },
    });
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("a host without IPv6 serves LAN on the IPv4 wildcard", async () => {
  // A kernel without IPv6 refuses the "::" socket; one with IPv6 turned off by sysctl refuses the bind.
  for (const code of ["EAFNOSUPPORT", "EADDRNOTAVAIL"]) {
    const lanPort = await availablePortPair();
    const original = NetServer.prototype.listen;
    const lanHosts: unknown[] = [];
    NetServer.prototype.listen = function (this: NetServer, ...args: unknown[]) {
      if (args[0] === lanPort) lanHosts.push(args[1]);
      if (args[1] === "::") {
        process.nextTick(() =>
          this.emit("error", Object.assign(new Error(`listen ${code}`), { code })),
        );
        return this;
      }
      return (original as (...rest: unknown[]) => NetServer).apply(this, args);
    } as typeof original;
    const app = await fixture({ mode: "lan", lanPort, portCandidates: [lanPort] });
    try {
      await app.service.setEnabled(true);
      // The port probe binds IPv4 loopback first; the listener itself tries "::" and then falls back.
      assert.deepEqual(
        lanHosts.filter((host) => host !== "127.0.0.1"),
        ["::", "0.0.0.0"],
        code,
      );
      assert.equal(
        app.persisted().lanPort,
        lanPort,
        "the IPv4 fallback keeps the chosen port instead of moving on",
      );
      assert.equal((await app.service.status()).running, true);
      assert.deepEqual(await insecureHealth(lanPort), {
        status: 200,
        body: { ok: true, protocolVersion: 1 },
      });
    } finally {
      NetServer.prototype.listen = original;
      await app.cleanup();
    }
  }
});

test("a failed loopback companion bind rolls back the partial LAN listener before retrying", async () => {
  const [partialPort, fallbackPort] = await availablePortPairs(2);
  const blocker = await reservePort(partialPort + 1);
  let heldSocket: Socket | undefined;
  let heldSocketClosed: Promise<void> | undefined;
  const app = await fixture({
    mode: "both",
    lanPort: partialPort,
    portCandidates: [partialPort, fallbackPort],
    afterListenerBound: async ({ transport, port }) => {
      if (transport !== "lan" || port !== partialPort) return;
      heldSocket = await heldConnection(port);
      heldSocketClosed = socketClosed(heldSocket);
    },
  });
  try {
    await within(app.service.setEnabled(true));
    if (heldSocketClosed) await within(heldSocketClosed);
    assert.equal(heldSocket?.destroyed, true);
    assert.equal(app.persisted().lanPort, fallbackPort);
    assert.equal(await canBind(partialPort), true, "the first candidate LAN listener was released");
    assert.deepEqual(
      app.bonjour.inputs.map((input) => input.port),
      [fallbackPort],
    );
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("single-transport profiles lease the inactive half and retain the pair when enabling both", async () => {
  const [lanPort, lanFallback, tailscalePort, tailscaleFallback] = await availablePortPairs(4);
  const loopbackBlocker = await reservePort(lanPort + 1);
  const lanBlocker = await reservePort(tailscalePort, "::");
  const lan = await fixture({
    mode: "lan",
    lanPort,
    portCandidates: [lanPort, lanFallback],
  });
  const tailscale = await fixture({
    mode: "tailscale",
    lanPort: tailscalePort,
    portCandidates: [tailscalePort, tailscaleFallback],
  });
  try {
    await lan.service.setEnabled(true);
    await tailscale.service.setEnabled(true);
    assert.equal(lan.persisted().lanPort, lanFallback);
    assert.equal(tailscale.persisted().lanPort, tailscaleFallback);

    await closeReservedPort(loopbackBlocker);
    await closeReservedPort(lanBlocker);
    await lan.service.setConnectionMode("both");
    await tailscale.service.setConnectionMode("both");
    assert.equal(lan.persisted().lanPort, lanFallback);
    assert.equal(tailscale.persisted().lanPort, tailscaleFallback);
    assert.equal(lan.identityLoads(), 1, "mode changes retain the original listener pair");
    assert.equal(tailscale.identityLoads(), 1, "mode changes retain the original listener pair");
  } finally {
    await Promise.all([lan.cleanup(), tailscale.cleanup()]);
    if (loopbackBlocker.listening) await closeReservedPort(loopbackBlocker);
    if (lanBlocker.listening) await closeReservedPort(lanBlocker);
  }
});

test("inactive transports retain their lease while rejecting connections at the socket boundary", async () => {
  const lan = await fixture("lan");
  const tailscale = await fixture("tailscale");
  try {
    await lan.service.setEnabled(true);
    await tailscale.service.setEnabled(true);
    await assert.rejects(plainHealth(lan.persisted().lanPort + 1));
    await assert.rejects(insecureHealth(tailscale.persisted().lanPort));
    assert.equal((await lan.service.status()).running, true);
    assert.equal((await tailscale.service.status()).running, true);
  } finally {
    await Promise.all([lan.cleanup(), tailscale.cleanup()]);
  }
});

test("mode transitions terminate keep-alive sockets accepted by the newly inactive transport", async () => {
  const app = await fixture("both");
  const lanAgent = new https.Agent({ keepAlive: true, maxSockets: 1, rejectUnauthorized: false });
  const tailscaleAgent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  try {
    await app.service.setEnabled(true);
    await healthWithAgent(app.persisted().lanPort, "lan", lanAgent);
    await healthWithAgent(app.persisted().lanPort + 1, "tailscale", tailscaleAgent);
    const lanSocket = Object.values(lanAgent.freeSockets).flat()[0];
    const tailscaleSocket = Object.values(tailscaleAgent.freeSockets).flat()[0];
    assert.ok(lanSocket && !lanSocket.destroyed);
    assert.ok(tailscaleSocket && !tailscaleSocket.destroyed);

    const lanClosed = once(lanSocket, "close");
    await app.service.setConnectionMode("tailscale");
    await lanClosed;
    assert.equal(lanSocket.destroyed, true);
    assert.equal(tailscaleSocket.destroyed, false);

    const tailscaleClosed = once(tailscaleSocket, "close");
    await app.service.setConnectionMode("lan");
    await tailscaleClosed;
    assert.equal(tailscaleSocket.destroyed, true);
  } finally {
    lanAgent.destroy();
    tailscaleAgent.destroy();
    await app.cleanup();
  }
});

test("LAN-only and Tailscale-only profiles racing for one pair cannot split its ownership", async () => {
  const [firstPort, secondPort] = await availablePortPairs(2);
  const lan = await fixture({
    mode: "lan",
    lanPort: firstPort,
    portCandidates: [firstPort, secondPort],
  });
  const tailscale = await fixture({
    mode: "tailscale",
    lanPort: firstPort,
    portCandidates: [firstPort, secondPort],
  });
  try {
    await Promise.all([lan.service.setEnabled(true), tailscale.service.setEnabled(true)]);
    assert.deepEqual(
      new Set([lan.persisted().lanPort, tailscale.persisted().lanPort]),
      new Set([firstPort, secondPort]),
    );
  } finally {
    await Promise.all([lan.cleanup(), tailscale.cleanup()]);
  }
});

test("an enabled mode transition never releases its pair to a competing fresh profile", async () => {
  const [ownedPort, fallbackPort] = await availablePortPairs(2);
  const incumbent = await fixture({
    mode: "lan",
    lanPort: ownedPort,
    portCandidates: [ownedPort, fallbackPort],
  });
  const competitor = await fixture({
    mode: "tailscale",
    lanPort: ownedPort,
    portCandidates: [ownedPort, fallbackPort],
  });
  try {
    await incumbent.service.setEnabled(true);
    await incumbent.service.setConnectionMode("both");
    await competitor.service.setEnabled(true);
    assert.equal(incumbent.persisted().lanPort, ownedPort);
    assert.equal(competitor.persisted().lanPort, fallbackPort);
    assert.equal(incumbent.identityLoads(), 1);
  } finally {
    await Promise.all([incumbent.cleanup(), competitor.cleanup()]);
  }
});

test("a canonical Serve target owned elsewhere is excluded from fresh allocation", async () => {
  const [reservedPort, fallbackPort] = await availablePortPairs(2);
  const app = await fixture({
    mode: "both",
    lanPort: reservedPort,
    portCandidates: [reservedPort, fallbackPort],
    tailscaleServeStatus: {
      TCP: { "443": { HTTPS: true } },
      Web: {
        "other-mac.tailnet.ts.net:443": {
          Handlers: {
            "/api/aiden/v1": {
              Proxy: `http://127.0.0.1:${reservedPort + 1}/api/aiden/v1`,
            },
          },
        },
      },
    },
  });
  try {
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, fallbackPort);
    assert.deepEqual(
      app.bonjour.inputs.map((input) => input.port),
      [fallbackPort],
    );
  } finally {
    await app.cleanup();
  }
});

test("all exact Aiden Serve targets are reserved even with ambiguous authorities and either pair half", async () => {
  const [firstPort, secondPort, fallbackPort] = await availablePortPairs(3);
  const app = await fixture({
    mode: "both",
    lanPort: firstPort,
    portCandidates: [firstPort, secondPort, fallbackPort],
    tailscaleServeStatus: {
      Web: {
        "malformed authority": {
          Handlers: {
            "/api/aiden/v1": {
              Proxy: `http://localhost:${firstPort + 1}/api/aiden/v1`,
            },
          },
        },
        "second.tailnet.ts.net:443": {
          Handlers: {
            "/api/aiden/v1": { Proxy: `http://127.0.0.1:${secondPort}` },
          },
        },
      },
    },
  });
  try {
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, fallbackPort);
  } finally {
    await app.cleanup();
  }
});

test("two fresh profiles racing for the same candidates commit distinct endpoints", async () => {
  const [firstPort, secondPort] = await availablePortPairs(2);
  const first = await fixture({
    mode: "both",
    lanPort: firstPort,
    portCandidates: [firstPort, secondPort],
  });
  const second = await fixture({
    mode: "both",
    lanPort: firstPort,
    portCandidates: [firstPort, secondPort],
  });
  try {
    await Promise.all([first.service.setEnabled(true), second.service.setEnabled(true)]);
    assert.deepEqual(
      new Set([first.persisted().lanPort, second.persisted().lanPort]),
      new Set([firstPort, secondPort]),
    );
    assert.equal(first.persisted().lanPortCommitted, true);
    assert.equal(second.persisted().lanPortCommitted, true);
  } finally {
    await Promise.all([first.cleanup(), second.cleanup()]);
  }
});

test("a committed endpoint remains stable across restart even when alternatives are offered", async () => {
  const [committedPort, alternatePort] = await availablePortPairs(2);
  const first = await fixture({
    mode: "both",
    lanPort: committedPort,
    portCandidates: [committedPort, alternatePort],
  });
  try {
    await first.service.setEnabled(true);
    const committed = first.persisted();
    assert.equal(committed.lanPort, committedPort);
    assert.equal(committed.lanPortCommitted, true);
    await first.service.setEnabled(false);

    const restarted = await fixture({
      mode: "both",
      lanPort: alternatePort,
      portCandidates: [alternatePort],
      initial: (state) => Object.assign(state, committed, { enabled: false }),
    });
    try {
      await restarted.service.setEnabled(true);
      assert.equal(restarted.persisted().lanPort, committedPort);
      assert.deepEqual(
        restarted.bonjour.inputs.map((input) => input.port),
        [committedPort],
      );
    } finally {
      await restarted.cleanup();
    }
  } finally {
    await first.cleanup();
  }
});

test("committed legacy port 65535 remains restart-compatible in every connection mode", async (context) => {
  // LAN binds the IPv6 wildcard (dual stack on supported hosts), while the
  // companion Tailscale listener is IPv4 loopback. Probe the same addresses
  // as production so a host-owned IPv6 endpoint skips instead of racing us.
  if (!(await canBind(65_535, "::")) || !(await canBind(49_221))) {
    context.skip("legacy endpoint ports are occupied on this host");
    return;
  }
  for (const mode of ["lan", "tailscale", "both"] as const) {
    const app = await fixture({
      mode,
      lanPort: 65_535,
      initial: (state) => {
        state.lanPortCommitted = true;
      },
    });
    try {
      await app.service.setEnabled(true);
      assert.equal(app.persisted().lanPort, 65_535);
      assert.equal((await app.service.status()).running, true);
    } finally {
      await app.cleanup();
    }
  }
});

test("an exact live legacy Serve owner restarts and reaches canonical migration", async () => {
  const port = await availablePortPair();
  const legacyTarget = `http://127.0.0.1:${port + 1}`;
  const app = await fixture({
    mode: "both",
    lanPort: port,
    initial: (state) => {
      state.lanPortCommitted = true;
      state.tailscaleOwnership = { path: "/api/aiden/v1", target: legacyTarget };
    },
    tailscaleServeStatus: {
      TCP: { "443": { HTTPS: true } },
      Web: {
        "aiden.tailnet.ts.net:443": {
          Handlers: { "/api/aiden/v1": { Proxy: legacyTarget } },
        },
      },
    },
  });
  try {
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, port);
    await app.service.connectTailscale();
    assert.deepEqual(app.tailscale.disconnectTargets, [legacyTarget]);
    assert.deepEqual(app.tailscale.targets, [`http://127.0.0.1:${port + 1}/api/aiden/v1`]);
  } finally {
    await app.cleanup();
  }
});

test("ordinary odd committed legacy ports remain restart-compatible", async () => {
  const port = await availableLegacyOddPort();
  const app = await fixture({
    mode: "both",
    lanPort: port,
    initial: (state) => {
      state.lanPortCommitted = true;
    },
  });
  try {
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, port);
    assert.deepEqual(await insecureHealth(port), {
      status: 200,
      body: { ok: true, protocolVersion: 1 },
    });
  } finally {
    await app.cleanup();
  }
});

test("a paired profile fails closed with typed remediation instead of moving its endpoint", async () => {
  const [pairedPort, alternatePort] = await availablePortPairs(2);
  const blocker = await reservePort(pairedPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: pairedPort,
    portCandidates: [pairedPort, alternatePort],
  });
  try {
    const issued = await app.state.issueDevice({
      name: "Previous iPhone",
      type: "iphone",
      clientVersion: "1",
    });
    await assert.rejects(
      app.service.setEnabled(true),
      (error: unknown) =>
        error instanceof AidenRemotePortInUseError &&
        error.code === "remote_port_in_use" &&
        error.lanPort === pairedPort,
    );
    const status = await app.service.status();
    assert.equal(status.errorCode, "remote_port_in_use");
    assert.match(status.error ?? "", /Stop the other Aiden profile/u);
    assert.equal(status.error?.includes("EADDRINUSE"), false);
    assert.equal(app.persisted().lanPort, pairedPort);
    assert.equal(app.persisted().lanPortCommitted, false);
    assert.equal(app.bonjour.starts, 0);
    assert.equal(await canBind(alternatePort), true);
    // A removed device stays listed but strands nothing, so the profile is fresh again and moves.
    assert.equal(await app.state.revokeDevice(issued.device.id), true);
    await app.service.setEnabled(true);
    assert.equal(app.persisted().lanPort, alternatePort);
    assert.equal(app.persisted().lanPortCommitted, true);
    assert.deepEqual(
      app.bonjour.inputs.map((input) => input.port),
      [alternatePort],
    );
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("a paired profile moves only after explicit endpoint repair", async () => {
  const [pairedPort, alternatePort] = await availablePortPairs(2);
  const blocker = await reservePort(pairedPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: pairedPort,
    portCandidates: [pairedPort, alternatePort],
  });
  try {
    await app.state.issueDevice({ name: "Previous iPhone", type: "iphone", clientVersion: "1" });
    await assert.rejects(app.service.setEnabled(true), AidenRemotePortInUseError);

    await app.service.moveToAvailablePort();

    const status = await app.service.status();
    assert.equal(status.running, true);
    assert.equal(status.enabled, true);
    assert.equal(status.errorCode, undefined);
    assert.equal(app.persisted().lanPort, alternatePort);
    assert.equal(app.persisted().lanPortCommitted, true);
    assert.deepEqual(await insecureHealth(alternatePort), {
      status: 200,
      body: { ok: true, protocolVersion: 1 },
    });
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("explicit endpoint repair fails closed when Tailscale routes cannot be inventoried", async () => {
  const [pairedPort, alternatePort] = await availablePortPairs(2);
  const blocker = await reservePort(pairedPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: pairedPort,
    portCandidates: [pairedPort, alternatePort],
    tailscaleStatusFailureAtCall: 2,
  });
  try {
    await app.state.issueDevice({ name: "Previous iPhone", type: "iphone", clientVersion: "1" });
    await assert.rejects(app.service.setEnabled(true), AidenRemotePortInUseError);

    await assert.rejects(app.service.moveToAvailablePort(), /verify existing Tailscale routes/u);

    const status = await app.service.status();
    assert.equal(status.errorCode, "remote_port_in_use");
    assert.equal(app.persisted().lanPort, pairedPort);
    assert.equal(await canBind(alternatePort), true);
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("explicitly disabling Remote Access clears stale port remediation", async () => {
  const [pairedPort, alternatePort] = await availablePortPairs(2);
  const blocker = await reservePort(pairedPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: pairedPort,
    portCandidates: [pairedPort, alternatePort],
  });
  try {
    await app.state.issueDevice({ name: "Previous iPhone", type: "iphone", clientVersion: "1" });
    await assert.rejects(app.service.setEnabled(true), AidenRemotePortInUseError);
    await app.service.setEnabled(false);

    const status = await app.service.status();
    assert.equal(status.errorCode, undefined);
    await assert.rejects(
      app.service.moveToAvailablePort(),
      /does not currently need a different port/u,
    );
    assert.equal(app.persisted().enabled, false);
    assert.equal(app.persisted().lanPort, pairedPort);
    assert.equal(await canBind(alternatePort), true);
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("explicit endpoint repair refuses to orphan an owned Tailscale route", async () => {
  const [pairedPort, alternatePort] = await availablePortPairs(2);
  const blocker = await reservePort(pairedPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: pairedPort,
    portCandidates: [pairedPort, alternatePort],
    initial: (state) => {
      state.tailscaleOwnership = {
        path: "/api/aiden/v1",
        target: `http://127.0.0.1:${pairedPort + 1}/api/aiden/v1`,
      };
    },
  });
  try {
    await assert.rejects(app.service.setEnabled(true), AidenRemotePortInUseError);
    await assert.rejects(
      app.service.moveToAvailablePort(),
      /Disconnect this profile's Tailscale Serve route/u,
    );
    assert.equal(app.persisted().lanPort, pairedPort);
    assert.equal(await canBind(alternatePort), true);
  } finally {
    await app.cleanup();
    await closeReservedPort(blocker);
  }
});

test("candidate exhaustion leaves a fresh profile uncommitted and publishes nothing", async () => {
  const [firstPort, secondPort] = await availablePortPairs(2);
  const firstBlocker = await reservePort(firstPort, "::");
  const secondBlocker = await reservePort(secondPort, "::");
  const app = await fixture({
    mode: "both",
    lanPort: firstPort,
    portCandidates: [firstPort, secondPort],
  });
  try {
    await assert.rejects(app.service.setEnabled(true), AidenRemotePortInUseError);
    assert.equal(app.persisted().lanPort, firstPort);
    assert.equal(app.persisted().lanPortCommitted, false);
    assert.equal(app.persisted().enabled, false);
    assert.equal(app.bonjour.starts, 0);
  } finally {
    await app.cleanup();
    await Promise.all([closeReservedPort(firstBlocker), closeReservedPort(secondBlocker)]);
  }
});

test("a failed endpoint commit releases every listener and never advertises", async () => {
  const port = await availablePortPair();
  let heldSocket: Socket | undefined;
  let heldSocketClosed: Promise<void> | undefined;
  const app = await fixture({
    mode: "both",
    lanPort: port,
    portCandidates: [port],
    failSaveWhen: (document) => document.lanPortCommitted,
    afterListenerBound: async ({ transport }) => {
      if (transport !== "lan") return;
      heldSocket = await heldConnection(port);
      heldSocketClosed = socketClosed(heldSocket);
    },
  });
  try {
    await within(assert.rejects(app.service.setEnabled(true), /disk unavailable/u));
    if (heldSocketClosed) await within(heldSocketClosed);
    assert.equal(heldSocket?.destroyed, true);
    assert.equal(await canBind(port), true);
    assert.equal(await canBind(port + 1), true);
    assert.equal(app.persisted().lanPortCommitted, false);
    assert.equal(app.bonjour.starts, 0);
  } finally {
    await app.cleanup();
  }
});

test("Bonjour launch rejection rolls back listeners and never reports a running service", async () => {
  const port = await availablePortPair();
  const app = await fixture({
    mode: "both",
    lanPort: port,
    portCandidates: [port],
    failBonjourStart: true,
  });
  try {
    await assert.rejects(app.service.setEnabled(true), /dns-sd unavailable/u);
    const status = await app.service.status();
    assert.equal(status.running, false);
    assert.equal(
      status.error,
      "Local network discovery could not start. Restart Remote Access to try again.",
    );
    assert.equal(status.error?.includes("dns-sd unavailable"), false);
    assert.equal(await canBind(port), true);
    assert.equal(await canBind(port + 1), true);
    assert.equal(app.persisted().enabled, false);
  } finally {
    await app.cleanup();
  }
});

test("unexpected Bonjour termination stops the transport and exposes safe recovery", async () => {
  const app = await fixture({ mode: "both" });
  try {
    await app.service.setEnabled(true);
    app.bonjour.failure?.(new Error("private dns-sd detail"));
    const status = await app.service.status();
    assert.equal(status.running, false);
    assert.equal(
      status.error,
      "Local network discovery stopped unexpectedly. Restart Remote Access to try again.",
    );
    assert.equal(status.error?.includes("private dns-sd detail"), false);
  } finally {
    await app.cleanup();
  }
});

test("a failed workspace API build is retried by the next enable instead of wedging Remote Access", async () => {
  type WorkspaceApi = Awaited<ReturnType<NonNullable<AidenRemoteServiceOptions["workspaceApi"]>>>;
  const workspaceApis = memoizeAidenRemoteWorkspaceApi<WorkspaceApi>();
  const builds: string[] = [];
  let failNextBuild = true;
  const app = await fixture({
    workspaceApi: (instanceId) =>
      workspaceApis(instanceId, async () => {
        builds.push(instanceId);
        if (failNextBuild) {
          failNextBuild = false;
          throw new Error("operations journal unavailable");
        }
        return {
          workspaces: {} as WorkspaceApi["workspaces"],
          workspaceBrowser: {} as WorkspaceApi["workspaceBrowser"],
        };
      }),
  });
  try {
    await app.service.initialize();
    await assert.rejects(app.service.setEnabled(true), /operations journal unavailable/u);
    assert.equal((await app.service.status()).running, false);

    await app.service.setEnabled(true);
    assert.equal((await app.service.status()).running, true);
    assert.equal(builds.length, 2);

    // A successful build is shared by later starts of the same instance.
    await app.service.setEnabled(false);
    await app.service.setEnabled(true);
    assert.equal((await app.service.status()).running, true);
    assert.equal(builds.length, 2);
    assert.equal(new Set(builds).size, 1);
  } finally {
    await app.cleanup();
  }
});

test("disabled startup creates no identity, listener, or Bonjour advertisement", async () => {
  const app = await fixture();
  try {
    await app.service.initialize();
    assert.deepEqual(await app.service.status(), {
      enabled: false,
      running: false,
      connectionMode: "lan",
      lanPort: app.persisted().lanPort,
      tailscaleConnected: false,
      tailscaleInstalled: false,
      tailscaleRouteState: "unavailable",
      pairedDeviceCount: 0,
      approvedRootCount: 0,
    });
    assert.equal(app.identityLoads(), 0);
    assert.equal(app.bonjour.starts, 0);
  } finally {
    await app.cleanup();
  }
});

test("Bonjour labels disambiguate duplicate Mac names with a stable bounded instance suffix", () => {
  const first = aidenRemoteBonjourServiceName("Studio Mac", "instance_aaaaaa");
  const second = aidenRemoteBonjourServiceName("Studio Mac", "instance_bbbbbb");
  assert.match(first, /^Studio Mac \[[a-f0-9]{6}\]$/u);
  assert.match(second, /^Studio Mac \[[a-f0-9]{6}\]$/u);
  assert.notEqual(first, second);
  assert.ok(
    Buffer.byteLength(aidenRemoteBonjourServiceName("🖥️".repeat(80), "instance_cccccc"), "utf8") <=
      63,
  );
});

test("explicit enable serves authenticated API shell over LAN HTTPS and stops cleanly", async () => {
  const app = await fixture();
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    const health = await insecureHealth(app.persisted().lanPort);
    assert.deepEqual(health, { status: 200, body: { ok: true, protocolVersion: 1 } });
    assert.equal(app.bonjour.starts, 1);
    assert.equal((await app.service.status()).running, true);
    await app.service.setEnabled(false);
    assert.equal((await app.service.status()).running, false);
    assert.equal(app.persisted().enabled, false);
  } finally {
    await app.cleanup();
  }
});

async function servedCertificate(port: number): Promise<X509Certificate> {
  return new Promise((resolve, reject) => {
    const request = https.get(
      `https://127.0.0.1:${port}/api/aiden/v1/health`,
      { rejectUnauthorized: false, timeout: 3_000, agent: false },
      (response) => {
        const socket = response.socket as import("node:tls").TLSSocket;
        resolve(new X509Certificate(socket.getPeerCertificate().raw));
        response.resume();
      },
    );
    request.once("error", reject);
  });
}

test("a running LAN listener serves a renewed certificate without a restart or a new key", async () => {
  let identityClock = new Date();
  const app = await fixture({ identityNow: () => identityClock, tlsRefreshIntervalMs: 25 });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    const port = app.persisted().lanPort;
    const original = await servedCertificate(port);

    // Advance the identity clock into the renewal window so the next load reissues.
    identityClock = new Date(Date.parse(original.validTo) - 60 * 60 * 1_000);
    let renewed = original;
    const deadline = Date.now() + 5_000;
    while (renewed.serialNumber === original.serialNumber && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 25));
      renewed = await servedCertificate(port);
    }

    assert.notEqual(
      renewed.serialNumber,
      original.serialNumber,
      "the renewed certificate is served",
    );
    assert.equal(
      renewed.publicKey.export({ type: "spki", format: "der" }).toString("base64"),
      original.publicKey.export({ type: "spki", format: "der" }).toString("base64"),
      "paired devices' SPKI pin stays valid",
    );
    assert.equal(app.persisted().lanPort, port);
    assert.equal(app.bonjour.starts, 1, "the listener was not restarted");
  } finally {
    await app.cleanup();
  }
});

test("renaming the Mac updates authenticated projection and Bonjour without rotating identity", async () => {
  const app = await fixture();
  try {
    await app.service.setEnabled(true);
    const { bootstrap } = await app.service.beginPairing("lan");
    const paired = await insecureJson<{ deviceId: string; credential: string }>(
      app.persisted().lanPort,
      "/api/aiden/v1/pairing/exchange",
      {
        method: "POST",
        body: {
          secret: bootstrap.secret,
          deviceName: "Phone",
          deviceType: "iphone",
          clientVersion: "1",
        },
      },
    );
    const identity = app.persisted().instanceId;
    const deviceId = paired.body.deviceId;
    await app.service.setDisplayName("Studio Mac");
    const projection = await insecureJson<{ instanceId: string; name: string }>(
      app.persisted().lanPort,
      "/api/aiden/v1/server",
      {
        headers: {
          authorization: `Bearer ${paired.body.credential}`,
          "aiden-protocol-version": "1",
        },
      },
    );
    assert.equal(projection.status, 200);
    assert.equal(projection.body.instanceId, identity);
    assert.equal(projection.body.name, "Studio Mac");
    assert.equal(app.persisted().instanceId, identity);
    assert.equal((await app.state.listDevices())[0]?.id, deviceId);
    assert.equal(app.bonjour.inputs[app.bonjour.inputs.length - 1]?.displayName, "Studio Mac");
  } finally {
    await app.cleanup();
  }
});

test("a paired device is never granted a capability the host's /server does not offer", async () => {
  // No workspace API: none of the progress surfaces (tasks, agents, questions,
  // app controls, skills) is served on this host.
  const app = await fixture();
  try {
    await app.service.setEnabled(true);
    const { bootstrap } = await app.service.beginPairing("lan");
    const paired = await insecureJson<{ credential: string; capabilities: string[] }>(
      app.persisted().lanPort,
      "/api/aiden/v1/pairing/exchange",
      {
        method: "POST",
        body: {
          secret: bootstrap.secret,
          deviceName: "Phone",
          deviceType: "iphone",
          clientVersion: "1",
          acceptsProgressCapabilities: true,
        },
      },
    );
    assert.equal(paired.status, 200);
    const server = await insecureJson<{ capabilities: string[]; serverCapabilities: string[] }>(
      app.persisted().lanPort,
      "/api/aiden/v1/server",
      {
        headers: {
          authorization: `Bearer ${paired.body.credential}`,
          "aiden-protocol-version": "1",
        },
      },
    );
    assert.equal(server.status, 200);
    assert.deepEqual(
      paired.body.capabilities.filter(
        (capability) => !server.body.serverCapabilities.includes(capability),
      ),
      [],
    );
    assert.deepEqual([...server.body.capabilities].sort(), [...paired.body.capabilities].sort());
  } finally {
    await app.cleanup();
  }
});

test("Tailscale connect ownership persists only after connect and explicit disable clears only it", async () => {
  const app = await fixture("both");
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    await app.service.connectTailscale();
    assert.equal(app.tailscale.connects, 1);
    assert.deepEqual(app.tailscale.targets, [
      `http://127.0.0.1:${app.persisted().lanPort + 1}/api/aiden/v1`,
    ]);
    assert.equal(app.persisted().tailscaleOwnership?.path, "/api/aiden/v1");
    await app.service.setEnabled(false);
    assert.equal(app.tailscale.disconnects, 1);
    assert.equal(app.persisted().tailscaleOwnership, undefined);
    assert.equal(app.persisted().enabled, false);
  } finally {
    await app.cleanup();
  }
});

test("Tailscale operator denial resolves as a settings latch instead of rejecting connect", async () => {
  const app = await fixture({ mode: "both", connectFailsWith: "tailscale_permission_denied" });
  try {
    await app.service.setEnabled(true);
    await app.service.connectTailscale();
    const status = await app.service.status();
    assert.equal(status.tailscaleErrorCode, "permission_denied");
    assert.equal(status.tailscaleConnected, false);
    assert.equal(app.persisted().tailscaleOwnership, undefined);
    assert.equal(app.tailscale.connects, 1);
  } finally {
    await app.cleanup();
  }
});

test("Tailscale operator denial latch clears after a successful connect", async () => {
  const app = await fixture({ mode: "both", connectFailsWith: "tailscale_permission_denied" });
  try {
    await app.service.setEnabled(true);
    await app.service.connectTailscale();
    assert.equal((await app.service.status()).tailscaleErrorCode, "permission_denied");
    app.tailscale.connect = async (
      target: string,
      _ownership?: { path: "/api/aiden/v1"; target: string },
      persistOwnership?: (ownership: { path: "/api/aiden/v1"; target: string }) => Promise<void>,
    ) => {
      const ownership = { path: "/api/aiden/v1" as const, target };
      await persistOwnership?.(ownership);
      return ownership;
    };
    await app.service.connectTailscale();
    assert.equal((await app.service.status()).tailscaleErrorCode, undefined);
    assert.equal(app.persisted().tailscaleOwnership?.path, "/api/aiden/v1");
  } finally {
    await app.cleanup();
  }
});

test("Tailscale pairing TLS probe failures stay classified and create no pairing session", async () => {
  const app = await fixture({
    mode: "both",
    tailscaleAssessment: { state: "owned" },
    resolveTlsEndpointPin: async () => {
      throw new Error("Aiden Remote TLS endpoint timed out.");
    },
    initial: (state) => {
      state.tailscaleOwnership = {
        path: "/api/aiden/v1",
        target: `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`,
      };
    },
  });
  try {
    await app.service.setEnabled(true);
    await assert.rejects(
      app.service.beginPairing("tailscale"),
      (error: unknown) =>
        error instanceof AidenRemoteTlsEndpointError && error.code === "timed_out",
    );
    assert.equal(app.service.pairingStatus(), undefined);
  } finally {
    await app.cleanup();
  }
});

test("Tailscale connect removes only a persisted origin-only route before canonical migration", async () => {
  const app = await fixture("both");
  const legacyTarget = `http://127.0.0.1:${app.persisted().lanPort + 1}`;
  try {
    await app.state.commitTailscaleOutcome({ path: "/api/aiden/v1", target: legacyTarget });
    const committedTargets: Array<string | undefined> = [];
    const commitTailscaleOutcome = app.state.commitTailscaleOutcome.bind(app.state);
    app.state.commitTailscaleOutcome = async (ownership) => {
      committedTargets.push(ownership?.target);
      return commitTailscaleOutcome(ownership);
    };
    await app.service.initialize();
    await app.service.setEnabled(true);
    await app.service.connectTailscale();
    assert.deepEqual(app.tailscale.disconnectTargets, [legacyTarget]);
    assert.deepEqual(app.tailscale.targets, [`${legacyTarget}/api/aiden/v1`]);
    assert.equal(app.persisted().tailscaleOwnership?.target, `${legacyTarget}/api/aiden/v1`);
    assert.deepEqual(committedTargets, [undefined, `${legacyTarget}/api/aiden/v1`]);
    assert.equal(app.persisted().tailscalePendingOutcome, undefined);
  } finally {
    await app.cleanup();
  }
});

test("Tailscale connect repoints an exactly owned pre-migration development route", async () => {
  const [legacyPort, migratedPort] = await availablePortPairs(2);
  const legacyTarget = `http://127.0.0.1:${legacyPort + 1}/api/aiden/v1`;
  const migratedTarget = `http://127.0.0.1:${migratedPort + 1}/api/aiden/v1`;
  const app = await fixture({
    mode: "both",
    lanPort: migratedPort,
    initial: (state) => {
      state.lanPortCommitted = true;
      state.tailscaleOwnership = { path: "/api/aiden/v1", target: legacyTarget };
    },
    tailscaleServeStatus: {
      TCP: { "443": { HTTPS: true } },
      Web: {
        "aiden.tailnet.ts.net:443": {
          Handlers: { "/api/aiden/v1": { Proxy: legacyTarget } },
        },
      },
    },
  });
  try {
    await app.service.setEnabled(true);
    await app.service.connectTailscale();
    assert.deepEqual(app.tailscale.disconnectTargets, [legacyTarget]);
    assert.deepEqual(app.tailscale.targets, [migratedTarget]);
    assert.equal(app.persisted().tailscaleOwnership?.target, migratedTarget);
  } finally {
    await app.cleanup();
  }
});

test("Tailscale disconnect clears an exactly owned pre-migration development route", async () => {
  const [legacyPort, migratedPort] = await availablePortPairs(2);
  const legacyTarget = `http://127.0.0.1:${legacyPort + 1}/api/aiden/v1`;
  const app = await fixture({
    mode: "both",
    lanPort: migratedPort,
    initial: (state) => {
      state.lanPortCommitted = true;
      state.tailscaleOwnership = { path: "/api/aiden/v1", target: legacyTarget };
    },
    tailscaleServeStatus: {
      TCP: { "443": { HTTPS: true } },
      Web: {
        "aiden.tailnet.ts.net:443": {
          Handlers: { "/api/aiden/v1": { Proxy: legacyTarget } },
        },
      },
    },
  });
  try {
    await app.service.setEnabled(true);
    await app.service.disconnectTailscale();
    assert.deepEqual(app.tailscale.disconnectTargets, [legacyTarget]);
    assert.equal(app.persisted().tailscaleOwnership, undefined);
  } finally {
    await app.cleanup();
  }
});

test("Tailscale takeover review stays main-owned and persists only after confirmed takeover", async () => {
  const app = await fixture({ mode: "both", enableTailscaleTakeover: true });
  try {
    await app.service.setEnabled(true);
    assert.equal((await app.service.status()).tailscaleRouteState, "other_aiden_stale");
    const review = await app.service.reviewTailscaleTakeover();
    assert.equal(app.persisted().tailscaleOwnership, undefined);
    await app.service.takeOverTailscale(review.token);
    assert.equal(app.persisted().tailscaleOwnership?.path, "/api/aiden/v1");
    assert.equal(
      app.persisted().tailscaleOwnership?.target,
      `http://127.0.0.1:${app.persisted().lanPort + 1}/api/aiden/v1`,
    );
  } finally {
    await app.cleanup();
  }
});

test("service status consumes one atomic Tailscale route inspection", async () => {
  const serveStatus: AidenTailscaleStatus = {
    TCP: { "443": { HTTPS: true } },
    Web: {
      "aiden.tailnet.ts.net:443": {
        Handlers: {
          "/api/aiden/v1": {
            Proxy: "http://127.0.0.1:49221/api/aiden/v1",
          },
        },
      },
    },
  };
  const app = await fixture({
    mode: "both",
    tailscaleInspection: {
      connectionStatus: {
        installed: true,
        dnsName: "aiden.tailnet.ts.net",
        httpsAvailable: true,
        serveStatus,
      },
      assessment: { state: "other_aiden_live" },
    },
  });
  try {
    await app.service.setEnabled(true);
    app.tailscale.statusCalls = 0;
    app.tailscale.assessmentCalls = 0;
    app.tailscale.inspectionCalls = 0;
    const status = await app.service.status();
    assert.equal(status.tailscaleRouteState, "other_aiden_live");
    assert.equal(status.tailscaleInstalled, true);
    assert.equal(status.tailscaleEndpoint, "https://aiden.tailnet.ts.net/api/aiden/v1");
    assert.equal(app.tailscale.inspectionCalls, 1);
    assert.equal(app.tailscale.statusCalls, 0);
    assert.equal(app.tailscale.assessmentCalls, 0);
  } finally {
    await app.cleanup();
  }
});

test("Funnel and unavailable owned routes are not presented or paired as connected", async () => {
  for (const assessment of [
    { state: "funnel_conflict" as const },
    { state: "owned" as const, errorCode: "not_connected" as const },
    { state: "owned" as const, errorCode: "https_unavailable" as const },
  ]) {
    const app = await fixture({
      mode: "both",
      tailscaleAssessment: assessment,
      initial: (state) => {
        state.tailscaleOwnership = {
          path: "/api/aiden/v1",
          target: `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`,
        };
      },
    });
    try {
      await app.service.setEnabled(true);
      const status = await app.service.status();
      assert.equal(status.tailscaleRouteState, assessment.state);
      assert.equal(status.tailscaleConnected, false);
      await assert.rejects(app.service.beginPairing("tailscale"), /not privately connected/u);
    } finally {
      await app.cleanup();
    }
  }
});

test("a persisted Tailscale handler without TCP 443 HTTPS is neither connected nor pairable", async () => {
  let target = "";
  const app = await fixture({
    mode: "both",
    initial: (state) => {
      target = `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`;
      state.tailscaleOwnership = { path: "/api/aiden/v1", target };
    },
    tailscaleServeStatus: {
      Web: {
        "aiden.tailnet.ts.net:443": {
          Handlers: { "/api/aiden/v1": { Proxy: target } },
        },
      },
    },
  });
  try {
    await app.service.setEnabled(true);
    const status = await app.service.status();
    assert.equal(status.tailscaleConnected, false);
    assert.equal(status.tailscaleRouteState, "unavailable");
    await assert.rejects(app.service.beginPairing("tailscale"), /not privately connected/u);
  } finally {
    await app.cleanup();
  }
});

test("a durable unknown Tailscale outcome blocks pairing until explicit reconciliation", async () => {
  let target = "";
  const app = await fixture({
    mode: "both",
    initial: (state) => {
      target = `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`;
      state.tailscalePendingOutcome = {
        operation: "connect",
        target,
        beforeFingerprint: "a".repeat(64),
        preservedFingerprint: "b".repeat(64),
        normalizeListenerScaffolding: false,
        createdAt: 1_000,
      };
    },
  });
  try {
    await app.service.setEnabled(true);
    assert.equal((await app.service.status()).tailscaleRouteState, "reconciliation_required");
    await assert.rejects(
      app.service.beginPairing("tailscale"),
      /Verify the previous Tailscale route update/u,
    );
    await app.service.reconcileTailscale();
    assert.equal(app.tailscale.reconciles, 1);
    assert.deepEqual(app.persisted().tailscaleOwnership, { path: "/api/aiden/v1", target });
    assert.equal(app.persisted().tailscalePendingOutcome, undefined);
  } finally {
    await app.cleanup();
  }
});

test("a pending disconnect blocks every direct Tailscale operation and pairing until reconciliation", async () => {
  let target = "";
  const app = await fixture({
    mode: "both",
    initial: (state) => {
      target = `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`;
      state.tailscaleOwnership = { path: "/api/aiden/v1", target };
      state.tailscalePendingOutcome = {
        operation: "disconnect",
        target,
        previousTarget: target,
        beforeFingerprint: "a".repeat(64),
        preservedFingerprint: "b".repeat(64),
        normalizeListenerScaffolding: false,
        createdAt: 1_000,
      };
    },
  });
  try {
    await app.service.setEnabled(true);
    for (const action of [
      () => app.service.connectTailscale(),
      () => app.service.disconnectTailscale(),
      () => app.service.reviewTailscaleTakeover(),
      () => app.service.takeOverTailscale("A".repeat(32)),
    ]) {
      await assert.rejects(action(), /tailscale_reconciliation_required/u);
    }
    await assert.rejects(
      app.service.beginPairing("tailscale"),
      /Verify the previous Tailscale route update/u,
    );
    await app.service.reconcileTailscale();
    assert.equal(app.persisted().tailscaleOwnership, undefined);
    assert.equal(app.persisted().tailscalePendingOutcome, undefined);
  } finally {
    await app.cleanup();
  }
});

test("pairing windows expose no secret until a local desktop action begins one", async () => {
  const app = await fixture();
  try {
    await app.service.setEnabled(true);
    const pairing = await app.service.beginPairing("lan");
    const { bootstrap } = pairing;
    assert.equal(
      bootstrap.endpoint,
      `https://aiden-test.local:${app.persisted().lanPort}/api/aiden/v1`,
    );
    assert.match(bootstrap.secret, /^[A-Za-z0-9_-]{43}$/u);
    assert.match(bootstrap.serverSpkiSha256, /^sha256\/[A-Za-z0-9+/]{43}=$/u);
    const qr = JSON.parse(app.service.pairingQrPayload(bootstrap, "lan"));
    assert.equal(qr.kind, "aiden-pairing-v1");
    assert.equal(qr.bootstrap.secret, bootstrap.secret);
    assert.equal(qr.trust.mode, "private-ca");
    assert.ok(Buffer.from(qr.trust.caCertificateDerBase64, "base64").length > 100);
    assert.equal(JSON.stringify(await app.service.status()).includes(bootstrap.secret), false);
  } finally {
    await app.cleanup();
  }
});

test("revoked devices can re-pair through a fresh local window without reviving the old credential", async () => {
  const app = await fixture();
  try {
    await app.service.setEnabled(true);
    const { bootstrap: firstBootstrap } = await app.service.beginPairing("lan");
    const first = await insecureJson<{ deviceId: string; credential: string }>(
      app.persisted().lanPort,
      "/api/aiden/v1/pairing/exchange",
      {
        method: "POST",
        body: {
          secret: firstBootstrap.secret,
          deviceName: "Physical iPhone",
          deviceType: "iphone",
          clientVersion: "1.0",
        },
      },
    );
    assert.equal(first.status, 200);
    assert.match(first.body.credential, /^[A-Za-z0-9_-]{43}$/u);
    assert.equal(await app.state.revokeDevice(first.body.deviceId), true);

    const { bootstrap: repairBootstrap } = await app.service.beginPairing("lan");
    assert.notEqual(repairBootstrap.secret, firstBootstrap.secret);
    const repaired = await insecureJson<{ deviceId: string; credential: string }>(
      app.persisted().lanPort,
      "/api/aiden/v1/pairing/exchange",
      {
        method: "POST",
        body: {
          secret: repairBootstrap.secret,
          deviceName: "Physical iPhone",
          deviceType: "iphone",
          clientVersion: "1.0",
        },
      },
    );
    assert.equal(repaired.status, 200);
    assert.notEqual(repaired.body.deviceId, first.body.deviceId);
    assert.notEqual(repaired.body.credential, first.body.credential);

    const headers = (credential: string) => ({
      authorization: `Bearer ${credential}`,
      "aiden-protocol-version": "1",
    });
    const oldCredential = await insecureJson<{ error: { code: string } }>(
      app.persisted().lanPort,
      "/api/aiden/v1/server",
      { headers: headers(first.body.credential) },
    );
    assert.equal(oldCredential.status, 403);
    assert.equal(oldCredential.body.error.code, "credential_revoked");
    const replacementCredential = await insecureJson<{ instanceId: string }>(
      app.persisted().lanPort,
      "/api/aiden/v1/server",
      { headers: headers(repaired.body.credential) },
    );
    assert.equal(replacementCredential.status, 200);
    assert.equal(replacementCredential.body.instanceId, app.persisted().instanceId);

    const serialized = JSON.stringify(app.persisted());
    assert.equal(serialized.includes(first.body.credential), false);
    assert.equal(serialized.includes(repaired.body.credential), false);
  } finally {
    await app.cleanup();
  }
});

test("two paired devices authenticate independently and revoking one leaves the other active", async () => {
  const app = await fixture();
  try {
    await app.service.setEnabled(true);
    const pairDevice = async (deviceName: string) => {
      const { bootstrap } = await app.service.beginPairing("lan");
      const exchange = await insecureJson<{ deviceId: string; credential: string }>(
        app.persisted().lanPort,
        "/api/aiden/v1/pairing/exchange",
        {
          method: "POST",
          body: {
            secret: bootstrap.secret,
            deviceName,
            deviceType: "iphone",
            clientVersion: "1.0",
          },
        },
      );
      assert.equal(exchange.status, 200);
      return exchange.body;
    };
    const first = await pairDevice("Personal iPhone");
    const second = await pairDevice("Travel iPhone");
    assert.notEqual(first.deviceId, second.deviceId);
    assert.notEqual(first.credential, second.credential);

    const authenticate = (credential: string) =>
      insecureJson<{ instanceId: string }>(app.persisted().lanPort, "/api/aiden/v1/server", {
        headers: {
          authorization: `Bearer ${credential}`,
          "aiden-protocol-version": "1",
        },
      });
    const [firstServer, secondServer] = await Promise.all([
      authenticate(first.credential),
      authenticate(second.credential),
    ]);
    assert.equal(firstServer.status, 200);
    assert.equal(secondServer.status, 200);
    assert.equal(firstServer.body.instanceId, app.persisted().instanceId);
    assert.equal(secondServer.body.instanceId, app.persisted().instanceId);

    assert.equal(
      await revokeAidenRemoteRuntimeDevice(
        {
          state: app.state,
          workspaceOwners: { revokeDevice: () => undefined },
        },
        first.deviceId,
      ),
      true,
    );
    const revoked = await insecureJson<{ error: { code: string } }>(
      app.persisted().lanPort,
      "/api/aiden/v1/server",
      {
        headers: {
          authorization: `Bearer ${first.credential}`,
          "aiden-protocol-version": "1",
        },
      },
    );
    const unaffected = await authenticate(second.credential);
    assert.equal(revoked.status, 403);
    assert.equal(revoked.body.error.code, "credential_revoked");
    assert.equal(unaffected.status, 200);
    assert.equal(unaffected.body.instanceId, app.persisted().instanceId);

    const devices = (await app.state.snapshot()).devices;
    const firstDevice = devices.find(({ id }) => id === first.deviceId);
    const secondDevice = devices.find(({ id }) => id === second.deviceId);
    assert.ok(firstDevice?.revokedAt);
    assert.ok((firstDevice?.lastSeenAt ?? 0) > 0);
    assert.equal(secondDevice?.revokedAt, undefined);
    assert.ok((secondDevice?.lastSeenAt ?? 0) > 0);

    const serialized = JSON.stringify(app.persisted());
    assert.equal(serialized.includes(first.credential), false);
    assert.equal(serialized.includes(second.credential), false);
  } finally {
    await app.cleanup();
  }
});

for (const errorCode of ["not_connected", "https_unavailable", "status_unavailable"] as const) {
  test(`Tailscale ${errorCode} supersedes an earlier operator denial`, async () => {
    const assessment: { state: "available" | "unavailable"; errorCode?: typeof errorCode } = {
      state: "available",
    };
    const app = await fixture({
      mode: "both",
      connectFailsWith: "tailscale_permission_denied",
      tailscaleAssessment: assessment,
    });
    try {
      await app.service.setEnabled(true);
      await app.service.connectTailscale();
      assert.equal((await app.service.status()).tailscaleErrorCode, "permission_denied");
      assessment.state = "unavailable";
      assessment.errorCode = errorCode;
      assert.equal((await app.service.status()).tailscaleErrorCode, errorCode);
    } finally {
      await app.cleanup();
    }
  });
}

test("guided LAN setup enables access and issues one expiring pairing in one operation", async () => {
  const f = await fixture();
  try {
    const before = await f.state.snapshot();
    const pairing = await f.service.setupPairing("lan", before);
    assert.ok(pairing.qrPayload);
    assert.ok(pairing.manualCode);
    assert.equal((await f.state.snapshot()).enabled, true);
    assert.equal((await f.service.status()).running, true);
    assert.equal(f.tailscale.connects, 0);
    assert.equal(f.service.pairingStatus()?.state, "awaiting_scan");
    await assert.rejects(f.service.setupPairing("lan", await f.state.snapshot()), /already open/);
    assert.equal(f.service.pairingStatus()?.sessionId, pairing.sessionId);
  } finally {
    await f.cleanup();
  }
});

test("guided setup rejects a stale review before enabling listeners", async () => {
  const f = await fixture();
  try {
    const before = await f.state.snapshot();
    await f.service.setConnectionMode("both");
    await assert.rejects(f.service.setupPairing("lan", before), /changed/);
    assert.equal((await f.state.snapshot()).enabled, false);
    assert.equal(f.bonjour.starts, 0);
  } finally {
    await f.cleanup();
  }
});

test("guided setup checks Tailscale prerequisites without changing access", async () => {
  const f = await fixture({
    tailscaleInspection: {
      connectionStatus: { installed: false },
      assessment: { state: "unavailable" },
    },
  });
  try {
    const before = await f.state.snapshot();
    await assert.rejects(f.service.setupPairing("tailscale", before), /tailscale_not_installed/);
    assert.deepEqual(await f.state.snapshot(), before);
    assert.equal(f.tailscale.connects, 0);
    assert.equal(f.bonjour.starts, 0);
  } finally {
    await f.cleanup();
  }
});

test("guided Tailscale setup enables the owned route and returns a sealed code", async () => {
  const f = await fixture({ tailscaleAssessment: { state: "owned" } });
  try {
    const pairing = await f.service.setupPairing("tailscale", await f.state.snapshot());
    assert.ok(pairing.qrPayload);
    assert.equal(f.tailscale.connects, 1);
    assert.equal((await f.state.snapshot()).connectionMode, "tailscale");
    assert.ok((await f.state.snapshot()).tailscaleOwnership);
  } finally {
    await f.cleanup();
  }
});

test("guided setup rolls back newly enabled listeners if its owning window closes", async () => {
  let current = true;
  const f = await fixture({
    afterListenerBound: async () => {
      current = false;
    },
  });
  try {
    await assert.rejects(
      f.service.setupPairing("lan", await f.state.snapshot(), () => current),
      /cancelled/,
    );
    assert.equal((await f.state.snapshot()).enabled, false);
    assert.equal((await f.service.status()).running, false);
    assert.equal(f.service.pairingStatus(), undefined);
  } finally {
    await f.cleanup();
  }
});

test("a failed fresh Tailscale pairing restores the original connection mode", async () => {
  const f = await fixture({ tailscaleAssessment: { state: "unrelated_conflict" } });
  try {
    const before = await f.state.snapshot();
    await assert.rejects(f.service.setupPairing("tailscale", before));
    const after = await f.state.snapshot();
    assert.equal(after.enabled, false);
    assert.equal(after.connectionMode, before.connectionMode);
    assert.equal(after.tailscaleOwnership, undefined);
    assert.equal((await f.service.status()).running, false);
  } finally {
    await f.cleanup();
  }
});

test("a route-cleanup failure still disables fresh local access and restores its mode", async () => {
  const f = await fixture({
    tailscaleAssessment: { state: "unrelated_conflict" },
    failTailscaleDisconnect: true,
  });
  try {
    const before = await f.state.snapshot();
    await assert.rejects(
      f.service.setupPairing("tailscale", before),
      /Local access was turned off, but the new Tailscale route could not be removed/u,
    );
    const after = await f.state.snapshot();
    assert.equal(after.enabled, false);
    assert.equal(after.connectionMode, before.connectionMode);
    assert.ok(after.tailscaleOwnership);
    assert.equal((await f.service.status()).running, false);
    assert.equal(f.tailscale.disconnects, 1);
  } finally {
    await f.cleanup();
  }
});

test("a route-cleanup failure preserves existing local access and reports that outcome", async () => {
  const f = await fixture({
    mode: "both",
    tailscaleAssessment: { state: "unrelated_conflict" },
    failTailscaleDisconnect: true,
  });
  try {
    await f.service.setEnabled(true);
    const before = await f.state.snapshot();
    await assert.rejects(
      f.service.setupPairing("tailscale", before),
      /Existing local access stayed on/u,
    );
    const after = await f.state.snapshot();
    assert.equal(after.enabled, true);
    assert.equal(after.connectionMode, "both");
    assert.ok(after.tailscaleOwnership);
    assert.equal((await f.service.status()).running, true);
    assert.equal(f.tailscale.disconnects, 1);
  } finally {
    await f.cleanup();
  }
});

test("simultaneous guided setup cannot issue competing pairing sessions", async () => {
  let release!: () => void;
  let bound!: () => void;
  const reached = new Promise<void>((resolve) => {
    bound = resolve;
  });
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const f = await fixture({
    afterListenerBound: async () => {
      bound();
      await gate;
    },
  });
  try {
    const before = await f.state.snapshot();
    const first = f.service.setupPairing("lan", before);
    await within(reached);
    await assert.rejects(f.service.setupPairing("lan", before), /already in progress/);
    release();
    assert.ok((await first).qrPayload);
  } finally {
    release();
    await f.cleanup();
  }
});

test("failed guided setup preserves an already enabled local connection", async () => {
  const f = await fixture({ tailscaleAssessment: { state: "unrelated_conflict" } });
  try {
    await f.service.setEnabled(true);
    const before = await f.state.snapshot();
    await assert.rejects(f.service.setupPairing("tailscale", before));
    assert.equal((await f.state.snapshot()).enabled, true);
    assert.equal((await f.state.snapshot()).connectionMode, "lan");
    assert.equal((await f.service.status()).running, true);
    assert.equal((await f.state.snapshot()).tailscaleOwnership, undefined);
  } finally {
    await f.cleanup();
  }
});

test("guided setup preserves an uncertain external route for explicit reconciliation", async () => {
  const f = await fixture({
    initial: (state) => {
      state.tailscalePendingOutcome = {
        operation: "connect",
        target: `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`,
        beforeFingerprint: "a".repeat(64),
        preservedFingerprint: "b".repeat(64),
        normalizeListenerScaffolding: false,
        createdAt: 1_000,
      };
    },
  });
  try {
    const before = await f.state.snapshot();
    await assert.rejects(f.service.setupPairing("lan", before), /reconciliation_required/);
    assert.deepEqual(await f.state.snapshot(), before);
    assert.equal(f.tailscale.disconnects, 0);
    assert.equal(f.tailscale.reconciles, 0);
  } finally {
    await f.cleanup();
  }
});

test("failed pairing removes only the new route when existing access stays enabled", async () => {
  const f = await fixture({ mode: "both", tailscaleAssessment: { state: "unrelated_conflict" } });
  try {
    await f.service.setEnabled(true);
    await assert.rejects(f.service.setupPairing("tailscale", await f.state.snapshot()));
    assert.equal((await f.state.snapshot()).enabled, true);
    assert.equal((await f.state.snapshot()).connectionMode, "both");
    assert.equal((await f.state.snapshot()).tailscaleOwnership, undefined);
    assert.equal(f.tailscale.disconnects, 1);
  } finally {
    await f.cleanup();
  }
});

test("a removed device is kept for Settings but neither counts as paired nor pins the connection method", async () => {
  const f = await fixture({ tailscaleAssessment: { state: "owned" } });
  try {
    await f.service.setEnabled(true);
    const issued = await f.state.issueDevice({
      name: "Old phone",
      type: "iphone",
      clientVersion: "1",
    });
    assert.equal((await f.service.status()).pairedDeviceCount, 1);
    // A live phone could be stranded by a method change, so guided setup refuses one.
    await assert.rejects(
      f.service.setupPairing("tailscale", await f.state.snapshot()),
      /saved connection/,
    );
    assert.equal(await f.state.revokeDevice(issued.device.id), true);
    assert.equal((await f.service.status()).pairedDeviceCount, 0);
    const listed = await f.state.listDevices();
    assert.equal(listed.length, 1, "the removed phone stays listed");
    assert.notEqual(listed[0]?.revokedAt, undefined);
    // Nothing is left to strand, so the person may now switch to Tailscale.
    const pairing = await f.service.setupPairing("tailscale", await f.state.snapshot());
    assert.ok(pairing.qrPayload);
    assert.equal((await f.state.snapshot()).connectionMode, "tailscale");
  } finally {
    await f.cleanup();
  }
});

test("guided setup never changes the mode of a saved private connection", async () => {
  const f = await fixture({ mode: "tailscale", tailscaleAssessment: { state: "owned" } });
  try {
    await f.service.setEnabled(true);
    await f.service.connectTailscale();
    const before = await f.state.snapshot();
    await assert.rejects(f.service.setupPairing("lan", before), /saved connection/);
    assert.deepEqual(await f.state.snapshot(), before);
    assert.equal(f.tailscale.disconnects, 0);
  } finally {
    await f.cleanup();
  }
});

test("guided Tailscale setup preserves operator denial and rolls back fresh access", async () => {
  const f = await fixture({ connectFailsWith: "tailscale_permission_denied" });
  try {
    const before = await f.state.snapshot();
    await assert.rejects(
      f.service.setupPairing("tailscale", before),
      /tailscale_permission_denied/u,
    );
    const after = await f.state.snapshot();
    assert.equal(after.enabled, false);
    assert.equal(after.connectionMode, before.connectionMode);
    assert.equal(after.tailscaleOwnership, undefined);
    assert.equal(f.service.pairingStatus(), undefined);
    assert.equal((await f.service.status()).running, false);
  } finally {
    await f.cleanup();
  }
});

test("guided Tailscale TLS failure stays classified while rolling back the new route", async () => {
  const f = await fixture({
    tailscaleAssessment: { state: "owned" },
    resolveTlsEndpointPin: async () => {
      throw new Error("connect ECONNREFUSED");
    },
  });
  try {
    const before = await f.state.snapshot();
    await assert.rejects(f.service.setupPairing("tailscale", before), AidenRemoteTlsEndpointError);
    const after = await f.state.snapshot();
    assert.equal(after.enabled, false);
    assert.equal(after.connectionMode, before.connectionMode);
    assert.equal(after.tailscaleOwnership, undefined);
    assert.equal(f.service.pairingStatus(), undefined);
    assert.equal(f.tailscale.disconnects, 1);
  } finally {
    await f.cleanup();
  }
});

async function plainJson<T>(
  port: number,
  requestPath: string,
  options: { method?: string; headers?: Record<string, string>; body?: unknown } = {},
): Promise<{ status: number; body: T }> {
  const encodedBody =
    options.body === undefined ? undefined : Buffer.from(JSON.stringify(options.body));
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        host: "127.0.0.1",
        port,
        path: requestPath,
        method: options.method ?? "GET",
        timeout: 3_000,
        headers: {
          ...options.headers,
          ...(encodedBody === undefined
            ? {}
            : {
                "content-type": "application/json",
                "content-length": String(encodedBody.length),
              }),
        },
      },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk) => chunks.push(Buffer.from(chunk)));
        response.on("end", () => {
          try {
            resolve({
              status: response.statusCode ?? 0,
              body: JSON.parse(Buffer.concat(chunks).toString("utf8")) as T,
            });
          } catch (error) {
            reject(error);
          }
        });
      },
    );
    request.once("error", reject);
    if (encodedBody !== undefined) request.write(encodedBody);
    request.end();
  });
}

interface CreatedPairingRequest {
  requestId: string;
  pollSecret: string;
  expiresAt: string;
  hostCommitment: string;
}

async function requestConnection(
  send: typeof insecureJson,
  port: number,
  deviceName: string,
): Promise<{
  created: CreatedPairingRequest;
  keys: ReturnType<typeof generatePairingRequestKeyPair>;
  requesterNonce: Buffer;
  hostNonce: string;
  secret: Record<string, string>;
}> {
  const keys = generatePairingRequestKeyPair();
  const created = await send<CreatedPairingRequest>(port, "/api/aiden/v1/pairing/requests", {
    method: "POST",
    body: { deviceName, deviceType: "mac", publicKey: keys.publicKey },
  });
  assert.equal(created.status, 201);
  const secret = { "aiden-pairing-secret": created.body.pollSecret };
  const requesterNonce = randomBytes(32);
  const revealed = await send<{ hostNonce: string }>(
    port,
    `/api/aiden/v1/pairing/requests/${created.body.requestId}/reveal`,
    {
      method: "POST",
      headers: secret,
      body: { requesterNonce: requesterNonce.toString("base64url") },
    },
  );
  assert.equal(revealed.status, 200);
  return {
    created: created.body,
    keys,
    requesterNonce,
    hostNonce: revealed.body.hostNonce,
    secret,
  };
}

test("unknown LAN requesters need a current host-opened window and old requests cannot survive renewal", async () => {
  const app = await fixture({ pairingRequests: {} });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    const port = app.persisted().lanPort;
    const body = {
      deviceName: "Desk Mac",
      deviceType: "mac",
      publicKey: generatePairingRequestKeyPair().publicKey,
    };
    const refused = await insecureJson<{ error: { code: string } }>(
      port,
      "/api/aiden/v1/pairing/requests",
      { method: "POST", body },
    );
    assert.equal(refused.body.error.code, "pairing_closed");
    const first = await app.service.beginPairing("lan");
    const request = await requestConnection(insecureJson, port, "Desk Mac");
    await app.service.closePairing(first.sessionId);
    await app.service.beginPairing("lan");
    assert.equal(
      (await app.service.respondPairingRequest(request.created.requestId, "allow"))?.state,
      "cancelled",
    );
    assert.equal((await app.state.listDevices()).length, 0);
    assert.deepEqual(app.service.listPairingRequests(), []);
  } finally {
    await app.cleanup();
  }
});

test("an approved LAN connection request seals a pinned credential that authenticates /server", async () => {
  const app = await fixture({ pairingRequests: {} });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    await app.service.beginPairing("lan");
    assert.equal((await app.service.status()).acceptPairingRequests, true);
    const port = app.persisted().lanPort;
    const identity = await loadOrCreateAidenRemoteTlsIdentity({
      directory: path.join(app.directory, "identity"),
      hostnames: ["aiden-test", "aiden-test.local"],
    });
    const request = await requestConnection(insecureJson, port, "Travel MacBook");
    const [prompt] = app.service.listPairingRequests();
    assert.equal(prompt?.deviceName, "Travel MacBook");
    assert.equal(prompt?.transport, "lan");
    // The requester derives the same code from the certificate it observed.
    assert.equal(
      prompt?.matchCode,
      pairingRequestMatchCode({
        requesterPublicKey: request.keys.publicKey,
        serverSpkiSha256: identity.serverSpkiSha256,
        requestId: request.created.requestId,
        requesterNonce: request.requesterNonce,
        hostNonce: request.hostNonce,
      }),
    );
    assert.ok(app.pairingRequestNotifications() > 0);

    assert.equal(
      (await app.service.respondPairingRequest(request.created.requestId, "allow"))?.state,
      "approved",
    );
    const polled = await insecureJson<{ state: string; envelope: unknown }>(
      port,
      `/api/aiden/v1/pairing/requests/${request.created.requestId}`,
      { headers: request.secret },
    );
    assert.equal(polled.body.state, "approved");
    const grant = openPeerPairingRequestGrant(polled.body.envelope, {
      requestId: request.created.requestId,
      publicKey: request.keys.publicKey,
      privateKey: request.keys.privateKey,
      endpoint: `https://aiden-test.local:${port}/api/aiden/v1`,
      serverSpkiSha256: identity.serverSpkiSha256,
    });
    assert.equal(grant.instanceId, app.persisted().instanceId);
    assert.equal(
      grant.caCertificateDerBase64,
      new X509Certificate(identity.caCertificate).raw.toString("base64"),
    );
    const server = await insecureJson<{ instanceId: string; features?: string[] }>(
      port,
      "/api/aiden/v1/server",
      { headers: { authorization: `Bearer ${grant.credential}`, "aiden-protocol-version": "1" } },
    );
    assert.equal(server.status, 200);
    assert.equal(server.body.instanceId, app.persisted().instanceId);
    assert.ok(server.body.features?.includes("pairing-requests-v1"));
  } finally {
    await app.cleanup();
  }
});

test("withdrawing an approved pairing closes its host feed while another peer continues", async () => {
  let bots: Array<{ id: string; name: string }> = [];
  const feed = new AidenRemoteHostFeedService({
    source: { read: async () => ({ summaries: [], botChatIds: new Set(), workspaces: [], bots }) },
    now: Date.now,
  });
  let revokeDevice: (deviceId: string) => Promise<boolean> = async () => false;
  const app = await fixture({
    pairingRequests: {},
    workspaceApi: () =>
      ({
        workspaces: {},
        workspaceBrowser: {},
        chats: {},
        hostRuns: {},
        hostFeed: feed,
      }) as never,
    revokeDevice: (deviceId) => revokeDevice(deviceId),
  });
  revokeDevice = async (deviceId) => {
    feed.revokeDevice(deviceId);
    const result = await revokeAidenRemoteRuntimeDevice(
      {
        state: app.state,
        workspaceOwners: { revokeDevice: () => undefined },
      },
      deviceId,
    );
    feed.revokeDevice(deviceId);
    return result;
  };
  const responses: http.IncomingMessage[] = [];
  try {
    await app.service.setEnabled(true);
    await app.service.beginPairing("lan");
    const port = app.persisted().lanPort;
    const identity = await loadOrCreateAidenRemoteTlsIdentity({
      directory: path.join(app.directory, "identity"),
      hostnames: ["aiden-test", "aiden-test.local"],
    });
    const pair = async (name: string) => {
      const request = await requestConnection(insecureJson, port, name);
      await app.service.respondPairingRequest(request.created.requestId, "allow");
      const polled = await insecureJson<{ envelope: unknown }>(
        port,
        `/api/aiden/v1/pairing/requests/${request.created.requestId}`,
        { headers: request.secret },
      );
      const grant = openPeerPairingRequestGrant(polled.body.envelope, {
        requestId: request.created.requestId,
        publicKey: request.keys.publicKey,
        privateKey: request.keys.privateKey,
        endpoint: `https://aiden-test.local:${port}/api/aiden/v1`,
        serverSpkiSha256: identity.serverSpkiSha256,
      });
      return { request, grant };
    };
    const first = await pair("First Mac");
    const second = await pair("Second Mac");
    const openFeed = (credential: string) =>
      new Promise<{ response: http.IncomingMessage; data: string[] }>((resolve, reject) => {
        const request = https.get(
          {
            host: "127.0.0.1",
            port,
            path: "/api/aiden/v1/host/events",
            rejectUnauthorized: false,
            headers: { authorization: `Bearer ${credential}`, "aiden-protocol-version": "1" },
          },
          (response) => {
            const data: string[] = [];
            response.on("data", (chunk) => data.push(String(chunk)));
            response.once("data", () => resolve({ response, data }));
          },
        );
        request.on("error", reject);
      });
    const revoked = await openFeed(first.grant.credential);
    const retained = await openFeed(second.grant.credential);
    responses.push(revoked.response, retained.response);
    assert.equal(revoked.response.statusCode, 200);
    assert.equal(retained.response.statusCode, 200);
    const closed = new Promise<void>((resolve) => {
      revoked.response.on("error", () => undefined);
      revoked.response.once("close", resolve);
    });
    const cancelled = await insecureJson<{ state: string }>(
      port,
      `/api/aiden/v1/pairing/requests/${first.request.created.requestId}`,
      { method: "DELETE", headers: first.request.secret },
    );
    assert.equal(cancelled.body.state, "cancelled");
    bots = [{ id: "bot-after-withdrawal", name: "After withdrawal" }];
    feed.invalidate();
    await feed.refresh();
    const received = new Promise<void>((resolve) => {
      const check = () => {
        if (!retained.data.join("").includes("bot-after-withdrawal")) return;
        retained.response.off("data", check);
        resolve();
      };
      retained.response.on("data", check);
      check();
    });
    await within(received);
    assert.equal(revoked.data.join("").includes("bot-after-withdrawal"), false);
    await within(closed);
    const rejected = await insecureJson<{ error: { code: string } }>(port, "/api/aiden/v1/server", {
      headers: { authorization: `Bearer ${first.grant.credential}`, "aiden-protocol-version": "1" },
    });
    assert.equal(rejected.body.error.code, "credential_revoked");
  } finally {
    for (const response of responses) response.destroy();
    feed.close();
    await app.cleanup();
  }
});

test("turning connection requests off persists, cancels open requests and refuses new ones", async () => {
  const app = await fixture({ pairingRequests: {} });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    await app.service.beginPairing("lan");
    const port = app.persisted().lanPort;
    const open = await requestConnection(insecureJson, port, "Desk Mac");
    assert.equal(app.service.listPairingRequests().length, 1);

    await app.service.setAcceptPairingRequests(false);
    assert.equal(app.acceptPairingRequests(), false);
    assert.equal((await app.service.status()).acceptPairingRequests, false);
    assert.deepEqual(app.service.listPairingRequests(), []);
    const cancelled = await insecureJson<{ state: string }>(
      port,
      `/api/aiden/v1/pairing/requests/${open.created.requestId}`,
      { headers: open.secret },
    );
    assert.equal(cancelled.body.state, "cancelled");
    const refused = await insecureJson<{ error: { code: string } }>(
      port,
      "/api/aiden/v1/pairing/requests",
      {
        method: "POST",
        body: {
          deviceName: "Desk Mac",
          deviceType: "mac",
          publicKey: generatePairingRequestKeyPair().publicKey,
        },
      },
    );
    assert.equal(refused.status, 403);
    assert.equal(refused.body.error.code, "pairing_closed");
    const health = await insecureJson<{ pairingRequests: boolean }>(
      port,
      "/api/aiden/v1/health?detail=host",
    );
    assert.equal(health.body.pairingRequests, false);
  } finally {
    await app.cleanup();
  }
});

test("a persisted off setting is honoured from the first request after startup", async () => {
  const app = await fixture({ pairingRequests: { accept: false } });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    const refused = await insecureJson<{ error: { code: string } }>(
      app.persisted().lanPort,
      "/api/aiden/v1/pairing/requests",
      {
        method: "POST",
        body: {
          deviceName: "Desk Mac",
          deviceType: "mac",
          publicKey: generatePairingRequestKeyPair().publicKey,
        },
      },
    );
    assert.equal(refused.body.error.code, "pairing_closed");
  } finally {
    await app.cleanup();
  }
});

test("turning Remote access off revokes an approval nobody collected", async () => {
  const app = await fixture({ pairingRequests: {} });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    await app.service.beginPairing("lan");
    const request = await requestConnection(insecureJson, app.persisted().lanPort, "Desk Mac");
    await app.service.respondPairingRequest(request.created.requestId, "allow");
    const [issued] = await app.state.listDevices();
    assert.equal(issued?.revokedAt, undefined);
    await app.service.setEnabled(false);
    const [after] = await app.state.listDevices();
    assert.equal(after?.id, issued?.id);
    assert.equal(typeof after?.revokedAt, "number");
  } finally {
    await app.cleanup();
  }
});

test("Tailscale connection requests seal the Serve identity and reuse a recent pin probe", async () => {
  let probes = 0;
  const pin = `sha256/${Buffer.alloc(32, 4).toString("base64")}`;
  const app = await fixture({
    mode: "both",
    pairingRequests: {},
    tailscaleAssessment: { state: "owned" },
    resolveTlsEndpointPin: async () => {
      probes += 1;
      return pin;
    },
    initial: (state) => {
      state.tailscaleOwnership = {
        path: "/api/aiden/v1",
        target: `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`,
      };
    },
  });
  try {
    await app.service.initialize();
    await app.service.setEnabled(true);
    await app.service.beginPairing("tailscale");
    const loopback = app.persisted().lanPort + 1;
    const first = await requestConnection(plainJson, loopback, "Travel MacBook");
    await requestConnection(plainJson, loopback, "Travel MacBook");
    assert.equal(probes, 1);
    assert.deepEqual(
      app.service.listPairingRequests().map((prompt) => prompt.transport),
      ["tailscale", "tailscale"],
    );
    await app.service.respondPairingRequest(first.created.requestId, "allow");
    const polled = await plainJson<{ envelope: unknown }>(
      loopback,
      `/api/aiden/v1/pairing/requests/${first.created.requestId}`,
      { headers: first.secret },
    );
    const grant = openPeerPairingRequestGrant(polled.body.envelope, {
      requestId: first.created.requestId,
      publicKey: first.keys.publicKey,
      privateKey: first.keys.privateKey,
      endpoint: "https://aiden.tailnet.ts.net/api/aiden/v1",
      serverSpkiSha256: pin,
    });
    assert.equal(grant.caCertificateDerBase64, undefined);
  } finally {
    await app.cleanup();
  }
});

for (const stalledStage of ["inspection", "pin"] as const) {
  test(`identity reads and healthy LAN wake do not await optional Tailscale ${stalledStage}`, async () => {
    const { PeerHostRegistry } = await import("./peer-host-registry.js");
    const { PeerHostManager, PEER_WAKE_COALESCE_MS } = await import("./peer-host-manager.js");
    const { PeerTransport } = await import("./peer-transport.js");
    let release!: () => void;
    let gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let hold = true;
    let now = Date.now();
    let pinReads = 0;
    const app = await fixture({
      mode: "both",
      now: () => now,
      tailscaleInspection: {
        connectionStatus: {
          installed: true,
          dnsName: "aiden.tailnet.ts.net",
          httpsAvailable: true,
        },
        assessment: { state: "owned" },
      },
      beforeTailscaleInspection: async () => {
        if (hold && stalledStage === "inspection") await gate;
      },
      resolveTlsEndpointPin: async () => {
        pinReads++;
        if (hold && stalledStage === "pin") await gate;
        return `sha256/${Buffer.alloc(32, 4).toString("base64")}`;
      },
      initial: (state) => {
        state.tailscaleOwnership = {
          path: "/api/aiden/v1",
          target: `http://127.0.0.1:${state.lanPort + 1}/api/aiden/v1`,
        };
      },
    });
    let registry: InstanceType<typeof PeerHostRegistry> | undefined;
    let manager: InstanceType<typeof PeerHostManager> | undefined;
    const until = async (check: () => boolean) =>
      within(
        (async () => {
          while (!check()) await new Promise<void>((resolve) => setTimeout(resolve, 5));
        })(),
      );
    try {
      await app.service.initialize();
      await app.service.setEnabled(true);
      const issued = await app.state.issueDevice({
        name: "Viewer",
        type: "mac",
        clientVersion: "1",
      });
      const headers = {
        authorization: `Bearer ${issued.credential}`,
        "aiden-protocol-version": "1",
      };
      type Projection = { instanceId: string; peerRoutes: { endpoint: string }[] };
      const readLan = () =>
        insecureJson<Projection>(app.persisted().lanPort, "/api/aiden/v1/server", { headers });
      const first = await within(readLan());
      assert.equal(first.status, 200);
      assert.equal(first.body.instanceId, app.persisted().instanceId);
      assert.equal(first.body.peerRoutes.length, 1);
      assert.match(first.body.peerRoutes[0]!.endpoint, /aiden-test\.local/u);
      const throughTailnet = await within(
        plainJson<Projection>(app.persisted().lanPort + 1, "/api/aiden/v1/server", { headers }),
      );
      assert.equal(
        throughTailnet.status,
        200,
        "the same identity handler stays responsive through the Serve listener",
      );
      assert.equal(throughTailnet.body.peerRoutes.length, 1);
      assert.equal(
        app.tailscale.inspectionCalls,
        1,
        "concurrent identity reads share one optional refresh",
      );

      const identity = await loadOrCreateAidenRemoteTlsIdentity({
        directory: path.join(app.directory, "identity"),
        hostnames: ["aiden-test", "aiden-test.local"],
      });
      registry = new PeerHostRegistry({
        storage: {
          load: async () => [
            {
              id: app.persisted().instanceId,
              name: "Host",
              enabled: true,
              deviceId: issued.device.id,
              credential: issued.credential,
              capabilities: [...issued.device.capabilities],
              features: [],
              endpoint: `https://aiden-test.local:${app.persisted().lanPort}/api/aiden/v1`,
              serverSpkiSha256: identity.serverSpkiSha256,
              caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString(
                "base64",
              ),
            },
          ],
          save: async () => {},
        },
        localInstanceId: async () => "viewer",
        clientVersion: "1",
        deviceName: "Viewer",
        platform: "mac",
        client: (trust) =>
          new PeerTransport(trust, {
            lookup: (_hostname, options, callback) => {
              if (options.all) callback(null, [{ address: "127.0.0.1", family: 4 }]);
              else callback(null, "127.0.0.1", 4);
            },
          }),
      });
      let wake: (() => void) | undefined;
      let discover: (() => void) | undefined;
      manager = new PeerHostManager({
        registry,
        broadcast: () => {},
        timers: {
          set: (callback, ms) => {
            if (ms === PEER_WAKE_COALESCE_MS) wake = callback;
            if (ms === 25_000) discover = callback;
            return callback;
          },
          clear: () => {},
        },
      });
      await manager.whenReady();
      await until(() => manager!.statuses()[0]?.state.kind === "connected");
      const generation = manager.statuses()[0]!.generation;
      const originalProbe = registry.probe.bind(registry);
      let probed = false;
      registry.probe = async (...args) => {
        await originalProbe(...args);
        probed = true;
      };
      manager.wake();
      wake!();
      await until(() => probed);
      assert.equal(manager.statuses()[0]!.state.kind, "connected");
      assert.equal(
        manager.statuses()[0]!.generation,
        generation,
        "optional discovery cannot retire a healthy LAN connection",
      );
      assert.equal(app.tailscale.inspectionCalls, 1);

      hold = false;
      release();
      await until(() => pinReads === 1);
      let learned = await readLan();
      await within(
        (async () => {
          while (learned.body.peerRoutes.length !== 2) {
            await new Promise<void>((resolve) => setTimeout(resolve, 5));
            learned = await readLan();
          }
        })(),
      );
      assert.match(learned.body.peerRoutes[1]!.endpoint, /aiden\.tailnet\.ts\.net/u);
      if (stalledStage === "inspection") {
        hold = true;
        gate = new Promise<void>((resolve) => {
          release = resolve;
        });
        now += 30_001;
        const expired = await within(readLan());
        assert.equal(
          expired.body.peerRoutes.length,
          2,
          "delayed clients can consume the last validated observation while revalidation is held",
        );
        assert.equal(app.tailscale.inspectionCalls, 2);
      }
      discover!();
      await within(
        (async () => {
          while (
            !(await registry!.list())[0]!.routes?.some((route) => route.kind === "tailscale")
          ) {
            await new Promise<void>((resolve) => setTimeout(resolve, 5));
          }
        })(),
      );
      assert.equal(
        manager.statuses()[0]!.generation,
        generation,
        "follow-up discovery preserves the live LAN generation, including after cache expiry",
      );
      await app.state.commitTailscaleOutcome(undefined);
      assert.equal(
        (await within(readLan())).body.peerRoutes.length,
        1,
        "ownership changes invalidate the retained alternate immediately",
      );
      hold = false;
      release();
      await new Promise<void>((resolve) => setImmediate(resolve));
      assert.equal(
        (await within(readLan())).body.peerRoutes.length,
        1,
        "an older pending refresh cannot restore another ownership key",
      );
    } finally {
      hold = false;
      release();
      manager?.close();
      registry?.close();
      await app.cleanup();
    }
  });
}

test("a Remote enable that failed on a torn operations ledger succeeds once the file is repaired", async (t) => {
  const { DataStore } = await import("./data-store.js");
  const { AidenIdempotencyLedger } = await import("./aiden-remote-operation-contract.js");
  const { aidenRemoteOperationStoreOptions, openAidenRemoteOperationLedger } =
    await import("./aiden-remote-operation-store.js");
  const dir = await temporaryDirectory(t, "aiden-remote-operations-");
  const file = path.join(dir, "operations.json");
  await fs.writeFile(file, '{"version":1,"entries":[', "utf8");
  const store = new DataStore(
    "operations.json",
    new AidenIdempotencyLedger().snapshot(),
    () => dir,
    aidenRemoteOperationStoreOptions(),
  );

  await assert.rejects(openAidenRemoteOperationLedger(store), "a torn ledger is never overwritten");
  assert.equal(
    await fs.readFile(file, "utf8"),
    '{"version":1,"entries":[',
    "the torn file is kept for repair",
  );

  // The owner repairs the file; the next enable in the same process reads it again.
  const repaired = new AidenIdempotencyLedger().snapshot();
  await fs.writeFile(file, JSON.stringify(repaired), "utf8");
  const ledger = await openAidenRemoteOperationLedger(store);
  assert.deepEqual(ledger.snapshot().entries, repaired.entries);
  assert.equal(
    JSON.parse(await fs.readFile(file, "utf8")).version,
    1,
    "the repaired ledger is written back",
  );
});

test("both Remote listeners register their ports as Aiden's own while they listen", async () => {
  const app = await fixture("both");
  try {
    await app.service.setEnabled(true);
    const lanPort = app.persisted().lanPort;
    assert.equal(
      aidenLoopbackPorts.has(lanPort),
      true,
      "the LAN listener binds beyond loopback and still registers",
    );
    assert.equal(aidenLoopbackPorts.has(lanPort + 1), true, "the loopback companion registers");
    await app.service.stopAndSettle();
    assert.equal(aidenLoopbackPorts.has(lanPort), false);
    assert.equal(aidenLoopbackPorts.has(lanPort + 1), false);
  } finally {
    await app.cleanup();
  }
});

test("beginPairing distinguishes disabled Remote Access from an enabled service whose listeners are stopped", async () => {
  const disabled = await fixture("lan");
  try {
    await assert.rejects(
      disabled.service.beginPairing("lan"),
      /Enable Aiden Remote before pairing a device\./u,
    );
  } finally {
    await disabled.cleanup();
  }

  const stopped = await fixture({
    mode: "both",
    initial: (state) => {
      state.enabled = true;
    },
  });
  try {
    // Listeners were never started (service.initialize() was not run).
    await assert.rejects(
      stopped.service.beginPairing("tailscale"),
      /Aiden Remote is enabled, but its local service is not running\./u,
    );
  } finally {
    await stopped.cleanup();
  }
});

test("stopAndSettle drains an in-flight HTTP response before closing and force-destroys a hung socket after the grace deadline", async () => {
  let requestEntered!: () => void;
  const entered = new Promise<void>((resolve) => {
    requestEntered = resolve;
  });
  let releaseList!: () => void;
  const canReturn = new Promise<void>((resolve) => {
    releaseList = resolve;
  });

  const drainApp = await fixture({
    mode: "both",
    workspaceApi: () =>
      ({
        workspaces: {
          list: async () => {
            requestEntered();
            await canReturn;
            return [];
          },
        },
        workspaceBrowser: {},
        chats: {},
      }) as never,
  });
  try {
    await drainApp.service.setEnabled(true);
    const issued = await drainApp.state.issueDevice({
      name: "Drain Phone",
      type: "iphone",
      clientVersion: "1",
    });
    const tsPort = drainApp.persisted().lanPort + 1;
    const responsePromise = new Promise<{ status: number; body: string }>((resolve, reject) => {
      const req = http.get(
        {
          host: "127.0.0.1",
          port: tsPort,
          path: "/api/aiden/v1/workspaces",
          headers: {
            authorization: `Bearer ${issued.credential}`,
            "aiden-protocol-version": "1",
          },
        },
        (res) => {
          const chunks: Buffer[] = [];
          res.on("data", (chunk: Buffer) => chunks.push(chunk));
          res.once("end", () => {
            resolve({ status: res.statusCode ?? 0, body: Buffer.concat(chunks).toString("utf8") });
          });
        },
      );
      req.once("error", reject);
    });

    await entered;
    const stopPromise = drainApp.service.stopAndSettle();
    releaseList();
    const response = await responsePromise;
    assert.equal(response.status, 200);
    await stopPromise;
  } finally {
    await drainApp.cleanup();
  }

  let hungEntered!: () => void;
  const hungArrived = new Promise<void>((resolve) => {
    hungEntered = resolve;
  });
  let releaseHung!: () => void;
  const neverResolves = new Promise<void>((resolve) => {
    releaseHung = resolve;
  });
  const hungApp = await fixture({
    mode: "both",
    workspaceApi: () =>
      ({
        workspaces: {
          list: async () => {
            hungEntered();
            await neverResolves;
            return [];
          },
        },
        workspaceBrowser: {},
        chats: {},
      }) as never,
  });
  (
    hungApp.service as unknown as { options: { shutdownDrainGraceMs?: number } }
  ).options.shutdownDrainGraceMs = 100;
  try {
    await hungApp.service.setEnabled(true);
    const issued = await hungApp.state.issueDevice({
      name: "Hung Phone",
      type: "iphone",
      clientVersion: "1",
    });
    const tsPort = hungApp.persisted().lanPort + 1;
    const clientEnded = new Promise<void>((resolve) => {
      const req = http.get({
        host: "127.0.0.1",
        port: tsPort,
        path: "/api/aiden/v1/workspaces",
        headers: {
          authorization: `Bearer ${issued.credential}`,
          "aiden-protocol-version": "1",
        },
      });
      req.once("error", () => resolve());
      req.once("close", () => resolve());
    });

    await hungArrived;
    const startedAt = Date.now();
    await hungApp.service.stopAndSettle();
    const elapsedMs = Date.now() - startedAt;
    await clientEnded;
    assert.ok(
      elapsedMs >= 70 && elapsedMs < 1_500,
      `expected bounded force close, took ${elapsedMs}ms`,
    );
  } finally {
    releaseHung();
    await hungApp.cleanup();
  }
});

test("AidenRemoteWorkspaceApi aligns with router capabilities without requiring drifted subsets", async () => {
  type ReadAloudSubset = NonNullable<AidenRemoteWorkspaceApi["readAloud"]>;
  type RequiredChats = Pick<
    NonNullable<AidenRemoteWorkspaceApi["chats"]>,
    | "list"
    | "classify"
    | "authorizeRetainedBotChat"
    | "runMutation"
    | "get"
    | "create"
    | "rename"
    | "move"
    | "remove"
    | "startTurn"
  >;
  const readAloud: ReadAloudSubset = {
    status: () => ({}) as ReturnType<ReadAloudSubset["status"]>,
    start: async () => ({}) as Awaited<ReturnType<ReadAloudSubset["start"]>>,
    read: async () => ({}) as Awaited<ReturnType<ReadAloudSubset["read"]>>,
    stop: () => ({ ok: true }),
  };
  const chatsWithoutSummaries: RequiredChats = {
    list: async () => ({}) as Awaited<ReturnType<RequiredChats["list"]>>,
    classify: async () => ({}) as Awaited<ReturnType<RequiredChats["classify"]>>,
    authorizeRetainedBotChat: async () =>
      ({}) as Awaited<ReturnType<RequiredChats["authorizeRetainedBotChat"]>>,
    runMutation: async () => undefined as never,
    get: async () => ({}) as Awaited<ReturnType<RequiredChats["get"]>>,
    create: async () => ({}) as Awaited<ReturnType<RequiredChats["create"]>>,
    rename: async () => ({}) as Awaited<ReturnType<RequiredChats["rename"]>>,
    move: async () => ({}) as Awaited<ReturnType<RequiredChats["move"]>>,
    remove: async () => undefined,
    startTurn: async () => ({}) as Awaited<ReturnType<RequiredChats["startTurn"]>>,
  };
  const api: AidenRemoteWorkspaceApi = {
    workspaces: {
      ...({} as AidenRemoteWorkspaceApi["workspaces"]),
      supportsClone: true,
    },
    workspaceBrowser: {} as AidenRemoteWorkspaceApi["workspaceBrowser"],
    chats: chatsWithoutSummaries,
    readAloud,
    botNeedsYou: async () => new Set<string>(),
    botAllowed: {
      list: async (_deviceId, botId) => ({ botId, entries: [] }),
      remove: async (_deviceId, botId) => ({ botId, entries: [] }),
    },
  };
  const syncFactory: NonNullable<AidenRemoteServiceOptions["workspaceApi"]> = () => api;
  const asyncFactory: NonNullable<AidenRemoteServiceOptions["workspaceApi"]> = async () => api;
  assert.equal(await asyncFactory("instance-1"), api);
  assert.equal("listSummaries" in (api.chats ?? {}), false);
  assert.equal(api.workspaces.supportsClone, true);
  assert.equal("resume" in (api.readAloud ?? {}), false);

  const app = await fixture({ workspaceApi: syncFactory });
  try {
    await app.service.setEnabled(true);
    assert.equal((await app.service.status()).running, true);
  } finally {
    await app.cleanup();
  }
});
