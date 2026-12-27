import assert from "node:assert/strict";
import http, { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import test from "node:test";
import { createAidenRemoteRequestHandler } from "./aiden-remote-router.js";
import {
  allowLongUpload,
  drainAndCloseHttpServer,
  exemptLongUploadsFromRequestTimeout,
  guardHttpResponseWriteErrors,
  HTTP_KEEP_ALIVE_TIMEOUT_MS,
  keepIdleConnections,
  UPLOAD_STALL_TIMEOUT_MS,
} from "./http-server-guards.js";

async function listenLoopback(server: http.Server): Promise<number> {
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      server.off("error", reject);
      resolve();
    });
  });
  return (server.address() as AddressInfo).port;
}

test("guardHttpResponseWriteErrors absorbs premature response and upgrade socket errors before handlers run", async () => {
  const observed: string[] = [];
  const server = createServer((_request, response) => {
    assert.ok(
      response.listenerCount("error") >= 1,
      "response error guard must be attached before request handler runs",
    );
    response.emit("error", new Error("synthetic-response-write-error"));
    response.statusCode = 200;
    response.end("ok");
  });
  server.on("upgrade", (_request, socket) => {
    assert.ok(
      socket.listenerCount("error") >= 1,
      "upgrade socket error guard must be attached before upgrade handler runs",
    );
    socket.emit("error", new Error("synthetic-upgrade-socket-error"));
    socket.end(
      "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
    );
  });
  guardHttpResponseWriteErrors(server, (error) => {
    observed.push(error.message);
  });

  const port = await listenLoopback(server);
  try {
    const responseStatus = await new Promise<number>((resolve, reject) => {
      const req = http.get({ host: "127.0.0.1", port, path: "/check" }, (res) => {
        res.resume();
        res.once("end", () => resolve(res.statusCode ?? 0));
      });
      req.once("error", reject);
    });
    assert.equal(responseStatus, 200);

    await new Promise<void>((resolve, reject) => {
      const req = http.request({
        host: "127.0.0.1",
        port,
        path: "/ws",
        headers: {
          connection: "Upgrade",
          upgrade: "websocket",
        },
      });
      req.once("upgrade", (_res, socket) => {
        socket.destroy();
        resolve();
      });
      req.once("error", reject);
      req.end();
    });

    assert.deepEqual(observed, [
      "synthetic-response-write-error",
      "synthetic-upgrade-socket-error",
    ]);
  } finally {
    await drainAndCloseHttpServer(server, { graceMs: 100 });
  }
});

test("keepIdleConnections sets 95s keepAliveTimeout and ends sockets after in-flight response closes", async () => {
  let releaseResponse!: () => void;
  const requestArrived = new Promise<void>((resolve) => {
    releaseResponse = resolve;
  });
  let finishHandler!: () => void;
  const allowFinish = new Promise<void>((resolve) => {
    finishHandler = resolve;
  });

  const server = createServer((_request, response) => {
    releaseResponse();
    void allowFinish.then(() => {
      response.writeHead(200, { "content-type": "text/plain" });
      response.end("drained-ok");
    });
  });
  keepIdleConnections(server);
  assert.equal(server.keepAliveTimeout, HTTP_KEEP_ALIVE_TIMEOUT_MS);
  assert.equal(server.keepAliveTimeout, 95_000);

  const port = await listenLoopback(server);
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  try {
    const responsePromise = new Promise<{ status: number; body: string }>((resolve, reject) => {
      const req = http.get({ host: "127.0.0.1", port, path: "/slow", agent }, (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.once("end", () => {
          resolve({ status: res.statusCode ?? 0, body: Buffer.concat(chunks).toString("utf8") });
        });
      });
      req.once("error", reject);
    });

    await requestArrived;
    const closePromise = drainAndCloseHttpServer(server, { graceMs: 2_000 });
    assert.equal(server.listening, false);

    finishHandler();
    const result = await responsePromise;
    assert.equal(result.status, 200);
    assert.equal(result.body, "drained-ok");
    await closePromise;
  } finally {
    agent.destroy();
    await drainAndCloseHttpServer(server, { graceMs: 100 });
  }
});

