import assert from "node:assert/strict";
import { createHash, X509Certificate } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer as createHttpsServer } from "node:https";
import { tmpdir } from "node:os";
import path from "node:path";
import {
  createServer,
  request as httpRequest,
  type IncomingHttpHeaders,
  type Server,
} from "node:http";
import { connect, type Socket } from "node:net";
import test from "node:test";
import { loadOrCreateAidenRemoteTlsIdentity } from "../aiden-remote-tls-identity.js";
import { aidenLoopbackPorts } from "../loopback-ports.js";
import { peerTlsOptions } from "../peer-transport.js";
import {
  decideDeviceHubRoute,
  hubResponseHeaders,
  rendererProxyOrigins,
  startDeviceHubProxy,
  type DeviceHubProxy,
  type DeviceHubUpstream,
} from "./device-hub-proxy.js";

const UDID = "5C1E4B7A-0000-4000-8000-000000000001";

interface HubRecord {
  method: string;
  url: string;
  headers: IncomingHttpHeaders;
  body: string;
  upgrade: boolean;
}

interface FakeHub {
  origin: string;
  records: HubRecord[];
  upgradeSockets: Socket[];
  received: Buffer[];
  server: Server;
}

async function startFakeHub(): Promise<FakeHub> {
  const records: HubRecord[] = [];
  const upgradeSockets: Socket[] = [];
  const received: Buffer[] = [];
  const server = createServer((request, response) => {
    let body = "";
    request.setEncoding("utf8");
    request.on("data", (chunk: string) => {
      body += chunk;
    });
    request.on("end", () => {
      records.push({
        method: request.method!,
        url: request.url!,
        headers: request.headers,
        body,
        upgrade: false,
      });
      if (request.url?.includes("still=1")) {
        // serve-sim sends a frame only when the screen changes: one part, then silence.
        response.writeHead(200, { "content-type": "multipart/x-mixed-replace; boundary=frame" });
        response.write("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 4\r\n\r\nJPEG\r\n");
        return;
      }
      if (request.url?.includes("mjpegreset=1")) {
        // An MJPEG hub that dies after one frame, through the still-frame path.
        response.writeHead(200, { "content-type": "multipart/x-mixed-replace; boundary=frame" });
        response.write("--frame\r\nContent-Length: 4\r\n\r\nJPEG\r\n", () =>
          setTimeout(() => request.socket.destroy(), 10),
        );
        return;
      }
      if (request.url?.includes("reset=1")) {
        // Promise more than is sent, then reset mid-body, as a hub that dies while streaming would.
        response.writeHead(200, {
          "content-type": "application/octet-stream",
          "content-length": "1000",
        });
        response.write("partial", () => setTimeout(() => request.socket.destroy(), 10));
        return;
      }
      response.writeHead(200, {
        "content-type": "application/json",
        "set-cookie": "hub=1",
        "access-control-allow-origin": "*",
        "cache-control": "max-age=600",
      });
      response.end(JSON.stringify({ ok: true, url: request.url }));
    });
  });
  server.on("upgrade", (request, socket: Socket) => {
    records.push({
      method: request.method!,
      url: request.url!,
      headers: request.headers,
      body: "",
      upgrade: true,
    });
    upgradeSockets.push(socket);
    const accept = createHash("sha1")
      .update(`${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    const message = Buffer.from(`hub:${request.url}`);
    socket.write(Buffer.concat([Buffer.from([0x81, message.length]), message]));
    socket.on("data", (chunk) => received.push(chunk));
    socket.on("error", () => undefined);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  const port = typeof address === "object" && address ? address.port : 0;
  return { origin: `http://127.0.0.1:${port}`, records, upgradeSockets, received, server };
}

interface Harness {
  hub: FakeHub;
  proxy: DeviceHubProxy;
  clock: { now: number };
  hubRunning: { value: boolean };
}

async function withProxy(
  run: (harness: Harness) => Promise<void>,
  extra: { hubHeaders?: Record<string, string> } = {},
) {
  const hub = await startFakeHub();
  const clock = { now: 1_000_000 };
  const hubRunning = { value: true };
  const proxy = await startDeviceHubProxy({
    resolveHub: (hostId) => (hostId === "local" && hubRunning.value ? hub.origin : null),
    allowedOrigins: ["file://", "http://localhost:5173"],
    now: () => clock.now,
    ...extra,
  });
  try {
    await run({ hub, proxy, clock, hubRunning });
  } finally {
    await proxy.close();
    for (const socket of hub.upgradeSockets) socket.destroy();
    hub.server.closeAllConnections();
    await new Promise((resolve) => hub.server.close(resolve));
  }
}

interface ProxyResponse {
  status: number;
  headers: IncomingHttpHeaders;
  body: string;
}

function send(
  proxy: DeviceHubProxy,
  path: string,
  options: { method?: string; headers?: Record<string, string>; body?: string } = {},
): Promise<ProxyResponse> {
  return new Promise((resolve, reject) => {
    const request = httpRequest(
      `${proxy.origin}${path}`,
      { method: options.method ?? "GET", headers: options.headers ?? {} },
      (response) => {
        let body = "";
        response.setEncoding("utf8");
        response.on("data", (chunk: string) => {
          body += chunk;
        });
        response.on("end", () =>
          resolve({ status: response.statusCode!, headers: response.headers, body }),
        );
      },
    );
    request.once("error", reject);
    request.end(options.body);
  });
}

function upgrade(
  proxy: DeviceHubProxy,
  path: string,
  headers: Record<string, string> = { origin: "file://" },
): Promise<{ status: number; socket?: Socket; firstFrame?: Promise<string> }> {
  return new Promise((resolve, reject) => {
    const request = httpRequest(`${proxy.origin}${path}`, {
      headers: {
        connection: "Upgrade",
        upgrade: "websocket",
        "sec-websocket-key": "dGhlIHNhbXBsZSBub25jZQ==",
        "sec-websocket-version": "13",
        ...headers,
      },
    });
    request.once("upgrade", (response, socket: Socket, head: Buffer) => {
      // The hub's first frame can arrive in the same packet as the 101 response.
      const decode = (chunk: Buffer) => chunk.subarray(2, 2 + chunk[1]).toString();
      const firstFrame =
        head.length > 0
          ? Promise.resolve(decode(head))
          : new Promise<string>((frameResolve) => {
              socket.once("data", (chunk: Buffer) => frameResolve(decode(chunk)));
            });
      resolve({ status: response.statusCode!, socket, firstFrame });
    });
    request.once("response", (response) => {
      response.resume();
      resolve({ status: response.statusCode! });
    });
    request.once("error", (error) => {
      if ((error as NodeJS.ErrnoException).code === "ECONNRESET") resolve({ status: 0 });
      else reject(error);
    });
    request.end();
  });
}

test("grants are 256-bit loopback tokens that rotate per mint", async () => {
  await withProxy(async ({ proxy, clock }) => {
    assert.match(proxy.origin, /^http:\/\/127\.0\.0\.1:\d+$/u);
    const first = proxy.mintGrant();
    const second = proxy.mintGrant();
    assert.equal(first.origin, proxy.origin);
    assert.match(first.token, /^[A-Za-z0-9_-]{43}$/u);
    assert.notEqual(first.token, second.token);
    assert.equal(first.expiresAt, clock.now + 60_000);
  });
});

test("the proxy's port is Aiden's own while it listens", async () => {
  const proxy = await startDeviceHubProxy({ resolveHub: () => null, allowedOrigins: ["file://"] });
  const port = Number(new URL(proxy.origin).port);
  assert.equal(aidenLoopbackPorts.has(port), true);
  await proxy.close();
  assert.equal(aidenLoopbackPorts.has(port), false);
});

test("missing, wrong, and expired tokens are refused before reaching the hub", async () => {
  await withProxy(async ({ proxy, hub, clock }) => {
    assert.equal((await send(proxy, "/api/devices")).status, 401);
    assert.equal((await send(proxy, `/api/devices?t=${"x".repeat(43)}`)).status, 401);
    const grant = proxy.mintGrant();
    assert.equal((await send(proxy, `/api/devices?t=${grant.token}`)).status, 200);
    clock.now = grant.expiresAt;
    assert.equal((await send(proxy, `/api/devices?t=${grant.token}`)).status, 401);
    assert.equal((await upgrade(proxy, `/api/devices/ws?t=${grant.token}`)).status, 401);
    assert.equal(hub.records.length, 1);
  });
});

test("only allowlisted routes reach the hub, and never exec, tools, or traversal", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    for (const path of [
      "/vendor/serve-sim/api/exec",
      "/vendor/serve-sim/api/tools",
      "/vendor/serve-sim/api/tools/run",
      "/vendor/serve-sim/grid/api/start",
      "/vendor/serve-sim/helper/..%2f..%2fapi%2fexec/config",
      "/vendor/serve-sim/helper/%252e%252e/config",
      `/vendor/serve-sim/helper/${UDID}/../../api/exec`,
      "/vendor/serve-sim/helper/./config",
      "/vendor/serve-sim/helper/a\\b/config",
      "/vendor/serve-sim/helper/a.b/config",
      "/api/devices/",
      "/api/devices/boot",
      "/",
      // serve-emu's input, install, and WebRTC routes are never forwarded.
      "/vendor/serve-emu/api/tap?device=emulator-5554",
      "/vendor/serve-emu/api/key?device=emulator-5554",
      "/vendor/serve-emu/api/apps/install?device=emulator-5554",
      "/vendor/serve-emu/webrtc/offer?device=emulator-5554",
      "/vendor/serve-emu/",
      // A device-scoped serve-emu route needs exactly one valid `device`.
      "/vendor/serve-emu/api/fold",
      "/vendor/serve-emu/api/screenshot?device=-s",
      "/vendor/serve-emu/api/logcat",
      "/vendor/serve-emu/api/accessibility?device=emulator-5554&device=emulator-5556",
    ]) {
      const [pathname, query] = path.split("?");
      const response = await send(proxy, `${pathname}?${query ? `${query}&` : ""}t=${token}`);
      assert.equal(response.status, 404, path);
    }
    assert.equal(hub.records.length, 0);

    for (const path of [
      "/api/devices",
      "/vendor/serve-sim/api",
      "/vendor/serve-sim/api/event-log",
      "/vendor/serve-sim/api/event-log/events",
      `/vendor/serve-sim/helper/${UDID}/stream.mjpeg`,
      `/vendor/serve-sim/helper/${UDID}/stream.avcc`,
      `/vendor/serve-sim/helper/${UDID}/config`,
      `/vendor/serve-sim/helper/${UDID}/panel/3/stream.avcc`,
      `/vendor/serve-sim/helper/${UDID}/ax`,
      "/vendor/serve-sim/appstate",
      "/vendor/serve-emu/api/devices",
      "/vendor/serve-emu/health",
    ]) {
      assert.equal((await send(proxy, `${path}?t=${token}`)).status, 200, path);
    }
    // The accessibility tree and the event log are read-only.
    for (const path of [
      `/vendor/serve-sim/helper/${UDID}/ax`,
      "/vendor/serve-sim/api/event-log/events",
    ]) {
      assert.equal((await send(proxy, `${path}?t=${token}`, { method: "POST" })).status, 405, path);
    }
    // Android's event log is serve-emu's logcat stream: read-only, and only for the named emulator.
    const logcat = `/vendor/serve-emu/api/logcat?device=emulator-5554&t=${token}`;
    assert.equal((await send(proxy, logcat, { method: "POST" })).status, 405);
    for (const route of [
      "screenshot",
      "stream-mode",
      "stream-settings",
      "accessibility",
      "fold",
      "logcat",
    ]) {
      const path = `/vendor/serve-emu/api/${route}?device=emulator-5554`;
      assert.equal((await send(proxy, `${path}&t=${token}`)).status, 200, path);
    }
  });
});

