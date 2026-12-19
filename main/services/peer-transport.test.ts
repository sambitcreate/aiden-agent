import assert from "node:assert/strict";
import test from "node:test";
import https from "node:https";
import { IncomingMessage, type ServerResponse } from "node:http";
import { X509Certificate } from "node:crypto";
import { gzipSync } from "node:zlib";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { loadOrCreateAidenRemoteTlsIdentity } from "./aiden-remote-tls-identity.js";
import {
  PeerTransport,
  PeerEventFrames,
  PeerTransportError,
  MAX_PEER_UPLOAD_BYTES,
  parsePeerErrorEnvelope,
  peerStatusError,
  peerConnectionFailure,
} from "./peer-transport.js";
import { PeerGetEtagCache } from "./peer-get-etag-cache.js";
import {
  AIDEN_REMOTE_LEGACY_BOT_TURN_MESSAGE,
  AidenRemoteChatService,
} from "./aiden-remote-chats.js";
import { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import { AidenRemoteAttachmentStore } from "./aiden-remote-attachments.js";
import { BotMutationGate } from "./bot-mutation-gate.js";
import type { Chat } from "./types.js";
import { decryptPeerPairing, assertPeerPairingExpiry } from "./peer-pairing.js";
import {
  peerOperationRequest,
  peerOperationResult,
  peerRawUploadRequest,
} from "./peer-operation.js";
import { createAidenRemoteRequestHandler } from "./aiden-remote-router.js";
import type { AidenRemoteCapability } from "./aiden-remote-protocol.js";
import { AidenRemotePairingService } from "./aiden-remote-pairing.js";
import { PeerHostRegistry, type StoredPeerHost } from "./peer-host-registry.js";

test("desktop manual pairing consumes the native clients' canonical cryptographic vector", async () => {
  const vector = JSON.parse(
    await readFile(
      new URL(
        "../../protocol/aiden-remote/v1/fixtures/manual-pairing-vector.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const envelope = vector.bootstrap;
  const endpoint = JSON.parse(vector.payload).bootstrap.endpoint;
  const decoded = decryptPeerPairing(
    envelope,
    vector.code,
    endpoint,
    Date.parse(envelope.expiresAt) - 1000,
  );
  assert.equal(decoded.endpoint, endpoint);
  assert.throws(() => decryptPeerPairing(envelope, "0000-0000-0000-0000-0000", endpoint));
});

test("closed peer operations reject injected routes and require mutation identity", async () => {
  for (const operation of ["cancel", "respondApproval"]) {
    assert.throws(() => peerOperationRequest({ operation, resourceId: "resource" }));
    assert.equal(
      peerOperationRequest({
        operation,
        resourceId: "resource",
        idempotencyKey: "k".repeat(32),
      }).idempotencyKey,
      "k".repeat(32),
    );
  }
  assert.throws(() => peerOperationRequest({ operation: "send", resourceId: "chat" }));
  assert.throws(() => peerOperationRequest({ operation: "server", path: "/secrets" }));
  assert.throws(() => peerOperationRequest({ operation: "unknown" }));
  assert.deepEqual(
    peerOperationRequest({
      operation: "file",
      workspaceId: "work",
      resourceId: "file_handle",
    }),
    { method: "GET", path: "/workspaces/work/files/file_handle" },
  );
  await assert.rejects(
    peerOperationResult({ operation: "server" }, { nested: { credential: "secret" } }),
    /response contract/,
  );
  await assert.rejects(peerOperationResult({ operation: "chat" }, { id: "missing-fields" }));
});

test("real HTTPS verifies CA and SPKI, rejects redirects/oversized JSON, and parses chunked SSE", async (t) => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-test-"));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  const issuedCapabilities: string[][] = [];
  const pairingService = new AidenRemotePairingService(
    "host_tls",
    {
      revokeDevice: async () => true,
      issueDevice: async (input) => {
        issuedCapabilities.push([...input.capabilities!]);
        return {
          credential: "a".repeat(43),
          device: {
            id: "device_tls",
            name: input.name,
            type: input.type,
            clientVersion: input.clientVersion,
            capabilities: [...input.capabilities!],
            createdAt: Date.now(),
            lastSeenAt: 0,
          },
        };
      },
    },
    undefined,
    undefined,
    undefined,
    undefined,
    () => true,
  );
  const actualRouter = createAidenRemoteRequestHandler({
    instanceId: "host_tls",
    displayName: () => "TLS fixture",
    appVersion: "1",
    pairing: pairingService,
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async (credential) =>
        credential === "a".repeat(43)
          ? {
              id: "device_tls",
              name: "Desktop",
              revoked: false,
              acceptsBotCapabilities: false,
              capabilities: new Set(["server:read"]),
            }
          : null,
    },
    connectionMode: () => "lan",
    now: Date.now,
    log: () => undefined,
  });
  let redirected = 0;
  let receivedRequests = 0;
  let liveResponse: ServerResponse | undefined;
  let slowResponse: ServerResponse | undefined;
  let slowArrived!: () => void;
  const slowRequested = new Promise<void>((resolve) => {
    slowArrived = resolve;
  });
  const server = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (request, response) => {
      receivedRequests++;
      if (request.url?.endsWith("/pairing/exchange") || request.url?.endsWith("/server")) {
        void actualRouter(request, response);
        return;
      }
      if (request.url?.endsWith("/redirect")) {
        response.writeHead(302, { Location: "/target" });
        response.end();
        return;
      }
      if (request.url === "/target") redirected++;
      if (request.url?.endsWith("/never-answers")) return;
      if (request.url?.endsWith("/slow-open")) {
        // Headers wait until the test sends them.
        slowResponse = response;
        slowArrived();
        return;
      }
      if (request.url?.endsWith("/live")) {
        liveResponse = response;
        response.writeHead(200, { "Content-Type": "text/event-stream" });
        response.write("data: start\n\n");
        return;
      }
      if (request.url?.endsWith("/denied")) {
        response.writeHead(403, { "Content-Type": "application/json" });
        response.end(
          JSON.stringify({
            error: {
              code: "capability_denied",
              message: "No.",
              retryable: false,
            },
          }),
        );
        return;
      }
      if (request.url?.endsWith("/revoked")) {
        response.writeHead(403, { "Content-Type": "application/json" });
        response.end(
          JSON.stringify({
            error: {
              code: "credential_revoked",
              message: "No.",
              retryable: false,
            },
          }),
        );
        return;
      }
      if (request.url?.endsWith("/resume")) {
        response.writeHead(200, { "Content-Type": "text/event-stream" });
        response.end(`data: ${request.headers["last-event-id"] ?? "none"}\n\n`);
        return;
      }
      if (request.url?.endsWith("/upload")) {
        let received = 0;
        request.on("data", (chunk: Buffer) => {
          received += chunk.length;
        });
        request.on("end", () => {
          response.writeHead(201, { "Content-Type": "application/json" });
          response.end(JSON.stringify({ received }));
        });
        return;
      }
      if (request.url?.endsWith("/events")) {
        response.writeHead(200, { "Content-Type": "text/event-stream" });
        response.write(': hello\n\nid: 1\ndata: {"text":');
        response.end('"hello"}\n\n');
        return;
      }
      response.writeHead(200, { "Content-Type": "application/json" });
      response.end(
        request.url?.endsWith("/large")
          ? JSON.stringify({ text: "a".repeat(1_048_576) })
          : '{"ok":true}',
      );
    },
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const trust = {
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
  };
  try {
    const client = new PeerTransport(trust);
    await assert.rejects(
      client.json({ path: "/never-answers", timeoutMs: 50 }),
      (error: unknown) => {
        assert.ok(error instanceof PeerTransportError);
        assert.equal(error.failure, "timeout");
        return true;
      },
    );
    const badDns = new PeerTransport(
      { ...trust, endpoint: "https://missing.example/api/aiden/v1" },
      {
        lookup: (_hostname, _options, callback) =>
          callback(Object.assign(new Error("private endpoint text"), { code: "ENOTFOUND" }), "", 4),
      },
    );
    await assert.rejects(badDns.json({ path: "/server" }), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.failure, "dns");
      assert.equal(error.message.includes("private"), false);
      return true;
    });
    assert.equal(
      (
        (await client.json({
          path: "/server",
          credential: "a".repeat(43),
        })) as { name: string }
      ).name,
      "TLS fixture",
    );
    let savedHosts: StoredPeerHost[] = [];
    const registry = new PeerHostRegistry({
      storage: {
        load: async () => [],
        save: async (hosts) => {
          savedHosts = hosts;
        },
      },
      localInstanceId: async () => "different_local_host",
      deviceName: "Desktop",
      clientVersion: "1",
      platform: "mac",
    });
    const opened = pairingService.begin(trust.endpoint, trust.serverSpkiSha256);
    const view = await registry.pair({ ...trust, ...opened.bootstrap });
    assert.equal(view.id, "host_tls");
    assert.equal(savedHosts.length, 1);
    assert.equal(view.state, "connected");
    // A desktop controller opts into the host-wide run vocabulary at pairing.
    for (const capability of ["host:events", "runs:observe", "runs:control"]) {
      assert.ok(issuedCapabilities[0]!.includes(capability), capability);
    }
    registry.close();
    // A pin mismatch is an identity change, never mere unavailability.
    const beforeRejectedPin = receivedRequests;
    await assert.rejects(
      new PeerTransport({
        ...trust,
        serverSpkiSha256: `sha256/${Buffer.alloc(32).toString("base64")}`,
      }).json({ path: "/server", credential: "a".repeat(43) }),
      (error: unknown) => {
        assert.ok(error instanceof PeerTransportError);
        assert.equal(error.code, "identity_changed");
        assert.equal(error.identitySource, "tls");
        assert.equal(error.failure, "tls");
        assert.equal(error.retryableIdentity, undefined);
        return true;
      },
    );
    assert.equal(
      receivedRequests,
      beforeRejectedPin,
      "a wrong pin must fail before sending any HTTP request or credential",
    );
    // A `.local` hostname mismatch in TLS also carries `"tls"` provenance without sending HTTP bytes.
    await assert.rejects(
      new PeerTransport(
        {
          ...trust,
          endpoint: `https://unexpected-host.local:${address.port}/api/aiden/v1`,
        },
        {
          lookup: (_hostname, options, callback) => {
            if (options.all) callback(null, [{ address: "127.0.0.1", family: 4 }]);
            else callback(null, "127.0.0.1", 4);
          },
        },
      ).json({
        method: "POST",
        path: "/upload",
        credential: "a".repeat(43),
        body: { secret: "never-sent" },
      }),
      (error: unknown) => {
        assert.ok(error instanceof PeerTransportError);
        assert.equal(error.code, "identity_changed");
        assert.equal(error.identitySource, "tls");
        assert.equal(error.failure, "tls");
        return true;
      },
    );
    assert.equal(
      receivedRequests,
      beforeRejectedPin,
      "a wrong hostname must fail before sending any HTTP request or credential",
    );
    // Envelope codes separate an answered per-operation refusal from a revoked credential.
    await assert.rejects(
      client.json({ path: "/denied", credential: "a".repeat(43) }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "request_failed" &&
        error.status === 403 &&
        error.remote?.code === "capability_denied",
    );
    await assert.rejects(
      client.json({ path: "/revoked", credential: "a".repeat(43) }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "authentication_required" &&
        error.remote?.code === "credential_revoked",
    );
    const resumed: string[] = [];
    const openedAt: number[] = [];
    assert.deepEqual(
      await client.events(
        {
          path: "/resume",
          lastEventId: "epoch_1:41",
          onOpen: () => openedAt.push(resumed.length),
        },
        (frame) => resumed.push(frame),
      ),
      { reason: "eof" },
    );
    assert.deepEqual(resumed, ["data: epoch_1:41"]);
    // The accepted-stream signal precedes every frame; a refused stream never opens.
    assert.deepEqual(openedAt, [0]);
    await assert.rejects(
      client.events({ path: "/denied", onOpen: () => openedAt.push(-1) }, () => {}),
    );
    assert.deepEqual(openedAt, [0]);
    await assert.rejects(client.events({ path: "/resume", lastEventId: "bad\nid" }, () => {}));
    await assert.rejects(client.json({ path: "/redirect", credential: "a".repeat(43) }));
    assert.equal(redirected, 0);
    await assert.rejects(client.json({ path: "/large" }));
    // A request body over 1 MiB leaves only where the operation allows an
    // upload, and never past the upload ceiling, whatever the caller asks for.
    const upload = { data: "a".repeat(2 * 1_048_576) };
    await assert.rejects(
      client.json({ method: "POST", path: "/upload", body: upload }),
      /too large/u,
    );
    const accepted = (await client.json({
      method: "POST",
      path: "/upload",
      body: upload,
      maxBodyBytes: MAX_PEER_UPLOAD_BYTES,
    })) as { received: number };
    assert.equal(accepted.received, Buffer.byteLength(JSON.stringify(upload)));
    await assert.rejects(
      client.json({
        method: "POST",
        path: "/upload",
        body: { data: "a".repeat(MAX_PEER_UPLOAD_BYTES) },
        maxBodyBytes: Number.MAX_SAFE_INTEGER,
      }),
      /too large/u,
    );
    const frames: string[] = [];
    await client.events({ path: "/events" }, (frame) => frames.push(frame));
    assert.deepEqual(frames, ['id: 1\ndata: {"text":"hello"}']);
    t.mock.timers.enable({ apis: ["setTimeout"] });
    let received!: () => void;
    let nextFrame = new Promise<void>((resolve) => {
      received = resolve;
    });
    const live = client.events({ path: "/live" }, () => received());
    await nextFrame;
    // Completed frames keep the frame deadline alive, but cannot extend the session cap;
    // reaching the cap is a resumable outcome, not an error.
    for (let i = 0; i < 14; i++) {
      t.mock.timers.tick(20_000);
      nextFrame = new Promise<void>((resolve) => {
        received = resolve;
      });
      liveResponse!.write("data: pulse\n\n");
      await nextFrame;
    }
    t.mock.timers.tick(20_000);
    assert.deepEqual(await live, { reason: "capped" });
    // Even a peer that has sent headers and one valid frame must finish its next frame.
    nextFrame = new Promise<void>((resolve) => {
      received = resolve;
    });
    const stalled = client.events({ path: "/live" }, () => received());
    const stalledRejected = assert.rejects(stalled, (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.failure, "timeout");
      return true;
    });
    await nextFrame;
    liveResponse!.write("data: partial");
    t.mock.timers.tick(30_000);
    await stalledRejected;
    // A slow connect does not eat into the quiet time allowed before the first frame.
    let slowOpened!: () => void;
    const openedNow = new Promise<void>((resolve) => {
      slowOpened = resolve;
    });
    nextFrame = new Promise<void>((resolve) => {
      received = resolve;
    });
    const slow = client.events({ path: "/slow-open", onOpen: () => slowOpened() }, () =>
      received(),
    );
    // An early abort surfaces as the stream's rejection rather than a hang.
    const unlessEnded = (step: Promise<void>) => Promise.race([step, slow.then(() => {})]);
    await slowRequested;
    t.mock.timers.tick(25_000);
    slowResponse!.writeHead(200, { "Content-Type": "text/event-stream" });
    slowResponse!.flushHeaders();
    await unlessEnded(openedNow);
    t.mock.timers.tick(20_000);
    slowResponse!.write("data: first\n\n");
    await unlessEnded(nextFrame);
    slowResponse!.end();
    assert.deepEqual(await slow, { reason: "eof" });
    t.mock.timers.reset();
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test(
  "SSE one-byte trickles and heartbeat floods have bounded work and size",
  { timeout: 5000 },
  () => {
    const parser = new PeerEventFrames();
    const one = Buffer.from("a");
    for (let i = 0; i < 1_048_576; i++)
      parser.push(
        one,
        () => {},
        () => {},
      );
    assert.throws(
      () =>
        parser.push(
          Buffer.from("aaaaa"),
          () => {},
          () => {},
        ),
      /large/,
    );
    const flood = new PeerEventFrames();
    let boundaries = 0;
    assert.throws(
      () =>
        flood.push(
          Buffer.from(": ping\n\n".repeat(16_385)),
          () => {
            throw new Error("Heartbeat emitted");
          },
          () => {
            boundaries++;
          },
        ),
      /budget/,
    );
    assert.equal(boundaries, 16_384);
    // A long-lived feed keeps going: committed frames release the rolling budget.
    const feed = new PeerEventFrames();
    const committed = Buffer.from(`id: e:1\ndata: ${"x".repeat(1000)}\n\n`.repeat(1024));
    let delivered = 0;
    for (let round = 0; round < 24; round++)
      feed.push(
        committed,
        () => delivered++,
        () => {},
      );
    assert.equal(delivered, 24 * 1024);
    const uncommitted = new PeerEventFrames();
    assert.throws(
      () =>
        uncommitted.push(
          Buffer.from(`data: ${"x".repeat(1000)}\n\n`.repeat(17 * 1024)),
          () => {},
          () => {},
        ),
      /budget/,
    );
    const split = new PeerEventFrames();
    const frames: string[] = [];
    for (const byte of Buffer.from("data: ☃\r\n\r\n"))
      split.push(
        Buffer.from([byte]),
        (frame) => frames.push(frame),
        () => {},
      );
    split.end();
    assert.deepEqual(frames, ["data: ☃"]);
  },
);

test("a Mac holding attachments:raw sends a picture to a real host as its own bytes, and anything else as JSON", async () => {
  const { AidenRemoteAttachmentStore } = await import("./aiden-remote-attachments.js");
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-raw-"));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  // A real 1x1 PNG, so the host's own checks decide what is accepted.
  const png = Buffer.from(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f000502020150a5f5730000000049454e44ae426082",
    "hex",
  );
  const store = new AidenRemoteAttachmentStore();
  const received: Array<{ contentType: string | undefined; bytes: number }> = [];
  let grants = new Set<AidenRemoteCapability>([
    "server:read",
    "bot:read",
    "bot:write",
    "chat:write",
  ]);
  const router = createAidenRemoteRequestHandler({
    instanceId: "host_raw",
    displayName: () => "Raw fixture",
    appVersion: "1",
    pairing: new AidenRemotePairingService("host_raw", {
      issueDevice: async () => {
        throw new Error("unused");
      },
      revokeDevice: async () => {
        throw new Error("unused");
      },
    }),
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async (credential) =>
        credential === "a".repeat(43)
          ? {
              id: "device_raw",
              name: "Desktop",
              revoked: false,
              acceptsBotCapabilities: true,
              capabilities: grants,
            }
          : null,
    },
    botSessions: {
      supportsAttachments: true,
      uploadAttachment: async (deviceId: string, botId: string, body: unknown) =>
        store.upload(deviceId, `bot:${botId}`, body),
      removeAttachment: async () => {},
    } as never,
    connectionMode: () => "lan",
    now: Date.now,
    log: () => undefined,
  });
  const server = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (request, response) => {
      received.push({
        contentType: request.headers["content-type"],
        bytes: Number(request.headers["content-length"]),
      });
      void router(request, response);
    },
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const client = new PeerTransport({
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
  });
  const send = (operation: Record<string, unknown>, raw: boolean) => {
    const request = peerOperationRequest(operation);
    return client.json({
      ...(raw ? peerRawUploadRequest(operation, request) : request),
      credential: "a".repeat(43),
    });
  };
  const picture = {
    operation: "uploadBotAttachment",
    resourceId: "bot-1",
    body: {
      name: "it's Café (1).png",
      mimeType: "image/png",
      kind: "image",
      data: png.toString("base64"),
    },
  };
  try {
    // The JSON envelope works for every host.
    const viaJson = (await send(picture, false)) as { name: string; size: number };
    assert.equal(viaJson.name, "it's Café (1).png");
    assert.equal(received[received.length - 1]?.contentType, "application/json");

    // Raw bytes from a Mac without the grant are refused, never quietly taken.
    await assert.rejects(send(picture, true), (error: unknown) => {
      assert.ok(error instanceof PeerTransportError);
      assert.equal(error.status, 403);
      return true;
    });

    grants = new Set([...grants, "attachments:raw"]);
    const viaRaw = (await send(picture, true)) as { name: string; size: number; mimeType: string };
    assert.equal(viaRaw.name, "it's Café (1).png", "the name survives percent-encoding");
    assert.equal(viaRaw.size, png.length);
    assert.deepEqual(
      received[received.length - 1],
      { contentType: "image/png", bytes: png.length },
      "the picture's own bytes, no base64",
    );
    assert.ok(png.length < Buffer.byteLength(JSON.stringify(picture.body)));

    // Text, and a picture type the raw route does not take, keep the envelope.
    const text = {
      operation: "uploadBotAttachment",
      resourceId: "bot-1",
      body: { name: "a.txt", mimeType: "text/plain", kind: "text", text: "hi" },
    };
    assert.equal(peerRawUploadRequest(text, peerOperationRequest(text)).rawBody, undefined);
    const gif = { ...picture, body: { ...picture.body, mimeType: "image/gif" } };
    assert.equal(peerRawUploadRequest(gif, peerOperationRequest(gif)).rawBody, undefined);
    // A name that cannot be percent-encoded (a lone surrogate) keeps the envelope instead of failing the call.
    const unpaired = { ...picture, body: { ...picture.body, name: "\uD800.png" } };
    assert.equal(peerRawUploadRequest(unpaired, peerOperationRequest(unpaired)).rawBody, undefined);
    const send2 = {
      operation: "send",
      resourceId: "chat_1",
      idempotencyKey: "k".repeat(16),
      body: { text: "hi" },
    };
    assert.deepEqual(
      peerRawUploadRequest(send2, peerOperationRequest(send2)),
      peerOperationRequest(send2),
    );
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("pairing tolerates bounded skew but rejects nonsense expiry", () => {
  const now = Date.now();
  for (const delta of [-120_000, 0, 300_000, 420_000])
    assertPeerPairingExpiry(new Date(now + delta).toISOString(), now);
  for (const delta of [-120_001, 420_001])
    assert.throws(() => assertPeerPairingExpiry(new Date(now + delta).toISOString(), now));
  assert.throws(() => assertPeerPairingExpiry("nonsense", now));
});

test("every exposed operation rejects malformed DTOs and preserves legitimate content", async () => {
  const operations = [
    "server",
    "summaries",
    "workspaces",
    "models",
    "chat",
    "roots",
    "children",
    "stream",
    "approval",
    "files",
    "file",
    "git",
    "createChat",
    "send",
    "renameChat",
    "deleteChat",
    "cancel",
    "respondApproval",
    "selectFolder",
    "createWorkspace",
  ];
  for (const operation of operations)
    await assert.rejects(peerOperationResult({ operation }, {}), operation);
  const models = {
    providers: [],
    defaults: { secret: "model-id", headers: "another-model" },
  };
  assert.deepEqual(await peerOperationResult({ operation: "models" }, models), models);
  assert.deepEqual(await peerOperationResult({ operation: "approval" }, { approval: null }), {
    approval: null,
  });
  await assert.rejects(
    peerOperationResult({ operation: "approval" }, { approval: null, credential: "private" }),
  );
  assert.equal(await peerOperationResult({ operation: "deleteChat" }, undefined), undefined);
});

test("a host's own explanation reaches this Mac, so a refused request says what to do", () => {
  const envelope = (code: string, message: unknown) => JSON.stringify({ error: { code, message } });
  const refused = peerStatusError(
    400,
    parsePeerErrorEnvelope(envelope("invalid_request", AIDEN_REMOTE_LEGACY_BOT_TURN_MESSAGE)),
  );
  assert.equal(refused.code, "request_failed");
  assert.equal(refused.message, AIDEN_REMOTE_LEGACY_BOT_TURN_MESSAGE);
  assert.equal(
    peerStatusError(404, parsePeerErrorEnvelope(envelope("not_found", "Gone.\u0007\n\u202eevil")))
      .message,
    "Gone. evil",
    "control and direction characters never reach the toast",
  );
  assert.equal(
    peerStatusError(400, parsePeerErrorEnvelope(envelope("invalid_request", "x".repeat(301))))
      .message,
    "The other device could not complete this request.",
  );
  assert.equal(
    peerStatusError(401, parsePeerErrorEnvelope(envelope("unauthorized", "Bearer token expired")))
      .message,
    "Pair this device again to reconnect.",
    "a lost pairing keeps this Mac's own advice",
  );
});

test("transport diagnoses fixed OS codes without forwarding error text", () => {
  for (const [code, expected] of [
    ["ECONNREFUSED", "refused"],
    ["EAI_AGAIN", "dns"],
    ["ETIMEDOUT", "timeout"],
    ["EHOSTUNREACH", "network"],
    ["CERT_HAS_EXPIRED", "tls"],
    ["ERR_AIDEN_PEER_IDENTITY", "tls"],
    ["UNABLE_TO_VERIFY_LEAF_SIGNATURE", "tls"],
    ["SELF_SIGNED_CERT_IN_CHAIN", "tls"],
    ["ERR_TLS_CERT_ALTNAME_INVALID", "tls"],
    ["ECONNRESET", "unreachable"],
  ]) {
    assert.equal(peerConnectionFailure({ code, message: "credential=private" }), expected);
  }
  assert.equal(peerConnectionFailure(new Error("ECONNREFUSED private")), "unreachable");
});

test("PeerTransport negotiates gzip on JSON, enforces decompressed byte caps, and supports If-None-Match / 304", async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-gzip-"));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  const seenHeaders: Array<{
    url: string;
    acceptEncoding: string | undefined;
    ifNoneMatch: string | undefined;
  }> = [];
  const png = Buffer.from(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d49444154789c63f8cfc0f01f000502020150a5f5730000000049454e44ae426082",
    "hex",
  );
  const bigValidPayload = JSON.stringify({ text: "x".repeat(4096) });
  // True high-ratio gzip bombs (~20 KiB compressed -> 20 MiB / 512 KiB expanded).
  const zipBombJson = gzipSync(Buffer.alloc(20 * 1024 * 1024, 0x41));
  const zipBombError = gzipSync(Buffer.alloc(512 * 1024, 0x42));
  const gzippedError = gzipSync(
    Buffer.from(
      JSON.stringify({
        error: { code: "capability_denied", message: "Gzipped refusal.", retryable: false },
      }),
    ),
  );
  const server = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (request, response) => {
      seenHeaders.push({
        url: request.url ?? "",
        acceptEncoding: request.headers["accept-encoding"],
        ifNoneMatch: request.headers["if-none-match"],
      });
      if (request.url?.endsWith("/gzip")) {
        response.writeHead(200, {
          "Content-Type": "application/json",
          "Content-Encoding": "gzip",
          ETag: 'W/"etag-v1"',
        });
        response.end(gzipSync(Buffer.from(bigValidPayload)));
        return;
      }
      if (request.url?.endsWith("/x-gzip")) {
        response.writeHead(200, {
          "Content-Type": "application/json",
          "Content-Encoding": "x-gzip",
        });
        response.end(gzipSync(Buffer.from('{"encoding":"x-gzip"}')));
        return;
      }
      if (request.url?.endsWith("/unsupported-encoding")) {
        response.writeHead(200, {
          "Content-Type": "application/json",
          "Content-Encoding": "br",
        });
        response.end('{"ok":true}');
        return;
      }
      if (request.url?.endsWith("/zip-bomb")) {
        response.writeHead(200, {
          "Content-Type": "application/json",
          "Content-Encoding": "gzip",
        });
        response.end(zipBombJson);
        return;
      }
      if (request.url?.endsWith("/gzip-error")) {
        response.writeHead(403, {
          "Content-Type": "application/json",
          "Content-Encoding": "gzip",
        });
        response.end(gzippedError);
        return;
      }
      if (request.url?.endsWith("/zip-bomb-error")) {
        response.writeHead(400, {
          "Content-Type": "application/json",
          "Content-Encoding": "gzip",
        });
        response.end(zipBombError);
        return;
      }
      if (request.url?.endsWith("/conditional")) {
        if (request.headers["if-none-match"] === 'W/"etag-v1"') {
          response.writeHead(304, { ETag: 'W/"etag-v1"' });
          response.end();
          return;
        }
        response.writeHead(200, {
          "Content-Type": "application/json",
          ETag: 'W/"etag-v1"',
        });
        response.end('{"fresh":true}');
        return;
      }
      if (request.url?.endsWith("/unsolicited-304")) {
        response.writeHead(304, { ETag: 'W/"etag-v1"' });
        response.end();
        return;
      }
      if (request.url?.endsWith("/image")) {
        response.writeHead(200, { "Content-Type": "image/png" });
        response.end(png);
        return;
      }
      if (request.url?.endsWith("/events")) {
        response.writeHead(200, { "Content-Type": "text/event-stream" });
        response.end("data: ok\n\n");
        return;
      }
      response.writeHead(404);
      response.end();
    },
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const client = new PeerTransport({
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
  });
  try {
    // JSON requests send Accept-Encoding: gzip and decompress gzip & x-gzip bodies.
    const gzipped = await client.jsonResponse({ path: "/gzip" });
    assert.equal(gzipped.notModified, false);
    if (!gzipped.notModified) {
      assert.equal((gzipped.value as { text: string }).text.length, 4096);
      assert.equal(gzipped.etag, 'W/"etag-v1"');
      assert.equal(gzipped.bytes, Buffer.byteLength(bigValidPayload, "utf8"));
    }
    assert.equal(seenHeaders[seenHeaders.length - 1]?.acceptEncoding, "gzip");

    assert.deepEqual(await client.json({ path: "/x-gzip" }), { encoding: "x-gzip" });

    // Unsupported Content-Encoding is rejected with invalid_response.
    await assert.rejects(
      client.json({ path: "/unsupported-encoding" }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "invalid_response" &&
        error.status === 200,
    );

    // Over-limit decompressed JSON is rejected promptly with invalid_response (per-chunk zip-bomb guard).
    assert.ok(zipBombJson.length < 32_768, "20 MiB gzip bomb is tiny on the wire (< 32 KiB)");
    await assert.rejects(
      client.json({ path: "/zip-bomb" }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "invalid_response" &&
        error.status === 200,
    );

    // Gzipped JSON error envelopes are decompressed; over-limit error bombs drop remote detail safely.
    await assert.rejects(
      client.json({ path: "/gzip-error" }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "request_failed" &&
        error.status === 403 &&
        error.remote?.code === "capability_denied" &&
        error.remote.message === "Gzipped refusal.",
    );
    assert.ok(zipBombError.length < 4_096, "512 KiB error bomb is tiny on the wire (< 4 KiB)");
    await assert.rejects(
      client.json({ path: "/zip-bomb-error" }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "request_failed" &&
        error.status === 400 &&
        error.remote === undefined,
    );

    // Conditional GET sends If-None-Match and returns structured notModified on 304 via jsonResponse().
    const first = await client.jsonResponse({ path: "/conditional" });
    assert.equal(first.notModified, false);
    if (!first.notModified) assert.equal(first.etag, 'W/"etag-v1"');
    const second = await client.jsonResponse({
      path: "/conditional",
      ifNoneMatch: 'W/"etag-v1"',
    });
    assert.deepEqual(second, { notModified: true, etag: 'W/"etag-v1"' });
    assert.equal(seenHeaders[seenHeaders.length - 1]?.ifNoneMatch, 'W/"etag-v1"');

    // json() never returns a { notModified: true } sentinel as a payload; it fails closed on 304.
    await assert.rejects(
      client.json({ path: "/conditional", ifNoneMatch: 'W/"etag-v1"' }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "invalid_response" &&
        error.status === 304,
    );

    // Unsolicited 304 (without If-None-Match) is rejected even on jsonResponse().
    await assert.rejects(
      client.jsonResponse({ path: "/unsolicited-304" }),
      (error: unknown) =>
        error instanceof PeerTransportError &&
        error.code === "invalid_response" &&
        error.status === 304,
    );

    // SSE and binary requests keep Accept-Encoding: identity.
    await client.binary({ path: "/image" });
    assert.equal(seenHeaders[seenHeaders.length - 1]?.acceptEncoding, "identity");
    await client.events({ path: "/events" }, () => {});
    assert.equal(seenHeaders[seenHeaders.length - 1]?.acceptEncoding, "identity");
  } finally {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("PeerGetEtagCache enforces per-host isolation, LRU count/byte caps, and safe cloning", () => {
  const cache = new PeerGetEtagCache({ maxEntriesPerHost: 2, maxBytesPerHost: 100 });
  const original = { nested: { text: "v1" } };
  cache.set("host_a", "/a", 'W/"a"', original, 40);
  original.nested.text = "mutated-outside";
  const hitA = cache.get("host_a", "/a");
  assert.ok(hitA);
  const cloned = cache.clonePayload(hitA) as { nested: { text: string } };
  assert.equal(cloned.nested.text, "v1");
  cloned.nested.text = "mutated-copy";
  assert.equal(
    (cache.clonePayload(cache.get("host_a", "/a")!) as { nested: { text: string } }).nested.text,
    "v1",
  );

  // Per-host isolation: host_b cannot read or evict host_a.
  cache.set("host_b", "/a", 'W/"b"', { host: "b" }, 40);
  assert.equal(cache.get("host_a", "/a")?.etag, 'W/"a"');
  assert.equal(cache.get("host_b", "/a")?.etag, 'W/"b"');

  // LRU entry-count eviction on host_a: touching /a makes /b oldest when /c is inserted.
  cache.set("host_a", "/b", 'W/"b1"', { v: 2 }, 40);
  assert.equal(cache.get("host_a", "/a")?.etag, 'W/"a"');
  cache.set("host_a", "/c", 'W/"c1"', { v: 3 }, 40);
  assert.equal(cache.get("host_a", "/b"), undefined, "LRU evicted /b");
  assert.equal(cache.get("host_a", "/a")?.etag, 'W/"a"');
  assert.equal(cache.get("host_a", "/c")?.etag, 'W/"c1"');

  // Byte-cap eviction: adding an 80-byte entry evicts older entries to stay <= 100 bytes.
  cache.set("host_a", "/big", 'W/"big"', { v: 4 }, 80);
  assert.equal(cache.get("host_a", "/a"), undefined);
  assert.equal(cache.get("host_a", "/c"), undefined);
  assert.equal(cache.get("host_a", "/big")?.etag, 'W/"big"');

  // Clearing host_a leaves host_b intact.
  cache.clearHost("host_a");
  assert.equal(cache.get("host_a", "/big"), undefined);
  assert.equal(cache.get("host_b", "/a")?.etag, 'W/"b"');
});

test("PeerHostRegistry caches GET /chats/{id} and /chats/{id}/messages ETags against the real router with 304 and gzip", async () => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-etag-int-"));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  const credential = "c".repeat(43);
  let currentChat: Chat = {
    id: "chat-1",
    title: "Long discussion",
    workspaceId: "ws-1",
    providerId: "prov-1",
    model: "model-1",
    createdAt: 1_000,
    updatedAt: 2_000,
    messages: [
      {
        id: "m1",
        role: "user",
        content: "Initial question " + "a".repeat(1200),
        createdAt: 1_500,
      },
      {
        id: "m2",
        role: "assistant",
        content: "Initial answer " + "b".repeat(1200),
        createdAt: 1_900,
      },
    ],
  };
  const streams = new AidenRemoteStreamService({
    now: () => 10_000,
    cancel: () => true,
    approve: () => true,
  });
  const chats = new AidenRemoteChatService({
    application: {
      list: async () => [structuredClone(currentChat)],
      listRegular: async () => [structuredClone(currentChat)],
      listSummaryMetadata: async () => [],
      get: async (id) => ({
        chat: id === currentChat.id ? structuredClone(currentChat) : null,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      }),
      create: async () => {
        throw new Error("unused");
      },
      rename: async () => structuredClone(currentChat),
      moveEmptyToWorkspace: async () => structuredClone(currentChat),
      remove: async () => undefined,
    },
    chatStore: {
      get: async (id) => (id === currentChat.id ? structuredClone(currentChat) : null),
      appendMessage: async () => {
        throw new Error("unused");
      },
    },
    models: {
      resolve: async () => ({
        providerId: "prov-1",
        modelId: "model-1",
        thinkingLevels: [],
        supportsImages: false,
      }),
    },
    generation: {
      beginChatTurn: () => null,
      start: async () => false,
    },
    streams,
    bots: { get: async () => null },
    attachments: new AidenRemoteAttachmentStore(),
    botMutations: new BotMutationGate(),
    now: () => 10_000,
  });
  const router = createAidenRemoteRequestHandler({
    instanceId: "host_etag",
    displayName: () => "ETag host",
    appVersion: "1",
    pairing: new AidenRemotePairingService("host_etag", {
      issueDevice: async () => {
        throw new Error("unused");
      },
      revokeDevice: async () => {
        throw new Error("unused");
      },
    }),
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async (token) =>
        token === credential
          ? {
              id: "device_etag",
              name: "Desktop",
              revoked: false,
              acceptsBotCapabilities: false,
              capabilities: new Set<AidenRemoteCapability>(["server:read", "chat:read"]),
            }
          : null,
    },
    chats,
    connectionMode: () => "lan",
    now: () => 10_000,
    log: () => undefined,
  });
  const observed: Array<{
    path: string;
    status: number;
    encoding: string | undefined;
    ifNoneMatch: string | undefined;
  }> = [];
  const server = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (request, response) => {
      const urlPath = request.url ?? "";
      const ifNoneMatch = request.headers["if-none-match"];
      let encoding: string | undefined;
      const originalWriteHead = response.writeHead.bind(response);
      response.writeHead = ((statusCode: number, ...args: unknown[]) => {
        const maybeHeaders = args[args.length - 1];
        if (maybeHeaders && typeof maybeHeaders === "object" && !Array.isArray(maybeHeaders)) {
          for (const [key, value] of Object.entries(maybeHeaders as Record<string, unknown>)) {
            if (key.toLowerCase() === "content-encoding" && value !== undefined)
              encoding = String(value);
          }
        }
        return (originalWriteHead as (...params: unknown[]) => ServerResponse)(statusCode, ...args);
      }) as typeof response.writeHead;
      response.on("finish", () => {
        observed.push({
          path: urlPath,
          status: response.statusCode,
          encoding: encoding ?? response.getHeader("content-encoding")?.toString(),
          ifNoneMatch,
        });
      });
      void router(request, response);
    },
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const stored: StoredPeerHost = {
    id: "host_etag",
    name: "ETag host",
    deviceId: "device_etag",
    credential,
    enabled: true,
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
    capabilities: ["server:read", "chat:read"],
    features: ["chat-messages-window-v1"],
  };
  let saved = [stored];
  const registry = new PeerHostRegistry({
    storage: {
      load: async () => saved,
      save: async (hosts) => {
        saved = hosts;
      },
    },
    localInstanceId: async () => "local_host",
    clientVersion: "1",
    deviceName: "Desktop",
    platform: "mac",
  });
  try {
    // First GET /chats/chat-1 (>= 1024 B) returns 200 gzip.
    const chat1 = (await registry.request("host_etag", { path: "/chats/chat-1" })) as {
      id: string;
      title: string;
      messages: Array<{ id: string }>;
    };
    assert.equal(chat1.id, "chat-1");
    assert.equal(chat1.messages.length, 2);
    const firstChatObs = observed[observed.length - 1]!;
    assert.equal(firstChatObs.status, 200);
    assert.equal(firstChatObs.encoding, "gzip");
    assert.equal(firstChatObs.ifNoneMatch, undefined);

    // Mutating the returned object must not affect the cached copy.
    chat1.title = "Mutated locally";

    // Second unchanged GET /chats/chat-1 sends If-None-Match and receives 304 Not Modified.
    const chat2 = (await registry.request("host_etag", { path: "/chats/chat-1" })) as {
      title: string;
    };
    assert.equal(chat2.title, "Long discussion");
    const secondChatObs = observed[observed.length - 1]!;
    assert.equal(secondChatObs.status, 304);
    assert.ok(secondChatObs.ifNoneMatch?.startsWith('W/"'));

    // First GET /chats/chat-1/messages?limit=50 returns 200 gzip; repeated read returns 304.
    const window1 = (await registry.request("host_etag", {
      path: "/chats/chat-1/messages?limit=50",
    })) as { messages: Array<{ id: string }> };
    assert.equal(window1.messages.length, 2);
    assert.equal(observed[observed.length - 1]?.status, 200);
    assert.equal(observed[observed.length - 1]?.encoding, "gzip");

    const window2 = (await registry.request("host_etag", {
      path: "/chats/chat-1/messages?limit=50",
    })) as { messages: Array<{ id: string }> };
    assert.equal(window2.messages.length, 2);
    assert.equal(observed[observed.length - 1]?.status, 304);

    // Mutating the chat on the host causes the next read to return 200 gzip with updated data.
    currentChat = {
      ...currentChat,
      updatedAt: 3_000,
      messages: [
        ...currentChat.messages,
        { id: "m3", role: "user", content: "Follow-up " + "c".repeat(1200), createdAt: 3_000 },
      ],
    };
    const window3 = (await registry.request("host_etag", {
      path: "/chats/chat-1/messages?limit=50",
    })) as { messages: Array<{ id: string }> };
    assert.equal(window3.messages.length, 3);
    assert.equal(observed[observed.length - 1]?.status, 200);
    assert.equal(observed[observed.length - 1]?.encoding, "gzip");
    assert.ok(observed[observed.length - 1]?.ifNoneMatch?.startsWith('W/"'));

    // Disabling and re-enabling clears the host's GET ETag cache.
    await registry.setEnabled("host_etag", false);
    await registry.setEnabled("host_etag", true);
    await registry.request("host_etag", { path: "/chats/chat-1" });
    assert.equal(observed[observed.length - 1]?.status, 200);
    assert.equal(observed[observed.length - 1]?.ifNoneMatch, undefined);
  } finally {
    registry.close();
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  }
});

test("SSE onActivity fires inside frameBoundary on both data frames and heartbeat comments", async (t) => {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-activity-"));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  const server = https.createServer(
    {
      key: identity.privateKey,
      cert: identity.certificateChain,
    },
    (_req, res) => {
      res.writeHead(200, { "Content-Type": "text/event-stream; charset=utf-8" });
      res.write(": keepalive\n\n");
      res.write('id: e1:1\nevent: ping\ndata: {"ok":true}\n\n');
      res.write(": heartbeat 2\n\n");
      res.end();
    },
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  t.after(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await rm(directory, { recursive: true, force: true });
  });

  const transport = new PeerTransport({
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
  });

  let activityCount = 0;
  const frames: string[] = [];
  const end = await transport.events(
    {
      path: "/host/events",
      onActivity: () => {
        activityCount += 1;
        if (activityCount === 2) throw new Error("observer failure must not break stream");
      },
    },
    (frame) => {
      frames.push(frame);
    },
  );

  assert.deepEqual(end, { reason: "eof" });
  assert.equal(activityCount, 3, "called on both heartbeat comments and the data frame");
  assert.equal(frames.length, 1);
});

async function rejectsWithin(
  promise: Promise<unknown>,
  ms: number,
  what: string,
): Promise<unknown> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise.then(
        (value) => {
          throw new Error(`${what} resolved unexpectedly with ${JSON.stringify(value)}`);
        },
        (error: unknown) => error,
      ),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${what} did not settle within ${ms} ms`)), ms);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

test("truncated error, JSON, and SSE responses settle immediately with transport errors", async (t) => {
  // Node 22 still emits deprecated 'aborted' and ECONNRESET events on client responses.
  // Hide them so only the migrated 'close' handler can settle each truncated response early.
  const originalEmit = IncomingMessage.prototype.emit;
  t.mock.method(
    IncomingMessage.prototype,
    "emit",
    function (this: IncomingMessage, event: string | symbol, ...args: unknown[]) {
      if ((this as IncomingMessage & { statusCode?: number }).statusCode !== undefined) {
        if (event === "aborted" || event === "error") return false;
      }
      return originalEmit.call(this, event, ...args);
    },
  );
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-peer-truncated-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const identity = await loadOrCreateAidenRemoteTlsIdentity({ directory });
  const server = https.createServer(
    { key: identity.privateKey, cert: identity.certificateChain },
    (request, response) => {
      if (request.url?.endsWith("/truncated-error")) {
        response.writeHead(503, {
          "content-type": "application/json",
          "content-length": "100",
        });
        response.write('{"error":{"code":"busy"', () => {
          response.socket?.destroy();
        });
        return;
      }
      if (request.url?.endsWith("/truncated-json")) {
        response.writeHead(200, {
          "content-type": "application/json",
          "content-length": "100",
        });
        response.write('{"ok":true', () => {
          response.socket?.destroy();
        });
        return;
      }
      if (request.url?.endsWith("/truncated-sse")) {
        response.writeHead(200, {
          "content-type": "text/event-stream",
        });
        response.write("data: partial\n\n", () => {
          response.socket?.destroy();
        });
        return;
      }
      response.writeHead(404).end();
    },
  );
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(
    () =>
      new Promise<void>((resolve) => {
        server.close(() => resolve());
        server.closeAllConnections();
      }),
  );
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const client = new PeerTransport({
    endpoint: `https://127.0.0.1:${address.port}/api/aiden/v1`,
    serverSpkiSha256: identity.serverSpkiSha256,
    caCertificateDerBase64: new X509Certificate(identity.caCertificate).raw.toString("base64"),
  });
  const envelopeError = await rejectsWithin(
    client.json({ path: "/truncated-error", timeoutMs: 5_000 }),
    1_000,
    "truncated error response",
  );
  assert.ok(envelopeError instanceof PeerTransportError);
  assert.equal(envelopeError.code, "request_failed");
  assert.equal(envelopeError.status, 503);
  assert.equal(envelopeError.remote, undefined);
  const jsonError = await rejectsWithin(
    client.json({ path: "/truncated-json", timeoutMs: 5_000 }),
    1_000,
    "truncated JSON response",
  );
  assert.ok(jsonError instanceof PeerTransportError);
  assert.equal(jsonError.code, "unavailable");
  const frames: string[] = [];
  const sseError = await rejectsWithin(
    client.events({ path: "/truncated-sse", timeoutMs: 5_000 }, (frame) => frames.push(frame)),
    1_000,
    "truncated SSE response",
  );
  assert.ok(sseError instanceof PeerTransportError);
  assert.equal(sseError.code, "unavailable");
  assert.deepEqual(frames, ["data: partial"]);
});
