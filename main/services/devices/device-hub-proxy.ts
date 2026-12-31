/**
 * Adapted from t3code apps/server/src/device/DeviceHubProxy.ts @ 1c127066 (MIT)
 *
 * The only way from the renderer to expo-device-hub. The hub binds loopback
 * and has unauthenticated routes, including serve-sim's shell-exec route, so
 * the renderer never learns its origin. This main-owned proxy also binds
 * loopback, requires a short-lived 256-bit grant token on every request and
 * upgrade (`<img>` and WebSocket cannot set headers, so it travels as `?t=`),
 * and forwards only the routes the Simulator tab needs.
 *
 * A `?host=` naming a paired Mac forwards to that Mac's Aiden Remote relay
 * (`aiden-remote-simulators.ts`) over pinned TLS. Main adds the bearer
 * credential; the renderer never sees it. The relay applies the same
 * allowlist through `decideDeviceHubRoute`.
 */
import { randomBytes } from "node:crypto";
import {
  createServer,
  request as httpRequest,
  type IncomingHttpHeaders,
  type IncomingMessage,
  type OutgoingHttpHeaders,
  type ServerResponse,
} from "node:http";
import { request as httpsRequest } from "node:https";
import { connect, isIP, type Socket } from "node:net";
import type { Duplex, Transform } from "node:stream";
import { connect as tlsConnect, type ConnectionOptions } from "node:tls";
import {
  DEVICE_ID_PATTERN,
  LOCAL_DEVICE_HOST_ID,
  type DeviceStreamGrant,
} from "../../../renderer/shared/devices.js";
import { registerListeningPort } from "../loopback-ports.js";
import {
  drainAndCloseHttpServer,
  guardHttpResponseWriteErrors,
  keepIdleConnections,
} from "../http-server-guards.js";
import { mjpegBoundary, repeatStillFrame } from "./mjpeg-still-frame.js";

export const DEVICE_STREAM_GRANT_TTL_MS = 60_000;
const DEVICE_HUB_PROXY_CLOSE_GRACE_MS = 1_500;

/** Simulator UDIDs are UUIDs; anything else in the device segment is refused. */
const DEVICE = "[A-Za-z0-9-]+";

export const DEVICE_HUB_HTTP_PATHS: readonly RegExp[] = [
  /^\/api\/devices$/u,
  /^\/vendor\/serve-sim\/api$/u,
  /^\/vendor\/serve-sim\/api\/screenshot$/u,
  /^\/vendor\/serve-sim\/api\/event-log(\/events)?$/u,
  new RegExp(
    `^/vendor/serve-sim/helper/${DEVICE}/(stream\\.mjpeg|stream\\.avcc|config|health|ax|foreground)$`,
    "u",
  ),
  new RegExp(`^/vendor/serve-sim/helper/${DEVICE}/panel/(1|3)/stream\\.avcc$`, "u"),
  /^\/vendor\/serve-sim\/appstate$/u,
  // serve-emu (Android), adapted from t3code DeviceHubProxy @ a6ec88f7 (MIT). Device-scoped routes take `?device=<serial>`.
  /^\/vendor\/serve-emu\/api\/(devices|screenshot|stream-mode|stream-settings|accessibility|fold|logcat)$/u,
  /^\/vendor\/serve-emu\/health$/u,
];

/**
 * Read routes are GET/HEAD only. These routes also accept the listed method:
 * screenshot captures, serve-emu's stream tuning, and the Android fold posture.
 */
export const DEVICE_HUB_MUTABLE_ROUTES: ReadonlyArray<{
  path: RegExp;
  methods: readonly string[];
}> = [
  { path: /^\/vendor\/serve-sim\/api\/screenshot$/u, methods: ["POST"] },
  { path: /^\/vendor\/serve-emu\/api\/screenshot$/u, methods: ["POST"] },
  { path: /^\/vendor\/serve-emu\/api\/stream-mode$/u, methods: ["PUT"] },
  { path: /^\/vendor\/serve-emu\/api\/stream-settings$/u, methods: ["PATCH"] },
  { path: /^\/vendor\/serve-emu\/api\/fold$/u, methods: ["POST"] },
];