test("only screenshot capture accepts POST, and read routes answer 405", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    assert.equal((await send(proxy, `/api/devices?t=${token}`, { method: "POST" })).status, 405);
    assert.equal((await send(proxy, `/api/devices?t=${token}`, { method: "DELETE" })).status, 405);
    assert.equal(hub.records.length, 0);
    const response = await send(proxy, `/vendor/serve-sim/api/screenshot?t=${token}`, {
      method: "POST",
      headers: { "content-type": "application/json", origin: "file://" },
      body: JSON.stringify({ udid: UDID }),
    });
    assert.equal(response.status, 200);
    assert.equal(hub.records[0].method, "POST");
    assert.equal(hub.records[0].body, JSON.stringify({ udid: UDID }));
  });
});

test("the grant and host selector are stripped and credentials never cross", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    const response = await send(
      proxy,
      `/vendor/serve-sim/api/event-log?since=4&t=${token}&host=local`,
      {
        headers: {
          origin: "file://",
          cookie: "session=secret",
          authorization: "Bearer secret",
          "accept-encoding": "gzip",
        },
      },
    );
    assert.equal(response.status, 200);
    const [record] = hub.records;
    assert.equal(record.url, "/vendor/serve-sim/api/event-log?since=4");
    assert.equal(record.headers.cookie, undefined);
    assert.equal(record.headers.authorization, undefined);
    assert.equal(record.headers["accept-encoding"], undefined);
    assert.equal(record.headers.origin, hub.origin);
    assert.equal(record.headers.host, new URL(hub.origin).host);
    assert.equal(response.headers["cache-control"], "no-store, no-transform");
    assert.equal(response.headers["set-cookie"], undefined);
    assert.equal(response.headers["access-control-allow-origin"], "file://");
    assert.doesNotMatch(response.body, new RegExp(token, "u"));
  });
});

