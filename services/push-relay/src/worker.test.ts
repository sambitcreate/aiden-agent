import assert from "node:assert/strict";
import { generateKeyPairSync } from "node:crypto";
import test from "node:test";
import { createPushRelayHandler, type PushRelayEnv } from "./worker.js";

const ecKey = generateKeyPairSync("ec", { namedCurve: "prime256v1" })
  .privateKey.export({ type: "pkcs8", format: "pem" })
  .toString();

const rsaKey = generateKeyPairSync("rsa", { modulusLength: 2048 })
  .privateKey.export({ type: "pkcs8", format: "pem" })
  .toString();

const TEST_RELAY_TOKEN = "relay-test-token-0123456789abcdef";

function baseEnv(overrides: Partial<PushRelayEnv> = {}): PushRelayEnv {
  return {
    APNS_KEY_P8: ecKey,
    APNS_KEY_ID: "KEY1234567",
    APNS_TEAM_ID: "TEAM123456",
    APNS_TOPIC: "sbtbiswas.AidenOnTheGo",
    FCM_SERVICE_ACCOUNT_JSON: JSON.stringify({
      project_id: "aiden-test",
      client_email: "push@aiden-test.iam.gserviceaccount.com",
      private_key: rsaKey,
    }),
    RELAY_AUTH_TOKEN: TEST_RELAY_TOKEN,
    ...overrides,
  };
}

function sendReq(body: unknown, authHeader: string | null = `Bearer ${TEST_RELAY_TOKEN}`): Request {
  return new Request("https://push.example.test/v1/send", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "cf-connecting-ip": "203.0.113.1",
      ...(authHeader !== null ? { authorization: authHeader } : {}),
    },
    body: JSON.stringify(body),
  });
}

test("maps APNs 410 and 400 BadDeviceToken to 410 gone", async () => {
  const responses = [
    new Response("", { status: 410 }),
    new Response(JSON.stringify({ reason: "BadDeviceToken" }), { status: 400 }),
  ];
  const handler = createPushRelayHandler({
    fetch: async () => responses.shift()!,
    now: () => 1_700_000_000_000,
  });
  const payload = {
    platform: "ios",
    environment: "production",
    token: "a".repeat(64),
    kind: "approval",
    thread: "chat-1",
    pairing: "0123456789abcdef",
    sealed: Buffer.from("sealed-secret-text").toString("base64"),
  };
  const r1 = await handler.fetch(sendReq(payload), baseEnv());
  assert.equal(r1.status, 410);
  assert.deepEqual(await r1.json(), { status: "gone" });

  const r2 = await handler.fetch(sendReq(payload), baseEnv());
  assert.equal(r2.status, 410);
  assert.deepEqual(await r2.json(), { status: "gone" });
});

test("maps FCM 404 UNREGISTERED to 410 gone", async () => {
  const handler = createPushRelayHandler({
    fetch: async (input) => {
      const url =
        typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.startsWith("https://oauth2.googleapis.com/")) {
        return new Response(JSON.stringify({ access_token: "ya29.test" }), { status: 200 });
      }
      return new Response(
        JSON.stringify({
          error: {
            code: 404,
            status: "NOT_FOUND",
            details: [{ errorCode: "UNREGISTERED" }],
          },
        }),
        { status: 404 },
      );
    },
    now: () => 1_700_000_000_000,
  });
  const res = await handler.fetch(
    sendReq({
      platform: "android",
      token: "fcm-token-123",
      kind: "scheduled_run",
      thread: "bot-1",
      pairing: "0123456789abcdef",
      sealed: Buffer.from("sealed-secret-text").toString("base64"),
      highPriority: true,
    }),
    baseEnv(),
  );
  assert.equal(res.status, 410);
  assert.deepEqual(await res.json(), { status: "gone" });
});

test("returns 429 when a rate limiter rejects and never echoes request data in errors", async () => {
  const handler = createPushRelayHandler({
    fetch: async () => new Response("server error", { status: 500 }),
  });
  const secretToken = "deadbeef".repeat(8);
  const limited = await handler.fetch(
    sendReq({
      platform: "ios",
      environment: "production",
      token: secretToken,
      kind: "test",
      thread: "t",
      pairing: "0123456789abcdef",
      sealed: Buffer.from("super-secret-sealed").toString("base64"),
    }),
    baseEnv({
      PER_TOKEN: { limit: async () => ({ success: false }) },
    }),
  );
  assert.equal(limited.status, 429);
  const limitedText = await limited.text();
  assert.equal(limitedText.includes(secretToken), false);
  assert.deepEqual(JSON.parse(limitedText), { status: "slow_down" });

  const invalid = await handler.fetch(sendReq({ badField: secretToken }), baseEnv());
  assert.equal(invalid.status, 400);
  const invalidText = await invalid.text();
  assert.equal(invalidText.includes(secretToken), false);
  assert.deepEqual(JSON.parse(invalidText), { status: "invalid" });
});

