// End-to-end sealing for mobile push notification previews.
//
// Format shared byte-for-byte with iOS (`AidenRemoteContract.swift`) and Android
// (`AidenPushSeal.kt`):
// - Key: 32-byte random symmetric key generated on the phone.
// - Pairing tag: lowercase hex of the first 8 bytes of SHA-256(key) (16 chars).
// - Cipher: AES-256-GCM with a fresh 12-byte nonce.
// - AAD: UTF-8 `"aiden-push-v1|<kind>|<pairingTag>"`.
// - Wire: `base64(nonce || ciphertext || tag)`.
// - Plaintext: UTF-8 JSON of at most 2048 bytes.

import { createCipheriv, createDecipheriv, createHash, randomBytes } from "node:crypto";
import { PUSH_RELAY_MAX_SEALED_CHARS, type PushKind } from "./push-relay-contract.js";

export const PUSH_SEAL_KEY_BYTES = 32;
export const PUSH_SEAL_NONCE_BYTES = 12;
export const PUSH_SEAL_TAG_BYTES = 16;
export const PUSH_SEAL_MAX_PLAINTEXT_BYTES = 2048;

export interface PushPreview {
  title: string;
  body: string;
  deepLink: string;
  category?: string;
  userInfo?: Record<string, string>;
}

function assertKey(key: Uint8Array): void {
  if (key.byteLength !== PUSH_SEAL_KEY_BYTES) {
    throw new Error(`Push preview key must be ${PUSH_SEAL_KEY_BYTES} bytes.`);
  }
}

export function pushPairingTag(key: Uint8Array): string {
  assertKey(key);
  return createHash("sha256").update(key).digest().subarray(0, 8).toString("hex");
}

function sealAad(kind: PushKind, pairingTag: string): Buffer {
  return Buffer.from(`aiden-push-v1|${kind}|${pairingTag}`, "utf8");
}

export function sealPushPreview(
  key: Uint8Array,
  kind: PushKind,
  preview: PushPreview,
  nonce?: Uint8Array,
): string {
  assertKey(key);
  const iv = nonce ?? randomBytes(PUSH_SEAL_NONCE_BYTES);
  if (iv.byteLength !== PUSH_SEAL_NONCE_BYTES) {
    throw new Error(`Push seal nonce must be ${PUSH_SEAL_NONCE_BYTES} bytes.`);
  }
  const plaintext = Buffer.from(JSON.stringify(preview), "utf8");
  if (plaintext.byteLength > PUSH_SEAL_MAX_PLAINTEXT_BYTES) {
    throw new Error(`Push preview plaintext exceeds ${PUSH_SEAL_MAX_PLAINTEXT_BYTES} bytes.`);
  }
  const pairing = pushPairingTag(key);
  const cipher = createCipheriv("aes-256-gcm", key, iv);
  cipher.setAAD(sealAad(kind, pairing));
  const encrypted = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  const tag = cipher.getAuthTag();
  return Buffer.concat([iv, encrypted, tag]).toString("base64");
}

function isValidPreview(value: unknown): value is PushPreview {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  if (
    typeof record.title !== "string" ||
    typeof record.body !== "string" ||
    typeof record.deepLink !== "string"
  ) {
    return false;
  }
  if (record.category !== undefined && typeof record.category !== "string") return false;
  if (record.userInfo !== undefined) {
    if (!record.userInfo || typeof record.userInfo !== "object" || Array.isArray(record.userInfo)) {
      return false;
    }
    for (const entry of Object.values(record.userInfo as Record<string, unknown>)) {
      if (typeof entry !== "string") return false;
    }
  }
  return true;
}

export function openPushPreview(
  key: Uint8Array,
  kind: PushKind,
  sealed: string,
): PushPreview | null {
  if (key.byteLength !== PUSH_SEAL_KEY_BYTES) return null;
  if (
    typeof sealed !== "string" ||
    sealed.length === 0 ||
    sealed.length > PUSH_RELAY_MAX_SEALED_CHARS ||
    !/^[A-Za-z0-9+/]+={0,2}$/u.test(sealed) ||
    sealed.length % 4 !== 0
  ) {
    return null;
  }
  try {
    const raw = Buffer.from(sealed, "base64");
    if (raw.byteLength < PUSH_SEAL_NONCE_BYTES + PUSH_SEAL_TAG_BYTES) return null;
    const iv = raw.subarray(0, PUSH_SEAL_NONCE_BYTES);
    const tag = raw.subarray(raw.byteLength - PUSH_SEAL_TAG_BYTES);
    const ciphertext = raw.subarray(PUSH_SEAL_NONCE_BYTES, raw.byteLength - PUSH_SEAL_TAG_BYTES);
    const pairing = pushPairingTag(key);
    const decipher = createDecipheriv("aes-256-gcm", key, iv);
    decipher.setAAD(sealAad(kind, pairing));
    decipher.setAuthTag(tag);
    const decrypted = Buffer.concat([decipher.update(ciphertext), decipher.final()]);
    if (decrypted.byteLength > PUSH_SEAL_MAX_PLAINTEXT_BYTES) return null;
    const parsed: unknown = JSON.parse(decrypted.toString("utf8"));
    return isValidPreview(parsed) ? parsed : null;
  } catch {
    return null;
  }
}