test("foreign origins and rebinding hosts are refused, and preflight is scoped", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    assert.equal(
      (
        await send(proxy, `/api/devices?t=${token}`, {
          headers: { origin: "https://evil.example" },
        })
      ).status,
      403,
    );
    assert.equal(
      (await send(proxy, `/api/devices?t=${token}`, { headers: { origin: "null" } })).status,
      403,
    );
    assert.equal(
      (await send(proxy, `/api/devices?t=${token}`, { headers: { host: "evil.example" } })).status,
      403,
    );
    assert.equal(
      (await upgrade(proxy, `/api/devices/ws?t=${token}`, { origin: "https://evil.example" }))
        .status,
      403,
    );
    assert.equal(hub.records.length, 0);

    const devServer = await send(proxy, `/api/devices?t=${token}`, {
      headers: { origin: "http://localhost:5173" },
    });
    assert.equal(devServer.status, 200);
    const preflight = await send(proxy, `/vendor/serve-sim/api/screenshot?t=${token}`, {
      method: "OPTIONS",
      headers: { origin: "file://", "access-control-request-method": "POST" },
    });
    assert.equal(preflight.status, 204);
    assert.equal(preflight.headers["access-control-allow-origin"], "file://");
    assert.equal(preflight.headers["access-control-allow-methods"], "GET, HEAD, POST");
    const readPreflight = await send(proxy, `/api/devices?t=${token}`, {
      method: "OPTIONS",
      headers: { origin: "file://" },
    });
    assert.equal(readPreflight.headers["access-control-allow-methods"], "GET, HEAD");
    assert.equal(hub.records.length, 1);
  });
});

