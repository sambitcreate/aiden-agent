// Stateless push relay Cloudflare Worker.
// Accepts only POST /v1/send, validates strictly, applies fixed templates, and
// forwards to APNs or FCM without storing or logging request data.

import { PUSH_RELAY_MAX_BODY_BYTES } from "../../../main/services/push/push-relay-contract.js";
import {
  APNS_MAX_PAYLOAD_BYTES,
  apnsHostFor,
  buildApnsAlertPayload,
  buildApnsHeaders,
  buildApnsLiveActivityPayload,
  createApnsJwtCache,
  type CachedTokenProvider,
} from "./apns.js";
import {
  buildFcmMessage,
  createFcmAccessTokenCache,
  parseFcmServiceAccount,
  type CachedFcmTokenProvider,
} from "./fcm.js";
import { parseRelaySendRequest } from "./request.js";

const UPSTREAM_TIMEOUT_MS = 10_000;

export interface RateLimiterBinding {
  limit(input: { key: string }): Promise<{ success: boolean }>;
}

export interface PushRelayEnv {
  APNS_KEY_P8?: string;
  APNS_KEY_ID?: string;
  APNS_TEAM_ID?: string;
  APNS_TOPIC?: string;
  FCM_SERVICE_ACCOUNT_JSON?: string;
  /** Shared host sender bearer token required on every `POST /v1/send` request (fail-closed). */
  RELAY_AUTH_TOKEN?: string;
  PER_TOKEN?: RateLimiterBinding;
  PER_IP?: RateLimiterBinding;
}

export interface PushRelayHandlerDeps {
  fetch?: typeof fetch;
  now?: () => number;
}

function jsonResponse(status: number, body: { status: string }): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
    },
  });
}

async function readBoundedBody(request: Request, maxBytes: number): Promise<string | null> {
  const declared = request.headers.get("content-length");
  if (declared !== null) {
    const parsed = Number(declared);
    if (!Number.isFinite(parsed) || parsed < 0 || parsed > maxBytes) return null;
  }
  const reader = request.body?.getReader();
  if (!reader) return "";
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel().catch(() => undefined);
        return null;
      }
      chunks.push(value);
    }
  } catch {
    return null;
  }
  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(combined);
  } catch {
    return null;
  }
}

function timingSafeStringEqual(a: string, b: string): boolean {
  const enc = new TextEncoder();
  const ab = enc.encode(a);
  const bb = enc.encode(b);
  const maxLen = Math.max(ab.byteLength, bb.byteLength);
  let diff = ab.byteLength ^ bb.byteLength;
  for (let i = 0; i < maxLen; i += 1) {
    diff |= (ab[i] ?? 0) ^ (bb[i] ?? 0);
  }
  return diff === 0;
}

function apnsShouldInvalidateToken(status: number, responseBody: string): boolean {
  if (status !== 403) return false;
  try {
    const parsed = JSON.parse(responseBody) as { reason?: unknown };
    return parsed.reason === "ExpiredProviderToken" || parsed.reason === "InvalidProviderToken";
  } catch {
    return true;
  }
}

function apnsIsGone(status: number, responseBody: string): boolean {
  if (status === 410) return true;
  if (status === 400) {
    try {
      const parsed = JSON.parse(responseBody) as { reason?: unknown };
      return parsed.reason === "BadDeviceToken" || parsed.reason === "Unregistered";
    } catch {
      return false;
    }
  }
  return false;
}

function fcmIsGone(status: number, responseBody: string): boolean {
  if (status !== 404 && status !== 400) return false;
  try {
    const parsed = JSON.parse(responseBody) as {
      error?: { status?: unknown; details?: Array<{ errorCode?: unknown }> };
    };
    if (parsed.error?.status === "UNREGISTERED") return true;
    return Boolean(parsed.error?.details?.some((detail) => detail.errorCode === "UNREGISTERED"));
  } catch {
    return false;
  }
}