test("exemptLongUploadsFromRequestTimeout keeps exempted uploads alive past requestTimeout, clears on close, and enforces stall timeout", async () => {
  assert.equal(UPLOAD_STALL_TIMEOUT_MS, 5 * 60 * 1_000);

  const server = createServer(
    {
      connectionsCheckingInterval: 25,
      requestTimeout: 100,
      headersTimeout: 100,
    },
    (request, response) => {
      if (request.url === "/upload") {
        allowLongUpload(request);
      }
      const chunks: Buffer[] = [];
      request.on("data", (chunk: Buffer) => chunks.push(chunk));
      request.once("end", () => {
        response.writeHead(200, { "content-type": "text/plain" });
        response.end(`received:${Buffer.concat(chunks).toString("utf8")}`);
      });
    },
  );
  guardHttpResponseWriteErrors(server);
  keepIdleConnections(server);
  exemptLongUploadsFromRequestTimeout(server, { stallTimeoutMs: 220 });

  const port = await listenLoopback(server);
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  try {
    // 1. Exempted upload stays alive past 100ms requestTimeout when sending chunks regularly.
    const uploadResult = await new Promise<{ status: number; body: string }>((resolve, reject) => {
      const req = http.request(
        { host: "127.0.0.1", port, method: "POST", path: "/upload", agent },
        (res) => {
          const chunks: Buffer[] = [];
          res.on("data", (chunk: Buffer) => chunks.push(chunk));
          res.once("end", () => {
            resolve({ status: res.statusCode ?? 0, body: Buffer.concat(chunks).toString("utf8") });
          });
        },
      );
      req.once("error", reject);
      req.write("part1-");
      setTimeout(() => req.write("part2-"), 80);
      setTimeout(() => req.end("part3"), 160);
    });
    assert.equal(uploadResult.status, 200);
    assert.equal(uploadResult.body, "received:part1-part2-part3");

    // 2. Subsequent non-upload request on the SAME keep-alive socket does NOT retain the exemption.
    const subsequentResult = await new Promise<{ status?: number; errorCode?: string }>(
      (resolve) => {
        let settled = false;
        const done = (value: { status?: number; errorCode?: string }) => {
          if (settled) return;
          settled = true;
          resolve(value);
        };
        const req = http.request(
          { host: "127.0.0.1", port, method: "POST", path: "/normal", agent },
          (res) => {
            res.resume();
            res.once("end", () => done({ status: res.statusCode }));
          },
        );
        req.once("error", (error: NodeJS.ErrnoException) => done({ errorCode: error.code }));
        req.write("slow-");
        setTimeout(() => {
          if (!req.destroyed) req.end("tail");
        }, 250);
      },
    );
    assert.equal(
      subsequentResult.status === 408 || subsequentResult.errorCode !== undefined,
      true,
      `expected 408 or socket reset on subsequent non-upload request, got ${JSON.stringify(subsequentResult)}`,
    );

    // 3. Stalled exempted upload is still destroyed when the stall timeout elapses.
    const stalledResult = await new Promise<{ status?: number; errorCode?: string }>((resolve) => {
      let settled = false;
      const done = (value: { status?: number; errorCode?: string }) => {
        if (settled) return;
        settled = true;
        resolve(value);
      };
      const req = http.request(
        {
          host: "127.0.0.1",
          port,
          method: "POST",
          path: "/upload",
          headers: { "content-length": "100" },
        },
        (res) => {
          res.resume();
          res.once("end", () => done({ status: res.statusCode }));
        },
      );
      req.once("error", (error: NodeJS.ErrnoException) => done({ errorCode: error.code }));
      req.write("stalled");
    });
    assert.ok(
      stalledResult.errorCode !== undefined,
      `expected stalled upload socket to be destroyed, got ${JSON.stringify(stalledResult)}`,
    );
  } finally {
    agent.destroy();
    await drainAndCloseHttpServer(server, { graceMs: 100 });
  }
});

test("drainAndCloseHttpServer force-destroys a hung socket once the drain deadline expires", async () => {
  let arrived!: () => void;
  const hungStarted = new Promise<void>((resolve) => {
    arrived = resolve;
  });
  const server = createServer((_request, _response) => {
    // Intentionally never end the response to simulate a hung handler/socket.
    arrived();
  });
  guardHttpResponseWriteErrors(server);
  keepIdleConnections(server);

  const port = await listenLoopback(server);
  let forceClosed = false;
  const clientClosed = new Promise<void>((resolve) => {
    const req = http.get({ host: "127.0.0.1", port, path: "/hung" });
    req.once("error", () => resolve());
    req.once("close", () => resolve());
  });

  await hungStarted;
  const startedAt = Date.now();
  await drainAndCloseHttpServer(server, {
    graceMs: 80,
    onForceClose: () => {
      forceClosed = true;
    },
  });
  const elapsedMs = Date.now() - startedAt;
  await clientClosed;

  assert.equal(forceClosed, true);
  assert.ok(
    elapsedMs >= 60 && elapsedMs < 1_000,
    `expected bounded force close, took ${elapsedMs}ms`,
  );
});

