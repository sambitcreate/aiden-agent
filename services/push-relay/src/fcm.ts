// FCM HTTP v1 OAuth2 access-token cache (RS256 via WebCrypto) and data-only message builder.

import type { RelaySendRequest } from "../../../main/services/push/push-relay-contract.js";

const OAUTH_TTL_MS = 50 * 60 * 1000;
const OAUTH_TOKEN_URL = "https://oauth2.googleapis.com/token";
const FCM_SCOPE = "https://www.googleapis.com/auth/firebase.messaging";

export interface FcmServiceAccount {
  project_id: string;
  client_email: string;
  private_key: string;
}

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

export function buildFcmMessage(
  req: Extract<RelaySendRequest, { platform: "android" }>,
): Record<string, unknown> {
  // Data-only message (no `notification` block) so Android always invokes
  // AidenFirebaseMessagingService to decrypt `sealed` on device.
  return {
    message: {
      token: req.token,
      data: {
        kind: req.kind,
        thread: req.thread,
        pairing: req.pairing,
        sealed: req.sealed,
      },
      android: {
        priority: req.highPriority ? "HIGH" : "NORMAL",
      },
    },
  };
}

export function parseFcmServiceAccount(raw: string): FcmServiceAccount {
  const parsed = JSON.parse(raw) as Partial<FcmServiceAccount>;
  if (
    !parsed ||
    typeof parsed.project_id !== "string" ||
    typeof parsed.client_email !== "string" ||
    typeof parsed.private_key !== "string" ||
    !parsed.project_id ||
    !parsed.client_email ||
    !parsed.private_key
  ) {
    throw new Error("Invalid FCM service account configuration.");
  }
  return {
    project_id: parsed.project_id,
    client_email: parsed.client_email,
    private_key: parsed.private_key,
  };
}

const OAUTH_TIMEOUT_MS = 10_000;

export type CachedFcmTokenProvider = (() => Promise<string>) & { invalidate(): void };

export function createFcmAccessTokenCache(
  account: FcmServiceAccount,
  fetchFn: typeof fetch,
  now: () => number,
): CachedFcmTokenProvider {
  let cachedToken: string | undefined;
  let cachedAt = 0;
  let keyPromise: Promise<CryptoKey> | undefined;

  const loadKey = () => {
    if (!keyPromise) {
      const der = pemToDer(account.private_key);
      keyPromise = crypto.subtle
        .importKey(
          "pkcs8",
          der.buffer as ArrayBuffer,
          { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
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

  // Never share an in-flight fetch Promise across requests: Cloudflare workerd
  // forbids awaiting an I/O object created by a different request context.
  const get = async (): Promise<string> => {
    const current = now();
    if (cachedToken && current - cachedAt < OAUTH_TTL_MS) {
      return cachedToken;
    }
    const iat = Math.floor(current / 1000);
    const header = base64UrlJson({ alg: "RS256", typ: "JWT" });
    const claims = base64UrlJson({
      iss: account.client_email,
      scope: FCM_SCOPE,
      aud: OAUTH_TOKEN_URL,
      iat,
      exp: iat + 3600,
    });
    const signingInput = `${header}.${claims}`;
    const key = await loadKey();
    const signature = await crypto.subtle.sign(
      { name: "RSASSA-PKCS1-v1_5" },
      key,
      new TextEncoder().encode(signingInput),
    );
    const assertion = `${signingInput}.${base64UrlEncode(new Uint8Array(signature))}`;
    const response = await fetchFn(OAUTH_TOKEN_URL, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: `grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=${encodeURIComponent(assertion)}`,
      signal: AbortSignal.timeout(OAUTH_TIMEOUT_MS),
    });
    if (!response.ok) {
      throw new Error("FCM token exchange failed.");
    }
    const json = (await response.json()) as { access_token?: unknown };
    if (typeof json.access_token !== "string" || !json.access_token) {
      throw new Error("FCM token response missing access_token.");
    }
    cachedToken = json.access_token;
    cachedAt = now();
    return cachedToken;
  };

  return Object.assign(get, {
    invalidate() {
      cachedToken = undefined;
      cachedAt = 0;
    },
  });
}