test("redirects and hop-by-hop headers never reach the renderer", () => {
  const headers = hubResponseHeaders({
    location: "http://127.0.0.1:52000/elsewhere",
    "content-type": "image/png",
    connection: "keep-alive",
  });
  assert.equal(headers.location, undefined);
  assert.equal(headers.connection, undefined);
  assert.equal(headers["content-type"], "image/png");
});

test("closing a host ends its open sockets and leaves other hosts alone", async () => {
  await withProxy(async ({ proxy }) => {
    const { token } = proxy.mintGrant();
    const connection = await upgrade(
      proxy,
      `/vendor/serve-sim/helper/ws?device=${UDID}&t=${token}`,
    );
    assert.equal(connection.status, 101);
    await connection.firstFrame;
    const closed = new Promise<void>((resolve) =>
      connection.socket!.once("close", () => resolve()),
    );
    proxy.closeHost("studio");
    assert.equal(connection.socket!.destroyed, false);
    proxy.closeHost("local");
    await closed;
  });
});

test("a hub that resets mid-response ends that response without crashing the proxy", async () => {
  const paths = [
    "/api/devices?reset=1",
    `/vendor/serve-sim/helper/${UDID}/stream.mjpeg?mjpegreset=1`,
  ];
  await withProxy(async ({ proxy }) => {
    for (const path of paths) {
      const { token } = proxy.mintGrant();
      await new Promise<void>((resolve) => {
        const request = httpRequest(`${proxy.origin}${path}&t=${token}`, {
          headers: { origin: "file://" },
        });
        request.once("response", (response) => {
          assert.equal(response.statusCode, 200);
          response.on("data", () => undefined);
          response.once("error", () => resolve());
          response.once("close", () => resolve());
        });
        request.once("error", () => resolve());
        request.end();
      });
      await new Promise((resolve) => setTimeout(resolve, 20));
      // Still serving: the reset reached only that one response.
      assert.equal(
        (await send(proxy, `/api/devices?t=${proxy.mintGrant().token}`)).status,
        200,
        path,
      );
    }
  });
});