/** Routes whose non-read requests change the device rather than capture it. */
const DEVICE_CONTROL_PATH = /\/api\/(stream-(mode|settings)|fold)$/u;

/** The hub's input socket routes. They route WebSockets by exact path, so the device travels as `?device=`. */
const HELPER_INPUT_SOCKET_PATH = "/vendor/serve-sim/helper/ws";
/** serve-emu's one socket carries Android video down and gestures up. */
const EMU_SOCKET_PATH = "/vendor/serve-emu/ws";
const DEVICE_SCOPED_SOCKETS = new Set([HELPER_INPUT_SOCKET_PATH, EMU_SOCKET_PATH]);
/**
 * Without `?device=`, serve-emu acts on whichever emulator it picks, which may
 * not be one the listing reported. Only its fleet listing and health skip it.
 */
const EMU_DEVICE_SCOPED_PATH = /^\/vendor\/serve-emu\/(api\/(?!devices$)[a-z-]+|ws)$/u;
const HELPER_DEVICE_PATTERN = new RegExp(`^/vendor/serve-sim/helper/(${DEVICE})/`, "u");

/** The device list socket, the iOS helper input socket, and serve-emu's video and gesture socket. */
export const DEVICE_HUB_WS_PATHS: readonly RegExp[] = [
  /^\/api\/devices\/ws$/u,
  /^\/vendor\/serve-sim\/helper\/ws$/u,
  /^\/vendor\/serve-emu\/ws$/u,
];

/** Headers that must never reach the hub. WebSocket handshake headers are handled separately. */
const DROPPED_REQUEST_HEADERS = new Set([
  "host",
  "connection",
  "upgrade",
  "keep-alive",
  "proxy-connection",
  "transfer-encoding",
  "te",
  "trailer",
  "sec-websocket-key",
  "sec-websocket-version",
  "sec-websocket-extensions",
  "sec-websocket-protocol",
  "cookie",
  "authorization",
  "dpop",
  "content-length",
  "accept-encoding",
  "aiden-protocol-version",
]);

const WS_HANDSHAKE_HEADERS = [
  "sec-websocket-key",
  "sec-websocket-version",
  "sec-websocket-extensions",
  "sec-websocket-protocol",
];

/** `location` is dropped too: a redirect would point the caller at the hub or relay's own origin. */
const DROPPED_RESPONSE_HEADERS = new Set([
  "content-encoding",
  "transfer-encoding",
  "connection",
  "keep-alive",
  "location",
]);

/** A paired Mac's simulator relay. Built in main from the pinned pairing; never sent to the renderer. */
export interface DeviceHubUpstream {
  /** `https://host[:port]` of the paired Mac's Aiden Remote endpoint. */
  origin: string;
  /** The relay prefix on that Mac, e.g. `/api/aiden/v1/simulators/hub`. */
  basePath: string;
  /** The bearer credential and protocol header. */
  headers: Record<string, string>;
  /** Pinned TLS options from `peerTlsOptions`. */
  tls: Pick<ConnectionOptions, "ca" | "rejectUnauthorized" | "checkServerIdentity">;
}

/** A loopback hub origin, or a paired Mac's relay. */
export type DeviceHubTarget = string | DeviceHubUpstream;

export interface DeviceHubProxyOptions {
  /** Where a host id's hub is, or null when that host is not running or not shared. */
  resolveHub(hostId: string): DeviceHubTarget | null | Promise<DeviceHubTarget | null>;
  /** Origins allowed to call the proxy: the packaged `file://` renderer and the dev server. */
  allowedOrigins: readonly string[];
  now?: () => number;
  grantTtlMs?: number;
  /**
   * Headers main adds to every request and upgrade sent to a loopback hub,
   * after the caller's. A hub that requires a secret (the Bot computer viewer
   * hub) learns it only from here, so nothing but this proxy can reach it.
   */
  hubHeaders?: Readonly<Record<string, string>>;
}

