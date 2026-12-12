import assert from "node:assert/strict";
import test from "node:test";
import { buildFcmMessage } from "./fcm.js";

test("builds a data-only high-priority FCM message without a notification block", () => {
  const msg = buildFcmMessage({
    platform: "android",
    token: "fcm-device-token",
    kind: "approval",
    thread: "chat-1",
    pairing: "0123456789abcdef",
    sealed: "c2VhbGVk",
    highPriority: true,
  });
  assert.deepEqual(msg, {
    message: {
      token: "fcm-device-token",
      data: {
        kind: "approval",
        thread: "chat-1",
        pairing: "0123456789abcdef",
        sealed: "c2VhbGVk",
      },
      android: {
        priority: "HIGH",
      },
    },
  });
  assert.equal("notification" in (msg.message as Record<string, unknown>), false);
});