test(
  "a still MJPEG frame reaches the client twice, so a browser paints it",
  { timeout: 5_000 },
  async () => {
    await withProxy(async ({ proxy }) => {
      const { token } = proxy.mintGrant();
      const body = await new Promise<string>((resolve, reject) => {
        const request = httpRequest(
          `${proxy.origin}/vendor/serve-sim/helper/${UDID}/stream.mjpeg?t=${token}&still=1`,
          {
            headers: { origin: "file://" },
          },
        );
        request.once("response", (response) => {
          assert.equal(response.statusCode, 200);
          let text = "";
          response.setEncoding("latin1");
          response.on("data", (chunk: string) => {
            text += chunk;
            if (text.split("JPEG\r\n").length - 1 >= 2) {
              response.destroy();
              resolve(text);
            }
          });
        });
        request.once("error", reject);
        request.end();
      });
      const part = "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: 4\r\n\r\nJPEG\r\n";
      assert.equal(body, part + part);
      // The proxy keeps serving after the client drops the stream.
      assert.equal((await send(proxy, `/api/devices?t=${proxy.mintGrant().token}`)).status, 200);
    });
  },
);

test("a stopped hub answers 503", async () => {
  await withProxy(async ({ proxy, hubRunning }) => {
    const { token } = proxy.mintGrant();
    hubRunning.value = false;
    assert.equal((await send(proxy, `/api/devices?t=${token}`)).status, 503);
    assert.equal((await send(proxy, `/api/devices?t=${token}&host=remote`)).status, 503);
  });
});

test("allowlisted WebSocket upgrades are piped end to end", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    const connection = await upgrade(
      proxy,
      `/vendor/serve-sim/helper/ws?device=${UDID}&t=${token}&host=local`,
    );
    assert.equal(connection.status, 101);
    assert.equal(await connection.firstFrame, `hub:/vendor/serve-sim/helper/ws?device=${UDID}`);
    const [record] = hub.records;
    assert.equal(record.upgrade, true);
    assert.equal(record.headers["sec-websocket-key"], "dGhlIHNhbXBsZSBub25jZQ==");
    assert.equal(record.headers.origin, hub.origin);
    connection.socket!.write(Buffer.from([0x82, 0x80, 1, 2, 3, 4]));
    for (let attempt = 0; attempt < 50 && hub.received.length === 0; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    assert.deepEqual(Buffer.concat(hub.received), Buffer.from([0x82, 0x80, 1, 2, 3, 4]));
    connection.socket!.destroy();

    const list = await upgrade(proxy, `/api/devices/ws?t=${token}`);
    assert.equal(list.status, 101);
    list.socket!.destroy();
  });
});