export function createPushRelayHandler(deps: PushRelayHandlerDeps = {}) {
  const fetchFn = deps.fetch ?? fetch;
  const now = deps.now ?? Date.now;
  let apnsJwtCache: { key: string; get: CachedTokenProvider } | undefined;
  let fcmTokenCache: { key: string; projectId: string; get: CachedFcmTokenProvider } | undefined;

  return {
    async fetch(request: Request, env: PushRelayEnv): Promise<Response> {
      const url = new URL(request.url);
      if (request.method !== "POST" || url.pathname !== "/v1/send") {
        return jsonResponse(404, { status: "not_found" });
      }
      const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
      if (env.PER_IP) {
        const ipLimit = await env.PER_IP.limit({ key: ip });
        if (!ipLimit.success) return jsonResponse(429, { status: "slow_down" });
      }
      const expectedToken = env.RELAY_AUTH_TOKEN?.trim() ?? "";
      if (!expectedToken) {
        return jsonResponse(503, { status: "unconfigured" });
      }
      const auth = request.headers.get("authorization") ?? "";
      const expected = `Bearer ${expectedToken}`;
      if (!timingSafeStringEqual(auth, expected)) {
        return jsonResponse(401, { status: "unauthorized" });
      }
      const contentType = request.headers.get("content-type") ?? "";
      if (!contentType.toLowerCase().startsWith("application/json")) {
        return jsonResponse(400, { status: "invalid" });
      }

      const rawText = await readBoundedBody(request, PUSH_RELAY_MAX_BODY_BYTES);
      if (rawText === null) return jsonResponse(400, { status: "invalid" });

      let parsedBody: unknown;
      try {
        parsedBody = JSON.parse(rawText);
      } catch {
        return jsonResponse(400, { status: "invalid" });
      }

      const req = parseRelaySendRequest(parsedBody);
      if (!req) return jsonResponse(400, { status: "invalid" });

      if (env.PER_TOKEN) {
        const normalizedToken = req.platform === "ios" ? req.token.toLowerCase() : req.token;
        const tokenLimit = await env.PER_TOKEN.limit({
          key: `${req.platform}:${normalizedToken}`,
        });
        if (!tokenLimit.success) return jsonResponse(429, { status: "slow_down" });
      }

      try {
        if (req.platform === "ios") {
          if (!env.APNS_KEY_P8 || !env.APNS_KEY_ID || !env.APNS_TEAM_ID || !env.APNS_TOPIC) {
            return jsonResponse(502, { status: "upstream" });
          }
          const payloadObj =
            req.kind === "live_activity"
              ? buildApnsLiveActivityPayload(req, now())
              : buildApnsAlertPayload(req);
          const payloadJson = JSON.stringify(payloadObj);
          if (new TextEncoder().encode(payloadJson).byteLength > APNS_MAX_PAYLOAD_BYTES) {
            return jsonResponse(400, { status: "invalid" });
          }
          const cacheKey = `${env.APNS_KEY_ID}\0${env.APNS_TEAM_ID}\0${env.APNS_KEY_P8}`;
          if (!apnsJwtCache || apnsJwtCache.key !== cacheKey) {
            apnsJwtCache = {
              key: cacheKey,
              get: createApnsJwtCache(env.APNS_KEY_P8, env.APNS_KEY_ID, env.APNS_TEAM_ID, now),
            };
          }
          const jwt = await apnsJwtCache.get();
          const upstream = await fetchFn(
            `${apnsHostFor(req.environment)}/3/device/${encodeURIComponent(req.token)}`,
            {
              method: "POST",
              headers: buildApnsHeaders(req, env.APNS_TOPIC, jwt),
              body: payloadJson,
              signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS),
            },
          );
          if (upstream.ok) return jsonResponse(200, { status: "sent" });
          const text = await upstream.text().catch(() => "");
          if (apnsShouldInvalidateToken(upstream.status, text)) {
            apnsJwtCache.get.invalidate();
          }
          if (apnsIsGone(upstream.status, text)) return jsonResponse(410, { status: "gone" });
          return jsonResponse(502, { status: "upstream" });
        }

        if (!env.FCM_SERVICE_ACCOUNT_JSON) {
          return jsonResponse(502, { status: "upstream" });
        }
        const fcmMessage = buildFcmMessage(req);
        const fcmDataBytes = new TextEncoder().encode(
          JSON.stringify((fcmMessage.message as { data: unknown }).data),
        ).byteLength;
        if (fcmDataBytes > APNS_MAX_PAYLOAD_BYTES) {
          return jsonResponse(400, { status: "invalid" });
        }
        const fcmCacheKey = env.FCM_SERVICE_ACCOUNT_JSON;
        if (!fcmTokenCache || fcmTokenCache.key !== fcmCacheKey) {
          const account = parseFcmServiceAccount(env.FCM_SERVICE_ACCOUNT_JSON);
          fcmTokenCache = {
            key: fcmCacheKey,
            projectId: account.project_id,
            get: createFcmAccessTokenCache(account, fetchFn, now),
          };
        }
        const accessToken = await fcmTokenCache.get();
        const upstream = await fetchFn(
          `https://fcm.googleapis.com/v1/projects/${encodeURIComponent(fcmTokenCache.projectId)}/messages:send`,
          {
            method: "POST",
            headers: {
              authorization: `Bearer ${accessToken}`,
              "content-type": "application/json",
            },
            body: JSON.stringify(fcmMessage),
            signal: AbortSignal.timeout(UPSTREAM_TIMEOUT_MS),
          },
        );
        if (upstream.ok) return jsonResponse(200, { status: "sent" });
        const text = await upstream.text().catch(() => "");
        if (upstream.status === 401) {
          fcmTokenCache.get.invalidate();
        }
        if (fcmIsGone(upstream.status, text)) return jsonResponse(410, { status: "gone" });
        return jsonResponse(502, { status: "upstream" });
      } catch {
        return jsonResponse(502, { status: "upstream" });
      }
    },
  };
}

export default createPushRelayHandler();