/** The renderer origins main's device proxies accept: the packaged `file://` renderer and the dev server, if any. */
export function rendererProxyOrigins(env: NodeJS.ProcessEnv = process.env): string[] {
  const origins = ["file://"];
  const devServer = env.AIDEN_RENDERER_URL;
  if (devServer) {
    try {
      origins.push(new URL(devServer).origin);
    } catch {
      // A malformed dev URL cannot load the renderer either.
    }
  }
  return origins;
}

export interface DeviceHubProxy {
  origin: string;
  mintGrant(): DeviceStreamGrant;
  /** Closes every open response and socket for one host, e.g. a paired Mac that stopped sharing. */
  closeHost(hostId: string): void;
  close(): Promise<void>;
}

/**
 * What a request needs: `read` watches a device (streams, listings, state),
 * `operate` changes or drives it (input sockets, stream tuning, fold).
 * Screenshot captures are reads, as in T3.
 */
export type DeviceHubScope = "read" | "operate";

export type DeviceHubRoute =
  | {
      ok: true;
      /** Path and query to send to the hub. */
      upstreamPath: string;
      mutable: boolean;
      scope: DeviceHubScope;
      /** Device ids the request names, in its path or its `device`/`udid` query. */
      deviceIds: string[];
    }
  | { ok: false; status: number; message: string };

function isAllowed(patterns: readonly RegExp[], pathname: string): boolean {
  return patterns.some((pattern) => pattern.test(pathname));
}

/**
 * The hub allowlist, shared by this proxy and the Aiden Remote relay. `rawPath`
 * is the undecoded path; `search` must already be free of the caller's own
 * parameters. serve-sim's exec route and anything unlisted are refused.
 */