test("main's hub headers reach a loopback hub on requests and upgrades, and the caller cannot supply or override them", async () => {
  await withProxy(
    async ({ proxy, hub }) => {
      const { token } = proxy.mintGrant();
      const response = await send(proxy, `/api/devices?t=${token}`, {
        headers: { origin: "file://", "x-hub-key": "guessed" },
      });
      assert.equal(response.status, 200);
      const connection = await upgrade(
        proxy,
        `/vendor/serve-sim/helper/ws?device=${UDID}&t=${token}&host=local`,
        {
          origin: "file://",
          "x-hub-key": "guessed",
        },
      );
      assert.equal(connection.status, 101);
      await connection.firstFrame;
      connection.socket!.destroy();
      assert.deepEqual(
        hub.records.map((record) => [record.upgrade, record.headers["x-hub-key"]]),
        [
          [false, "main-only"],
          [true, "main-only"],
        ],
      );
    },
    { hubHeaders: { "x-hub-key": "main-only" } },
  );
});

test("the renderer origins are the packaged file:// renderer plus a well-formed dev server", () => {
  assert.deepEqual(rendererProxyOrigins({}), ["file://"]);
  assert.deepEqual(
    rendererProxyOrigins({ AIDEN_RENDERER_URL: "http://localhost:5173/index.html" }),
    ["file://", "http://localhost:5173"],
  );
  assert.deepEqual(rendererProxyOrigins({ AIDEN_RENDERER_URL: "not a url" }), ["file://"]);
});

test("a client that resets while its host resolves never crashes the proxy", async () => {
  let release: (target: string | null) => void = () => undefined;
  let resolving = false;
  let released = false;
  const proxy = await startDeviceHubProxy({
    resolveHub: () => {
      if (released) return null;
      resolving = true;
      return new Promise<string | null>((resolve) => (release = resolve));
    },
    allowedOrigins: ["file://"],
  });
  try {
    const { token } = proxy.mintGrant();
    const url = new URL(proxy.origin);
    const socket = connect({ host: url.hostname, port: Number(url.port) });
    await new Promise<void>((resolve) => socket.once("connect", () => resolve()));
    socket.on("error", () => undefined);
    socket.write(
      [
        `GET /vendor/serve-sim/helper/ws?device=${UDID}&t=${token} HTTP/1.1`,
        `Host: ${url.host}`,
        "Origin: file://",
        "Connection: Upgrade",
        "Upgrade: websocket",
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
        "Sec-WebSocket-Version: 13",
        "",
        "",
      ].join("\r\n"),
    );
    const deadline = Date.now() + 5_000;
    while (!resolving) {
      if (Date.now() > deadline) throw new Error("timed out waiting for host resolution");
      await new Promise((resolve) => setImmediate(resolve));
    }
    socket.resetAndDestroy();
    await new Promise((resolve) => setTimeout(resolve, 50));
    released = true;
    release(null);
    await new Promise((resolve) => setTimeout(resolve, 20));
    // Still serving: a fresh request is answered rather than the process having crashed.
    assert.equal((await send(proxy, `/api/devices?t=${proxy.mintGrant().token}`)).status, 503);
  } finally {
    await proxy.close();
  }
});

test("WebSocket upgrades on other paths are refused without reaching the hub", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    for (const path of [
      // The hub never routes the per-device socket path serve-sim's config reports.
      `/vendor/serve-sim/helper/${UDID}/ws`,
      "/vendor/serve-sim/api/exec",
      "/vendor/serve-sim/exec/ws",
      "/api/devices",
      `/vendor/serve-sim/helper/${UDID}/stream.avcc`,
    ]) {
      const result = await upgrade(proxy, `${path}?t=${token}`);
      assert.ok(result.status === 404 || result.status === 0, path);
    }
    // The input socket needs one well-formed device id.
    for (const query of ["", "device=", "device=..%2Fexec", "device=a%20b", "device=a/b"]) {
      const result = await upgrade(proxy, `/vendor/serve-sim/helper/ws?${query}&t=${token}`);
      assert.ok(result.status === 404 || result.status === 0, query);
    }
    assert.equal(hub.records.length, 0);
  });
});

