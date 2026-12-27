// APNs ES256 JWT minting (WebCrypto, cached 50 minutes) and payload builders.

import type { RelaySendRequest } from "../../../main/services/push/push-relay-contract.js";
import { ALERT_TEMPLATES } from "./templates.js";

const JWT_TTL_MS = 50 * 60 * 1000;
export const APNS_MAX_PAYLOAD_BYTES = 4096;

function base64UrlEncode(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i]!);
  }
  return btoa(binary).replace(/\+/gu, "-").replace(/\//gu, "_").replace(/=+$/u, "");
}

function base64UrlJson(value: unknown): string {
  return base64UrlEncode(new TextEncoder().encode(JSON.stringify(value)));
}

function pemToDer(pem: string): Uint8Array {
  const cleaned = pem
    .replace(/-----BEGIN [^-]+-----/gu, "")
    .replace(/-----END [^-]+-----/gu, "")
    .replace(/\s+/gu, "");
  const binary = atob(cleaned);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

export type CachedTokenProvider = (() => Promise<string>) & { invalidate(): void };

export function createApnsJwtCache(
  keyP8: string,
  keyId: string,
  teamId: string,
  now: () => number,
): CachedTokenProvider {
  let cachedToken: string | undefined;
  let cachedAt = 0;
  let keyPromise: Promise<CryptoKey> | undefined;

  const loadKey = () => {
    if (!keyPromise) {
      const der = pemToDer(keyP8);
      keyPromise = crypto.subtle
        .importKey(
          "pkcs8",
          der.buffer as ArrayBuffer,
          { name: "ECDSA", namedCurve: "P-256" },
          false,
          ["sign"],
        )
        .catch((error) => {
          keyPromise = undefined;
          throw error;
        });
    }
    return keyPromise;
  };

  const get = async (): Promise<string> => {
    const current = now();
    if (cachedToken && current - cachedAt < JWT_TTL_MS) {
      return cachedToken;
    }
    const header = base64UrlJson({ alg: "ES256", kid: keyId });
    const claims = base64UrlJson({ iss: teamId, iat: Math.floor(current / 1000) });
    const signingInput = `${header}.${claims}`;
    const key = await loadKey();
    const signature = await crypto.subtle.sign(
      { name: "ECDSA", hash: "SHA-256" },
      key,
      new TextEncoder().encode(signingInput),
    );
    cachedToken = `${signingInput}.${base64UrlEncode(new Uint8Array(signature))}`;
    cachedAt = current;
    return cachedToken;
  };

  return Object.assign(get, {
    invalidate() {
      cachedToken = undefined;
      cachedAt = 0;
    },
  });
}

export function buildApnsAlertPayload(
  req: Extract<RelaySendRequest, { platform: "ios"; sealed: string }>,
): Record<string, unknown> {
  const template = ALERT_TEMPLATES[req.kind];
  return {
    aps: {
      alert: { title: template.title, body: template.body },
      "mutable-content": 1,
      "thread-id": req.thread,
      ...(req.category ? { category: req.category } : {}),
      ...(req.timeSensitive ? { "interruption-level": "time-sensitive" } : {}),
    },
    kind: req.kind,
    pairing: req.pairing,
    sealed: req.sealed,
  };
}

export function buildApnsLiveActivityPayload(
  req: Extract<RelaySendRequest, { kind: "live_activity" }>,
  nowMs: number,
): Record<string, unknown> {
  const alertTemplate = req.alertKind ? ALERT_TEMPLATES[req.alertKind] : undefined;
  return {
    aps: {
      event: req.event,
      timestamp: Math.floor(nowMs / 1000),
      "content-state": req.contentState,
      ...(req.staleDate !== undefined ? { "stale-date": req.staleDate } : {}),
      ...(req.dismissalDate !== undefined ? { "dismissal-date": req.dismissalDate } : {}),
      ...(alertTemplate ? { alert: { title: alertTemplate.title, body: alertTemplate.body } } : {}),
    },
  };
}

export function apnsHostFor(environment: "production" | "development"): string {
  return environment === "production"
    ? "https://api.push.apple.com"
    : "https://api.sandbox.push.apple.com";
}

export function buildApnsHeaders(
  req: Extract<RelaySendRequest, { platform: "ios" }>,
  topic: string,
  jwt: string,
): Record<string, string> {
  if (req.kind === "live_activity") {
    return {
      authorization: `bearer ${jwt}`,
      "content-type": "application/json",
      "apns-push-type": "liveactivity",
      "apns-topic": `${topic}.push-type.liveactivity`,
      "apns-priority": String(req.priority),
    };
  }
  return {
    authorization: `bearer ${jwt}`,
    "content-type": "application/json",
    "apns-push-type": "alert",
    "apns-topic": topic,
    "apns-priority": "10",
  };
}