export function decideDeviceHubRoute(input: {
  method: string;
  rawPath: string;
  search: URLSearchParams;
  upgrade: boolean;
}): DeviceHubRoute {
  const { rawPath, search, upgrade } = input;
  // Encoded separators and dot segments never reach the allowlist, so `..%2f` cannot slip through.
  if (
    !rawPath.startsWith("/") ||
    rawPath.startsWith("//") ||
    /[%\\?#]|\/\.\.?(\/|$)/u.test(rawPath)
  ) {
    return { ok: false, status: 404, message: "Not Found" };
  }
  if (!isAllowed(upgrade ? DEVICE_HUB_WS_PATHS : DEVICE_HUB_HTTP_PATHS, rawPath)) {
    return { ok: false, status: 404, message: "Not Found" };
  }
  const queryDevice = search.get("device");
  const needsDevice = DEVICE_SCOPED_SOCKETS.has(rawPath) || EMU_DEVICE_SCOPED_PATH.test(rawPath);
  if (
    needsDevice &&
    (search.getAll("device").length !== 1 || !DEVICE_ID_PATTERN.test(queryDevice ?? ""))
  ) {
    return { ok: false, status: 404, message: "Not Found" };
  }
  const mutableRoute = DEVICE_HUB_MUTABLE_ROUTES.find((route) => route.path.test(rawPath));
  const mutable = mutableRoute !== undefined;
  const method = input.method;
  const readOnly = method === "GET" || method === "HEAD";
  if (!upgrade && !readOnly && method !== "OPTIONS" && !mutableRoute?.methods.includes(method)) {
    return { ok: false, status: 405, message: "Method Not Allowed" };
  }
  if (upgrade && method !== "GET") {
    return { ok: false, status: 405, message: "Method Not Allowed" };
  }
  const deviceIds: string[] = [];
  const helperDevice = HELPER_DEVICE_PATTERN.exec(rawPath)?.[1];
  if (helperDevice && helperDevice !== "ws") deviceIds.push(helperDevice);
  for (const name of ["device", "udid"]) {
    for (const value of search.getAll(name)) deviceIds.push(value);
  }
  const query = search.toString();
  const scope: DeviceHubScope =
    (upgrade && rawPath !== "/api/devices/ws") ||
    (!readOnly && method !== "OPTIONS" && DEVICE_CONTROL_PATH.test(rawPath))
      ? "operate"
      : "read";
  return {
    ok: true,
    upstreamPath: query ? `${rawPath}?${query}` : rawPath,
    mutable,
    scope,
    deviceIds,
  };
}

/**
 * Request headers for the hub. Credentials, cookies, hop-by-hop headers and
 * the Aiden protocol header are dropped. serve-sim compares Origin with its
 * own origin on mutations, so a present Origin (or `forceOrigin`) becomes the
 * hub's.
 */
export function hubRequestHeaders(
  headers: IncomingHttpHeaders,
  hubOrigin: string,
  options: { forceOrigin?: boolean } = {},
): OutgoingHttpHeaders {
  const forwarded: OutgoingHttpHeaders = {};
  for (const [name, value] of Object.entries(headers)) {
    if (value === undefined || DROPPED_REQUEST_HEADERS.has(name) || name.startsWith("proxy-"))
      continue;
    forwarded[name] = value;
  }
  if (headers.origin !== undefined || options.forceOrigin) forwarded.origin = hubOrigin;
  forwarded.host = new URL(hubOrigin).host;
  return forwarded;
}

/** Hub response headers minus CORS, cookies and hop-by-hop headers. Streams are never cached. */
export function hubResponseHeaders(headers: IncomingHttpHeaders): OutgoingHttpHeaders {
  const result: OutgoingHttpHeaders = {};
  for (const [name, value] of Object.entries(headers)) {
    if (value === undefined || DROPPED_RESPONSE_HEADERS.has(name)) continue;
    if (name.startsWith("access-control-") || name === "set-cookie") continue;
    result[name] = value;
  }
  // Long-lived MJPEG and AVCC responses must never be buffered or cached.
  result["cache-control"] = "no-store, no-transform";
  return result;
}

/** The raw HTTP/1.1 upgrade request for `path`, carrying the client's WebSocket handshake headers. */
export function upgradeRequestHead(
  path: string,
  headers: OutgoingHttpHeaders,
  incoming: IncomingHttpHeaders,
): string {
  const all: OutgoingHttpHeaders = { ...headers };
  for (const name of WS_HANDSHAKE_HEADERS) {
    const value = incoming[name];
    if (typeof value === "string") all[name] = value;
  }
  all.connection = "Upgrade";
  all.upgrade = "websocket";
  const lines = [`GET ${path} HTTP/1.1`];
  for (const [name, value] of Object.entries(all)) {
    for (const item of Array.isArray(value) ? value : [value]) {
      if (item !== undefined) lines.push(`${name}: ${String(item).replace(/[\r\n]/gu, "")}`);
    }
  }
  return `${lines.join("\r\n")}\r\n\r\n`;
}

/**
 * Pipes an accepted client upgrade to an upstream socket once it is ready.
 * Frames are opaque: H.264 access units one way, input packets the other.
 * `inbound`, when given, sits between the client and the upstream and sees
 * every client byte (including `head`) before the upstream does.
 */
export function pipeUpgrade(input: {
  client: Duplex;
  upstream: Duplex;
  readyEvent: "connect" | "secureConnect";
  requestHead: string;
  head: Buffer;
  track?: Set<Duplex>;
  inbound?: Transform;
}): void {
  const { client, upstream, track } = input;
  track?.add(client);
  track?.add(upstream);
  const teardown = () => {
    client.destroy();
    upstream.destroy();
    track?.delete(client);
    track?.delete(upstream);
  };
  client.once("error", teardown);
  client.once("close", teardown);
  upstream.once("error", teardown);
  upstream.once("close", teardown);
  upstream.once(input.readyEvent, () => {
    upstream.write(input.requestHead);
    const inbound = input.inbound;
    if (!inbound) {
      if (input.head.length > 0) upstream.write(input.head);
      upstream.pipe(client);
      client.pipe(upstream);
      return;
    }
    inbound.once("error", teardown);
    inbound.pipe(upstream);
    if (input.head.length > 0) inbound.write(input.head);
    upstream.pipe(client);
    client.pipe(inbound);
  });
}

export function refuseUpgrade(socket: Duplex, status: number, message: string): void {
  socket.end(`HTTP/1.1 ${status} ${message}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`);
  socket.destroy();
}

function isUpstream(target: DeviceHubTarget): target is DeviceHubUpstream {
  return typeof target !== "string";
}

/** Headers for a paired Mac's relay: never the renderer's Origin, which Aiden Remote refuses. */
function upstreamHeaders(
  incoming: IncomingHttpHeaders,
  upstream: DeviceHubUpstream,
): OutgoingHttpHeaders {
  const headers = hubRequestHeaders(incoming, upstream.origin);
  delete headers.origin;
  return { ...headers, ...upstream.headers };
}

export async function startDeviceHubProxy(options: DeviceHubProxyOptions): Promise<DeviceHubProxy> {
  const now = options.now ?? Date.now;
  const localHeaders = (incoming: IncomingHttpHeaders, hubOrigin: string): OutgoingHttpHeaders => ({
    ...hubRequestHeaders(incoming, hubOrigin),
    ...options.hubHeaders,
  });
  const ttl = options.grantTtlMs ?? DEVICE_STREAM_GRANT_TTL_MS;
  const grants = new Map<string, number>();
  const openSockets = new Set<Duplex>();
  const upgradeSockets = new Set<Duplex>();
  const byHost = new Map<string, Set<{ destroy(): void }>>();
  let port = 0;

  const trackHost = (
    hostId: string,
    connection: { destroy(): void; once(event: "close", listener: () => void): unknown },
  ) => {
    const set = byHost.get(hostId) ?? new Set();
    set.add(connection);
    byHost.set(hostId, set);
    connection.once("close", () => {
      set.delete(connection);
      if (set.size === 0 && byHost.get(hostId) === set) byHost.delete(hostId);
    });
  };

  const liveToken = (token: string | null): boolean => {
    const at = now();
    for (const [key, expiresAt] of grants) if (expiresAt <= at) grants.delete(key);
    return token !== null && grants.has(token);
  };

  const corsHeaders = (origin: string | undefined): Record<string, string> =>
    origin ? { "access-control-allow-origin": origin, vary: "Origin" } : { vary: "Origin" };

  type Decision =
    | {
        ok: true;
        hostId: string;
        upstreamPath: string;
        mutable: boolean;
        methods: readonly string[];
      }
    | { ok: false; status: number; message: string };

  function decide(request: IncomingMessage, upgrade: boolean): Decision {
    const rawUrl = request.url ?? "";
    if (request.headers.host !== `127.0.0.1:${port}`) {
      return { ok: false, status: 403, message: "Forbidden" };
    }
    const origin = request.headers.origin;
    if (origin !== undefined && !options.allowedOrigins.includes(origin)) {
      return { ok: false, status: 403, message: "Forbidden" };
    }
    if (!rawUrl.startsWith("/") || rawUrl.startsWith("//")) {
      return { ok: false, status: 400, message: "Bad Request" };
    }
    const url = new URL(rawUrl, `http://127.0.0.1:${port}`);
    if (!liveToken(url.searchParams.get("t"))) {
      return { ok: false, status: 401, message: "Unauthorized" };
    }
    const rawPath = rawUrl.split("?", 1)[0];
    if (rawPath !== url.pathname) return { ok: false, status: 404, message: "Not Found" };
    const hostId = url.searchParams.get("host") || LOCAL_DEVICE_HOST_ID;
    // The grant and host selector authenticate here and must not travel on.
    url.searchParams.delete("t");
    url.searchParams.delete("host");
    const route = decideDeviceHubRoute({
      method: request.method ?? "GET",
      rawPath,
      search: url.searchParams,
      upgrade,
    });
    if (!route.ok) return route;
    const methods =
      DEVICE_HUB_MUTABLE_ROUTES.find((candidate) => candidate.path.test(rawPath))?.methods ?? [];
    return { ok: true, hostId, upstreamPath: route.upstreamPath, mutable: route.mutable, methods };
  }

  async function resolve(hostId: string): Promise<DeviceHubTarget | null> {
    try {
      return await options.resolveHub(hostId);
    } catch {
      return null;
    }
  }

  function refuse(
    response: ServerResponse,
    request: IncomingMessage,
    status: number,
    message: string,
  ) {
    const origin = request.headers.origin;
    const allowed =
      origin !== undefined && options.allowedOrigins.includes(origin) ? origin : undefined;
    response.writeHead(status, {
      "content-type": "text/plain; charset=utf-8",
      ...corsHeaders(allowed),
    });
    response.end(message);
  }

  async function handleRequest(request: IncomingMessage, response: ServerResponse) {
    const decision = decide(request, false);
    if (!decision.ok) return refuse(response, request, decision.status, decision.message);
    const origin = request.headers.origin;
    if (request.method === "OPTIONS") {
      response.writeHead(204, {
        ...corsHeaders(origin),
        "access-control-allow-methods": ["GET", "HEAD", ...decision.methods].join(", "),
        "access-control-allow-headers": "content-type",
        "access-control-max-age": "0",
      });
      response.end();
      return;
    }
    const target = await resolve(decision.hostId);
    if (response.destroyed) return;
    if (!target) return refuse(response, request, 503, "Device hub is not running");
    trackHost(decision.hostId, response);
    const onResponse = (hubResponse: IncomingMessage) => {
      const headers = hubResponseHeaders(hubResponse.headers);
      Object.assign(headers, corsHeaders(origin));
      response.writeHead(hubResponse.statusCode ?? 502, headers);
      // pipe() never forwards errors: a hub that resets mid-stream must end this response, not crash main.
      hubResponse.once("error", () => response.destroy());
      // A browser paints an MJPEG part only when the next one begins, so a still frame is repeated once.
      // A response with a declared length cannot grow, so it is passed through as is.
      const boundary =
        request.method === "GET" && hubResponse.headers["content-length"] === undefined
          ? mjpegBoundary(hubResponse.headers["content-type"])
          : null;
      if (boundary === null) {
        hubResponse.pipe(response);
      } else {
        const still = repeatStillFrame(boundary);
        still.once("error", () => response.destroy());
        response.once("close", () => still.destroy());
        hubResponse.pipe(still).pipe(response);
      }
      response.once("close", () => hubResponse.destroy());
    };
    const upstream = isUpstream(target)
      ? httpsRequest(
          `${target.origin}${target.basePath}${decision.upstreamPath}`,
          {
            method: request.method,
            headers: upstreamHeaders(request.headers, target),
            agent: false,
            ...target.tls,
          },
          onResponse,
        )
      : httpRequest(
          `${target}${decision.upstreamPath}`,
          { method: request.method, headers: localHeaders(request.headers, target) },
          onResponse,
        );
    upstream.once("error", () => {
      if (!response.headersSent) refuse(response, request, 502, "Bad Gateway");
      else response.destroy();
    });
    response.once("close", () => upstream.destroy());
    if (request.method !== "GET" && request.method !== "HEAD") request.pipe(upstream);
    else upstream.end();
  }

  async function handleUpgrade(request: IncomingMessage, client: Duplex, head: Buffer) {
    if (request.headers.upgrade?.toLowerCase() !== "websocket")
      return refuseUpgrade(client, 400, "Bad Request");
    const decision = decide(request, true);
    if (!decision.ok) return refuseUpgrade(client, decision.status, decision.message);
    openSockets.add(client);
    // A client that drops while its host resolves must never raise an unhandled socket error.
    const dropEarly = () => {
      openSockets.delete(client);
      client.destroy();
    };
    client.once("error", dropEarly);
    const target = await resolve(decision.hostId);
    if (client.destroyed) {
      openSockets.delete(client);
      return;
    }
    // Still listening while refusing: writing to a peer that already reset can fail with EPIPE.
    if (!target) {
      openSockets.delete(client);
      return refuseUpgrade(client, 503, "Device hub is not running");
    }
    client.off("error", dropEarly);
    upgradeSockets.add(client);
    client.once("close", () => upgradeSockets.delete(client));
    trackHost(decision.hostId, client);
    if (isUpstream(target)) {
      const url = new URL(target.origin);
      const hostname = url.hostname.replace(/^\[|\]$/gu, "");
      const upstream = tlsConnect({
        host: hostname,
        port: Number(url.port || 443),
        ...(isIP(hostname) ? {} : { servername: hostname }),
        ...target.tls,
      });
      upgradeSockets.add(upstream);
      upstream.once("close", () => upgradeSockets.delete(upstream));
      pipeUpgrade({
        client,
        upstream,
        readyEvent: "secureConnect",
        requestHead: upgradeRequestHead(
          `${target.basePath}${decision.upstreamPath}`,
          upstreamHeaders(request.headers, target),
          request.headers,
        ),
        head,
        track: openSockets,
      });
      return;
    }
    const hub = new URL(target);
    const upstream: Socket = connect({ host: hub.hostname, port: Number(hub.port) });
    upgradeSockets.add(upstream);
    upstream.once("close", () => upgradeSockets.delete(upstream));
    pipeUpgrade({
      client,
      upstream,
      readyEvent: "connect",
      requestHead: upgradeRequestHead(
        decision.upstreamPath,
        localHeaders(request.headers, target),
        request.headers,
      ),
      head,
      track: openSockets,
    });
  }

  const server = createServer((request, response) => void handleRequest(request, response));
  server.on("upgrade", (request, socket, head) => void handleUpgrade(request, socket, head));
  guardHttpResponseWriteErrors(server);
  keepIdleConnections(server);
  server.on("connection", (socket) => {
    openSockets.add(socket);
    socket.once("close", () => openSockets.delete(socket));
  });
  await new Promise<void>((resolveListen, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      server.off("error", reject);
      resolveListen();
    });
  });
  const address = server.address();
  port = typeof address === "object" && address ? address.port : 0;
  const unregisterPort = registerListeningPort(server);
  const origin = `http://127.0.0.1:${port}`;

  return {
    origin,
    mintGrant() {
      const token = randomBytes(32).toString("base64url");
      const expiresAt = now() + ttl;
      grants.set(token, expiresAt);
      return { origin, token, expiresAt };
    },
    closeHost(hostId) {
      const connections = byHost.get(hostId);
      byHost.delete(hostId);
      for (const connection of connections ?? []) connection.destroy();
    },
    close: async () => {
      grants.clear();
      unregisterPort();
      for (const socket of upgradeSockets) socket.destroy();
      upgradeSockets.clear();
      await drainAndCloseHttpServer(server, {
        graceMs: DEVICE_HUB_PROXY_CLOSE_GRACE_MS,
        onForceClose: () => {
          for (const connections of byHost.values()) {
            for (const connection of connections) connection.destroy();
          }
          byHost.clear();
          for (const socket of openSockets) socket.destroy();
          openSockets.clear();
        },
      });
    },
  };
}