test("unauthenticated requests to all six upload routes are rejected before receiving the long-upload exemption", async () => {
  const handler = createAidenRemoteRequestHandler({
    instanceId: "inst_test",
    displayName: () => "Test Host",
    connectionMode: () => "both",
    appVersion: "0.73.0",
    now: Date.now,
    log: () => undefined,
    devices: {
      authenticate: async () => undefined,
      getAuthenticatedDevice: async () => undefined,
    } as never,
    pairing: {} as never,
  });

  const server = createServer(
    {
      connectionsCheckingInterval: 25,
      requestTimeout: 100,
      headersTimeout: 100,
    },
    (request, response) => {
      handler(request, response);
    },
  );
  guardHttpResponseWriteErrors(server);
  keepIdleConnections(server);
  exemptLongUploadsFromRequestTimeout(server);

  const port = await listenLoopback(server);
  const fileHandle = `file_${"a".repeat(43)}`;
  const uploadRoutes: Array<{ method: "PUT" | "POST"; path: string }> = [
    { method: "PUT", path: `/api/aiden/v1/bot-conversations/chat_1/files/${fileHandle}` },
    { method: "PUT", path: "/api/aiden/v1/bots/bot_1/avatar" },
    { method: "POST", path: "/api/aiden/v1/bots/bot_1/attachments" },
    { method: "PUT", path: `/api/aiden/v1/workspaces/ws_1/files/${fileHandle}` },
    { method: "POST", path: "/api/aiden/v1/speech/transcriptions" },
    { method: "POST", path: "/api/aiden/v1/chats/chat_1/attachments" },
  ];

  try {
    for (const route of uploadRoutes) {
      const result = await new Promise<{ status: number; body: string }>((resolve, reject) => {
        const req = http.request(
          {
            host: "127.0.0.1",
            port,
            method: route.method,
            path: route.path,
            headers: {
              "aiden-protocol-version": "1",
              "content-type": "application/json",
            },
          },
          (res) => {
            const chunks: Buffer[] = [];
            res.on("data", (chunk: Buffer) => chunks.push(chunk));
            res.once("end", () => {
              req.destroy();
              resolve({
                status: res.statusCode ?? 0,
                body: Buffer.concat(chunks).toString("utf8"),
              });
            });
          },
        );
        req.once("error", (error: NodeJS.ErrnoException) => {
          if (error.code === "ECONNRESET" || error.code === "EPIPE") return;
          reject(error);
        });
        // Send headers only (do not finish body) — an unauthenticated upload must be
        // rejected immediately with 401 before waiting on the body or granting exemption.
        req.flushHeaders();
      });
      assert.equal(
        result.status,
        401,
        `expected 401 before body read on ${route.method} ${route.path}, got ${result.status}`,
      );
    }
  } finally {
    await drainAndCloseHttpServer(server, { graceMs: 100 });
  }
});

test("exemptLongUploadsFromRequestTimeout destroys instead of appending a second 408 after an early rejection", async () => {
  const net = await import("node:net");
  const server = createServer(
    {
      connectionsCheckingInterval: 25,
      requestTimeout: 80,
      headersTimeout: 80,
    },
    (_request, response) => {
      response.writeHead(401, { "content-type": "application/json" });
      response.end(JSON.stringify({ error: "unauthorized" }));
    },
  );
  guardHttpResponseWriteErrors(server);
  keepIdleConnections(server);
  exemptLongUploadsFromRequestTimeout(server);

  const port = await listenLoopback(server);
  try {
    const rawResponse = await new Promise<string>((resolve, reject) => {
      const chunks: Buffer[] = [];
      const socket = net.connect({ host: "127.0.0.1", port }, () => {
        // Declare a body but leave it incomplete so requestTimeout fires after the 401 finishes.
        socket.write(
          "POST /upload HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 1024\r\n\r\npartial",
        );
      });
      socket.on("data", (chunk: Buffer) => chunks.push(chunk));
      socket.once("close", () => resolve(Buffer.concat(chunks).toString("utf8")));
      socket.once("error", (error: NodeJS.ErrnoException) => {
        if (error.code === "ECONNRESET") {
          resolve(Buffer.concat(chunks).toString("utf8"));
          return;
        }
        reject(error);
      });
    });

    assert.match(rawResponse, /^HTTP\/1\.1 401 Unauthorized/u);
    assert.equal(
      rawResponse.includes("408 Request Timeout"),
      false,
      `did not expect a second 408 response appended after 401, got: ${rawResponse}`,
    );
  } finally {
    await drainAndCloseHttpServer(server, { graceMs: 100 });
  }
});
