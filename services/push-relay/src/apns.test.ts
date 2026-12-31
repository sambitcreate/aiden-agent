import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import test from "node:test";
import {
  APNS_MAX_PAYLOAD_BYTES,
  buildApnsAlertPayload,
  buildApnsHeaders,
  buildApnsLiveActivityPayload,
  createApnsJwtCache,
} from "./apns.js";

test("alert payload carries only template text plus sealed fields and stays within 4096 bytes", () => {
  const sealed = Buffer.alloc(2076, 0x42).toString("base64");
  const payload = buildApnsAlertPayload({
    platform: "ios",
    environment: "production",
    token: "a".repeat(64),
    kind: "approval",
    thread: "chat-1",
    pairing: "0123456789abcdef",
    sealed,
    category: "aiden.run.approval",
    timeSensitive: true,
  });
  assert.deepEqual(payload, {
    aps: {
      alert: { title: "Aiden", body: "Needs your approval" },
      "mutable-content": 1,
      "thread-id": "chat-1",
      category: "aiden.run.approval",
      "interruption-level": "time-sensitive",
    },
    kind: "approval",
    pairing: "0123456789abcdef",
    sealed,
  });
  assert.ok(Buffer.byteLength(JSON.stringify(payload), "utf8") <= APNS_MAX_PAYLOAD_BYTES);
});

test("live activity payload sets topic suffix and alert only for alertKind", () => {
  const reqUpdate = {
    platform: "ios" as const,
    environment: "production" as const,
    token: "b".repeat(64),
    kind: "live_activity" as const,
    event: "update" as const,
    contentState: { v: 1 as const, status: "needs_approval" as const },
    staleDate: 1795328000,
    priority: 10 as const,
  };
  const updatePayload = buildApnsLiveActivityPayload(reqUpdate, 1_795_327_500_000);
  assert.deepEqual(updatePayload, {
    aps: {
      event: "update",
      timestamp: 1795327500,
      "content-state": { v: 1, status: "needs_approval" },
      "stale-date": 1795328000,
    },
  });
  const headers = buildApnsHeaders(reqUpdate, "sbtbiswas.AidenOnTheGo", "jwt-token");
  assert.equal(headers["apns-topic"], "sbtbiswas.AidenOnTheGo.push-type.liveactivity");
  assert.equal(headers["apns-push-type"], "liveactivity");
  assert.equal(headers["apns-priority"], "10");

  const endPayload = buildApnsLiveActivityPayload(
    { ...reqUpdate, event: "end", dismissalDate: 1795327800, alertKind: "completed" },
    1_795_327_500_000,
  );
  assert.deepEqual((endPayload.aps as Record<string, unknown>).alert, {
    title: "Aiden",
    body: "Response complete",
  });
});

test("JWT is reused within 50 minutes and refreshed after", async () => {
  const { privateKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const pem = privateKey.export({ type: "pkcs8", format: "pem" }).toString();
  let clock = 1_700_000_000_000;
  const getJwt = createApnsJwtCache(pem, "KEY1234567", "TEAM123456", () => clock);

  const first = await getJwt();
  const [headerB64] = first.split(".");
  const header = JSON.parse(Buffer.from(headerB64!, "base64url").toString("utf8")) as {
    alg: string;
    kid: string;
  };
  assert.deepEqual(header, { alg: "ES256", kid: "KEY1234567" });

  clock += 49 * 60 * 1000;
  assert.equal(await getJwt(), first);

  clock += 2 * 60 * 1000;
  const refreshed = await getJwt();
  assert.notEqual(refreshed, first);
});