test("a paired Mac's hub is reached over pinned TLS with main's credential, never the renderer's parameters", async () => {
  const directory = await mkdtemp(path.join(tmpdir(), "aiden-hub-upstream-"));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  const records: HubRecord[] = [];
  const relay = createHttpsServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (request, response) => {
      records.push({
        method: request.method!,
        url: request.url!,
        headers: request.headers,
        body: "",
        upgrade: false,
      });
      request.resume();
      response.writeHead(200, { "content-type": "application/json", "set-cookie": "relay=1" });
      response.end('{"ok":true}');
    },
  );
  const relaySockets: Socket[] = [];
  relay.on("upgrade", (request, socket: Socket) => {
    records.push({
      method: request.method!,
      url: request.url!,
      headers: request.headers,
      body: "",
      upgrade: true,
    });
    relaySockets.push(socket);
    const accept = createHash("sha1")
      .update(`${request.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`)
      .digest("base64");
    socket.write(
      `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    const message = Buffer.from("relay");
    socket.write(Buffer.concat([Buffer.from([0x81, message.length]), message]));
    socket.on("error", () => undefined);
  });
  await new Promise<void>((resolve) => relay.listen(0, "127.0.0.1", resolve));
  const address = relay.address();
  assert.ok(address && typeof address !== "string");
  const trust = {
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
  };
  const upstream = (pin: string): DeviceHubUpstream => ({
    origin: `https://127.0.0.1:${address.port}`,
    basePath: "/api/aiden/v1/simulators/hub",
    headers: { authorization: `Bearer ${"s".repeat(43)}`, "aiden-protocol-version": "1" },
    tls: peerTlsOptions({ ...trust, serverSpkiSha256: pin }),
  });
  const proxy = await startDeviceHubProxy({
    resolveHub: async (hostId) =>
      hostId === "studio"
        ? upstream(trust.serverSpkiSha256)
        : hostId === "impostor"
          ? upstream(`sha256/${Buffer.alloc(32, 9).toString("base64")}`)
          : null,
    allowedOrigins: ["file://"],
  });
  try {
    const { token } = proxy.mintGrant();
    const response = await send(proxy, `/api/devices?host=studio&t=${token}`, {
      headers: { origin: "file://", authorization: "Bearer renderer", cookie: "a=1" },
    });
    assert.equal(response.status, 200);
    assert.equal(response.headers["set-cookie"], undefined);
    const [record] = records;
    assert.equal(record?.url, "/api/aiden/v1/simulators/hub/api/devices");
    assert.equal(record?.headers.authorization, `Bearer ${"s".repeat(43)}`);
    assert.equal(record?.headers["aiden-protocol-version"], "1");
    assert.equal(record?.headers.origin, undefined);
    assert.equal(record?.headers.cookie, undefined);

    const socket = await upgrade(
      proxy,
      `/vendor/serve-sim/helper/ws?device=UDID-1&host=studio&t=${token}`,
    );
    assert.equal(socket.status, 101);
    assert.equal(await socket.firstFrame, "relay");
    socket.socket?.destroy();
    const upgraded = records.find((entry) => entry.upgrade);
    assert.equal(
      upgraded?.url,
      "/api/aiden/v1/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1",
    );
    assert.equal(upgraded?.headers.authorization, `Bearer ${"s".repeat(43)}`);
    assert.equal(upgraded?.headers.origin, undefined);

    const before = records.length;
    assert.equal(
      (
        await send(proxy, `/api/devices?host=impostor&t=${token}`, {
          headers: { origin: "file://" },
        })
      ).status,
      502,
    );
    assert.equal(
      (await send(proxy, `/api/devices?host=nobody&t=${token}`, { headers: { origin: "file://" } }))
        .status,
      503,
    );
    assert.equal(records.length, before);
  } finally {
    await proxy.close();
    for (const socket of relaySockets) socket.destroy();
    relay.closeAllConnections();
    await new Promise((resolve) => relay.close(resolve));
    await rm(directory, { recursive: true, force: true });
  }
});

