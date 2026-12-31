import assert from "node:assert/strict";
import test from "node:test";
import { parseRelaySendRequest } from "./request.js";

const VALID_IOS_TOKEN = "a".repeat(64);
const VALID_PAIRING = "0123456789abcdef";
const VALID_SEALED = Buffer.from("hello-world-sealed-bytes-1234").toString("base64");

test("accepts valid iOS alert, iOS live_activity, and Android alert payloads", () => {
  const iosAlert = parseRelaySendRequest({
    platform: "ios",
    environment: "production",
    token: VALID_IOS_TOKEN,
    kind: "approval",
    thread: "chat-1",
    pairing: VALID_PAIRING,
    sealed: VALID_SEALED,
    category: "aiden.run.approval",
    timeSensitive: true,
  });
  assert.ok(iosAlert && iosAlert.platform === "ios" && iosAlert.kind === "approval");

  const iosLive = parseRelaySendRequest({
    platform: "ios",
    environment: "development",
    token: VALID_IOS_TOKEN,
    kind: "live_activity",
    event: "update",
    contentState: { v: 1, status: "needs_approval" },
    staleDate: 1795328000,
    priority: 10,
  });
  assert.ok(iosLive && iosLive.kind === "live_activity");

  const androidAlert = parseRelaySendRequest({
    platform: "android",
    token: "fcm-token-abc_123:XYZ",
    kind: "scheduled_run",
    thread: "bot-1",
    pairing: VALID_PAIRING,
    sealed: VALID_SEALED,
    highPriority: false,
  });
  assert.ok(androidAlert && androidAlert.platform === "android");
});

test("rejects unknown kinds, unknown keys, oversize sealed, bad environment, and bad tokens", () => {
  assert.equal(
    parseRelaySendRequest({
      platform: "ios",
      environment: "production",
      token: VALID_IOS_TOKEN,
      kind: "unknown_kind",
      thread: "t",
      pairing: VALID_PAIRING,
      sealed: VALID_SEALED,
    }),
    null,
  );
  assert.equal(
    parseRelaySendRequest({
      platform: "ios",
      environment: "production",
      token: VALID_IOS_TOKEN,
      kind: "approval",
      thread: "t",
      pairing: VALID_PAIRING,
      sealed: VALID_SEALED,
      extra: "nope",
    }),
    null,
  );
  assert.equal(
    parseRelaySendRequest({
      platform: "ios",
      environment: "staging",
      token: VALID_IOS_TOKEN,
      kind: "approval",
      thread: "t",
      pairing: VALID_PAIRING,
      sealed: VALID_SEALED,
    }),
    null,
  );
  assert.equal(
    parseRelaySendRequest({
      platform: "ios",
      environment: "production",
      token: "not-hex-token!!!",
      kind: "approval",
      thread: "t",
      pairing: VALID_PAIRING,
      sealed: VALID_SEALED,
    }),
    null,
  );
  assert.equal(
    parseRelaySendRequest({
      platform: "android",
      token: "x".repeat(4097),
      kind: "approval",
      thread: "t",
      pairing: VALID_PAIRING,
      sealed: VALID_SEALED,
      highPriority: true,
    }),
    null,
  );
  assert.equal(
    parseRelaySendRequest({
      platform: "android",
      token: "valid-token",
      kind: "approval",
      thread: "t",
      pairing: VALID_PAIRING,
      sealed: "A".repeat(4100),
      highPriority: true,
    }),
    null,
  );
  // Live Activity updates must never carry private run/approval/question identifiers.
  for (const forbidden of [{ run_id: "run-1" }, { approval_id: "ap-1" }, { question_id: "q-1" }]) {
    assert.equal(
      parseRelaySendRequest({
        platform: "ios",
        environment: "production",
        token: VALID_IOS_TOKEN,
        kind: "live_activity",
        event: "update",
        contentState: { v: 1, status: "needs_approval", ...forbidden },
        priority: 10,
      }),
      null,
    );
  }
});