test("rejects invalid UTF-8 with 400, normalizes iOS token case in PER_TOKEN, and evicts expired APNs JWT on 403", async () => {
  const seenKeys: string[] = [];
  const seenAuthHeaders: string[] = [];
  let clock = 1_700_000_000_000;
  let callIndex = 0;
  const handler = createPushRelayHandler({
    fetch: async (_input, init) => {
      seenAuthHeaders.push(String((init?.headers as Record<string, string>)?.authorization ?? ""));
      assert.ok(
        init?.signal instanceof AbortSignal,
        "upstream fetch must pass AbortSignal.timeout",
      );
      callIndex += 1;
      if (callIndex === 1) {
        return new Response(JSON.stringify({ reason: "ExpiredProviderToken" }), { status: 403 });
      }
      return new Response("", { status: 200 });
    },
    now: () => clock,
  });

  // Fail closed when RELAY_AUTH_TOKEN is missing (503) or caller auth is missing/wrong (401)
  const unconfiguredRes = await handler.fetch(
    sendReq({}),
    baseEnv({ RELAY_AUTH_TOKEN: undefined }),
  );
  assert.equal(unconfiguredRes.status, 503);
  assert.deepEqual(await unconfiguredRes.json(), { status: "unconfigured" });

  const missingAuthRes = await handler.fetch(sendReq({}, null), baseEnv());
  assert.equal(missingAuthRes.status, 401);
  assert.deepEqual(await missingAuthRes.json(), { status: "unauthorized" });

  const wrongAuthRes = await handler.fetch(sendReq({}, "Bearer wrong-token"), baseEnv());
  assert.equal(wrongAuthRes.status, 401);

  // PER_IP runs before auth so unauthenticated floods cannot bypass rate limiting
  const ipLimitedUnauth = await handler.fetch(
    sendReq({}, null),
    baseEnv({ PER_IP: { limit: async () => ({ success: false }) } }),
  );
  assert.equal(ipLimitedUnauth.status, 429);

  // Leading/trailing whitespace in RELAY_AUTH_TOKEN is trimmed consistently with the host sender
  const paddedAuthRes = await handler.fetch(
    sendReq({ bad: true }, `Bearer ${TEST_RELAY_TOKEN}`),
    baseEnv({ RELAY_AUTH_TOKEN: `  ${TEST_RELAY_TOKEN}\n` }),
  );
  assert.equal(paddedAuthRes.status, 400);

  // Invalid UTF-8 bytes -> 400 invalid (not 500)
  const badUtf8 = new Request("https://push.example.test/v1/send", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      authorization: `Bearer ${TEST_RELAY_TOKEN}`,
    },
    body: new Uint8Array([0xff, 0xfe, 0xfd]),
  });
  const utf8Res = await handler.fetch(badUtf8, baseEnv());
  assert.equal(utf8Res.status, 400);

  const payload = {
    platform: "ios",
    environment: "production",
    token: "ABcd".repeat(16),
    kind: "test",
    thread: "t",
    pairing: "0123456789abcdef",
    sealed: Buffer.from("sealed-secret").toString("base64"),
  };
  const envWithLimit = baseEnv({
    PER_TOKEN: {
      limit: async ({ key }) => {
        seenKeys.push(key);
        return { success: true };
      },
    },
  });

  // First call gets 403 ExpiredProviderToken -> evicts cached JWT
  const r1 = await handler.fetch(sendReq(payload), envWithLimit);
  assert.equal(r1.status, 502);
  assert.equal(seenKeys[0], `ios:${"abcd".repeat(16)}`);

  // Advance clock by 1 second (well within 50m cache TTL): evicted token MUST be re-minted
  clock += 1_000;
  const r2 = await handler.fetch(sendReq(payload), envWithLimit);
  assert.equal(r2.status, 200);
  assert.notEqual(
    seenAuthHeaders[0],
    seenAuthHeaders[1],
    "APNs JWT was re-minted after 403 eviction",
  );
});