test("each serve-emu route takes only its own mutating method, and fold writes need operate scope", () => {
  const decide = (
    method: string,
    rawPath: string,
    query = "device=emulator-5554",
    upgrade = false,
  ) => decideDeviceHubRoute({ method, rawPath, search: new URLSearchParams(query), upgrade });
  const scope = (route: ReturnType<typeof decide>) => (route.ok ? route.scope : route.status);
  // Fold state is read with GET (watching) and changed with POST (driving).
  assert.equal(scope(decide("GET", "/vendor/serve-emu/api/fold")), "read");
  assert.equal(scope(decide("POST", "/vendor/serve-emu/api/fold")), "operate");
  assert.equal(scope(decide("PUT", "/vendor/serve-emu/api/fold")), 405);
  assert.equal(scope(decide("PUT", "/vendor/serve-emu/api/stream-mode")), "operate");
  assert.equal(scope(decide("POST", "/vendor/serve-emu/api/stream-mode")), 405);
  assert.equal(scope(decide("PATCH", "/vendor/serve-emu/api/stream-settings")), "operate");
  assert.equal(scope(decide("GET", "/vendor/serve-emu/api/stream-settings")), "read");
  // A screenshot capture is a read, as on iOS.
  assert.equal(scope(decide("POST", "/vendor/serve-emu/api/screenshot")), "read");
  assert.equal(scope(decide("POST", "/vendor/serve-sim/api/screenshot", "")), "read");
  assert.equal(scope(decide("POST", "/vendor/serve-emu/api/accessibility")), 405);
  // The Android socket carries input, so it is operate; the device list socket only watches.
  assert.equal(
    scope(decide("GET", "/vendor/serve-emu/ws", "device=emulator-5554&frame-meta=1", true)),
    "operate",
  );
  assert.equal(scope(decide("GET", "/vendor/serve-emu/ws", "frame-meta=1", true)), 404);
  assert.equal(scope(decide("GET", "/api/devices/ws", "", true)), "read");
  const fold = decide("POST", "/vendor/serve-emu/api/fold");
  assert.ok(fold.ok);
  assert.deepEqual(fold.deviceIds, ["emulator-5554"]);
  assert.equal(fold.upstreamPath, "/vendor/serve-emu/api/fold?device=emulator-5554");
});

test("serve-emu's video and gesture socket is proxied for a named emulator", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    assert.equal(
      (await upgrade(proxy, `/vendor/serve-emu/ws?frame-meta=1&t=${token}`)).status,
      404,
    );
    const accepted = await upgrade(
      proxy,
      `/vendor/serve-emu/ws?device=emulator-5554&frame-meta=1&t=${token}`,
    );
    assert.equal(accepted.status, 101);
    // The grant stays behind; the device and frame metadata reach serve-emu.
    assert.equal(
      await accepted.firstFrame,
      "hub:/vendor/serve-emu/ws?device=emulator-5554&frame-meta=1",
    );
    accepted.socket?.destroy();
    assert.deepEqual(
      hub.records.filter((record) => record.upgrade).map((record) => record.url),
      ["/vendor/serve-emu/ws?device=emulator-5554&frame-meta=1"],
    );
  });
});

test("fold posture POSTs and stream-mode PUTs reach the hub with their bodies", async () => {
  await withProxy(async ({ proxy, hub }) => {
    const { token } = proxy.mintGrant();
    const fold = await send(proxy, `/vendor/serve-emu/api/fold?device=emulator-5554&t=${token}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ posture: "closed" }),
    });
    assert.equal(fold.status, 200);
    const mode = await send(
      proxy,
      `/vendor/serve-emu/api/stream-mode?device=emulator-5554&t=${token}`,
      {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ mode: "scrcpy" }),
      },
    );
    assert.equal(mode.status, 200);
    const posted = hub.records.filter((record) => record.method !== "GET");
    assert.deepEqual(
      posted.map((record) => [record.method, record.url, record.body]),
      [
        [
          "POST",
          "/vendor/serve-emu/api/fold?device=emulator-5554",
          JSON.stringify({ posture: "closed" }),
        ],
        [
          "PUT",
          "/vendor/serve-emu/api/stream-mode?device=emulator-5554",
          JSON.stringify({ mode: "scrcpy" }),
        ],
      ],
    );
    const preflight = await send(
      proxy,
      `/vendor/serve-emu/api/fold?device=emulator-5554&t=${token}`,
      {
        method: "OPTIONS",
        headers: { origin: "file://" },
      },
    );
    assert.equal(preflight.headers["access-control-allow-methods"], "GET, HEAD, POST");
  });
});
