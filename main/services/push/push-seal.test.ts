import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { randomBytes } from "node:crypto";
import {
  PUSH_SEAL_MAX_PLAINTEXT_BYTES,
  openPushPreview,
  pushPairingTag,
  sealPushPreview,
  type PushPreview,
} from "./push-seal.js";
import type { PushKind } from "./push-relay-contract.js";

const FIXTURE_PATH = path.resolve(
  import.meta.dirname,
  "../../../protocol/aiden-remote/v1/fixtures/push-seal.json",
);

interface PushSealFixture {
  version: number;
  keyBase64: string;
  nonceBase64: string;
  kind: PushKind;
  pairingTag: string;
  preview: PushPreview;
  expectedSealed: string;
}

const fixture = JSON.parse(readFileSync(FIXTURE_PATH, "utf8")) as PushSealFixture;

test("seals the committed vector byte for byte", () => {
  const key = Buffer.from(fixture.keyBase64, "base64");
  const nonce = Buffer.from(fixture.nonceBase64, "base64");
  assert.equal(pushPairingTag(key), fixture.pairingTag);
  const sealed = sealPushPreview(key, fixture.kind, fixture.preview, nonce);
  assert.equal(sealed, fixture.expectedSealed);
  assert.deepEqual(openPushPreview(key, fixture.kind, sealed), fixture.preview);
});

test("round-trips with a fresh random key and nonce", () => {
  const key = randomBytes(32);
  const preview: PushPreview = {
    title: "Morning Brief",
    body: "2 urgent emails and 1 calendar conflict.",
    deepLink: "aiden-otg://bot/bot-cos/chat?instance=mac-1",
    userInfo: { botID: "bot-cos" },
  };
  const sealed = sealPushPreview(key, "scheduled_run", preview);
  assert.deepEqual(openPushPreview(key, "scheduled_run", sealed), preview);
});

test("returns null for a different kind, key, or tampered byte", () => {
  const key = Buffer.from(fixture.keyBase64, "base64");
  const otherKey = Buffer.from(key);
  otherKey[0]! ^= 0x01;

  assert.equal(openPushPreview(key, "question", fixture.expectedSealed), null);
  assert.equal(openPushPreview(otherKey, fixture.kind, fixture.expectedSealed), null);

  const bytes = Buffer.from(fixture.expectedSealed, "base64");
  bytes[bytes.length - 1]! ^= 0xff;
  assert.equal(openPushPreview(key, fixture.kind, bytes.toString("base64")), null);
  assert.equal(openPushPreview(key, fixture.kind, "not-valid-base64!!!"), null);
  assert.equal(openPushPreview(Buffer.alloc(16), fixture.kind, fixture.expectedSealed), null);
});

test("refuses plaintext over 2048 bytes", () => {
  const key = randomBytes(32);
  assert.throws(
    () =>
      sealPushPreview(key, "completed", {
        title: "Aiden",
        body: "x".repeat(PUSH_SEAL_MAX_PLAINTEXT_BYTES),
        deepLink: "aiden-otg://chat/1",
      }),
    /exceeds 2048 bytes/u,
  );
});

test("pairing tag is 16 lowercase hex chars", () => {
  const tag = pushPairingTag(randomBytes(32));
  assert.match(tag, /^[0-9a-f]{16}$/u);
});
