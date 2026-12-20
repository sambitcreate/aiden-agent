import { hasExactKeys, isRecord } from "../../shared/guards.js";
import {
  assertExactKeys,
  AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES,
  isCanonicalAidenIPv6,
  isCanonicalAidenDnsHost,
  AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES,
  AIDEN_REMOTE_BASE_PATH,
} from "./core.js";
import type { AidenRemoteNegotiableCapability, AidenRemoteCapability } from "./core.js";

const AIDEN_REMOTE_MAX_ENDPOINT_PORT = 65_535;

/**
 * Additive post-pairing capability negotiation. `accepts` may only name
 * members of `AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES`; the response returns the
 * device's complete updated grant list.
 */
export interface AidenRemoteDeviceCapabilitiesUpdateRequest {
  accepts: AidenRemoteNegotiableCapability[];
}

export interface AidenRemoteDeviceCapabilitiesUpdateResponse {
  capabilities: AidenRemoteCapability[];
}

export function parseAidenRemoteDeviceCapabilitiesUpdateRequest(
  value: unknown,
): AidenRemoteDeviceCapabilitiesUpdateRequest {
  if (!isRecord(value)) {
    throw new Error("Device capabilities update request must be an object.");
  }
  assertExactKeys(value, ["accepts"], "Device capabilities update request");
  const entries = value.accepts;
  if (
    !Array.isArray(entries) ||
    entries.length < 1 ||
    entries.length > AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES.length ||
    new Set(entries).size !== entries.length ||
    entries.some(
      (entry) =>
        typeof entry !== "string" ||
        !(AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(entry),
    )
  ) {
    throw new Error("Device capabilities update accepts must list known negotiable capabilities.");
  }
  return { accepts: entries as AidenRemoteNegotiableCapability[] };
}

function isCanonicalAidenPort(value: string): boolean {
  if (!/^[1-9][0-9]{0,4}$/u.test(value)) return false;
  const port = Number(value);
  return Number.isInteger(port) && port >= 1 && port <= AIDEN_REMOTE_MAX_ENDPOINT_PORT;
}

function isCanonicalAidenAuthority(value: string): boolean {
  // Keep the raw grammar ASCII-only. This rejects C0/DEL, all Unicode
  // whitespace and normalization-sensitive host spellings before either URL
  // implementation can decode or normalize them.
  for (const character of value) {
    const codePoint = character.codePointAt(0)!;
    if (codePoint > 0x7f || codePoint <= 0x20 || codePoint === 0x7f) return false;
  }

  let host: string;
  let rawPort: string | undefined;
  if (value.startsWith("[")) {
    const closingBracket = value.indexOf("]");
    if (
      closingBracket <= 1 ||
      value.indexOf("[", 1) >= 0 ||
      value.indexOf("]", closingBracket + 1) >= 0
    )
      return false;
    host = value.slice(1, closingBracket);
    const suffix = value.slice(closingBracket + 1);
    if (suffix) {
      if (!suffix.startsWith(":")) return false;
      rawPort = suffix.slice(1);
    }
    if (!isCanonicalAidenIPv6(host)) return false;
  } else {
    if (value.includes("[") || value.includes("]")) return false;
    const firstColon = value.indexOf(":");
    if (firstColon >= 0) {
      if (firstColon !== value.lastIndexOf(":")) return false;
      host = value.slice(0, firstColon);
      rawPort = value.slice(firstColon + 1);
    } else {
      host = value;
    }
    if (!isCanonicalAidenDnsHost(host)) return false;
  }

  return rawPort === undefined || isCanonicalAidenPort(rawPort);
}

function hasCanonicalRawEndpointSyntax(value: string): boolean {
  // WHATWG URL parsing removes raw and percent-encoded dot segments and
  // normalizes empty trailing query/fragment markers. Match the complete wire
  // syntax first so only one exact HTTPS endpoint spelling reaches URL parsing.
  const match = /^https:\/\/([^/?#]+)\/api\/aiden\/v1$/u.exec(value);
  if (!match) return false;

  const authority = match[1]!;
  return isCanonicalAidenAuthority(authority);
}

export function assertAidenRemoteEndpoint(value: string): void {
  if (Buffer.byteLength(value, "utf8") > AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES) {
    throw new Error(
      `Pairing endpoint exceeds ${AIDEN_REMOTE_MAX_ENDPOINT_UTF8_BYTES} UTF-8 bytes.`,
    );
  }
  if (!hasCanonicalRawEndpointSyntax(value)) {
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
  }
  let endpoint: URL;
  try {
    endpoint = new URL(value);
  } catch {
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
  }
  if (
    endpoint.protocol !== "https:" ||
    endpoint.username ||
    endpoint.password ||
    endpoint.search ||
    endpoint.hash ||
    endpoint.pathname !== AIDEN_REMOTE_BASE_PATH
  )
    throw new Error("Pairing endpoint must be the canonical HTTPS Aiden v1 URL.");
}

export interface AidenRemotePushPreferences {
  needsAnswer: boolean;
  responseReady: boolean;
  runFailed: boolean;
  botNeedsMe: boolean;
  scheduledTasks: boolean;
  showMessageText: boolean;
}

export interface AidenRemotePushRegistration {
  platform: "ios" | "android";
  token: string;
  apnsEnvironment?: "production" | "development";
  previewKey: string;
  preferences: AidenRemotePushPreferences;
}

export interface AidenRemoteLiveActivityToken {
  token: string;
}

const PUSH_IOS_HEX_TOKEN = /^[0-9a-fA-F]{32,512}$/u;
const PUSH_PREVIEW_KEY_BASE64 = /^[A-Za-z0-9+/]{43}=$/u;
const PUSH_PREFERENCE_KEYS = [
  "needsAnswer",
  "responseReady",
  "runFailed",
  "botNeedsMe",
  "scheduledTasks",
  "showMessageText",
] as const;

export function parseAidenRemotePushRegistration(value: unknown): AidenRemotePushRegistration {
  const record = isRecord(value) ? value : null;
  if (!record) throw new Error("Push registration must be a JSON object.");
  const platform = record.platform;
  if (platform !== "ios" && platform !== "android") {
    throw new Error("Push registration platform must be ios or android.");
  }
  const required =
    platform === "ios"
      ? (["platform", "token", "apnsEnvironment", "previewKey", "preferences"] as const)
      : (["platform", "token", "previewKey", "preferences"] as const);
  if (!hasExactKeys(record, required)) {
    throw new Error("Push registration has missing or unexpected fields.");
  }
  const token = record.token;
  if (typeof token !== "string" || token.length < 16 || token.length > 4096) {
    throw new Error("Push token must be a string between 16 and 4096 characters.");
  }
  if (platform === "ios" && !PUSH_IOS_HEX_TOKEN.test(token)) {
    throw new Error("iOS push token must be a hexadecimal string.");
  }
  let apnsEnvironment: "production" | "development" | undefined;
  if (platform === "ios") {
    if (record.apnsEnvironment !== "production" && record.apnsEnvironment !== "development") {
      throw new Error("iOS push registration requires apnsEnvironment production or development.");
    }
    apnsEnvironment = record.apnsEnvironment;
  }
  const previewKey = record.previewKey;
  if (typeof previewKey !== "string" || !PUSH_PREVIEW_KEY_BASE64.test(previewKey)) {
    throw new Error("Push previewKey must be base64 encoding of 32 bytes.");
  }
  if (Buffer.from(previewKey, "base64").byteLength !== 32) {
    throw new Error("Push previewKey must decode to exactly 32 bytes.");
  }
  const prefsRecord = isRecord(record.preferences) ? record.preferences : null;
  if (!prefsRecord || !hasExactKeys(prefsRecord, PUSH_PREFERENCE_KEYS)) {
    throw new Error("Push preferences must contain the exact boolean flags.");
  }
  for (const key of PUSH_PREFERENCE_KEYS) {
    if (typeof prefsRecord[key] !== "boolean") {
      throw new Error(`Push preference ${key} must be a boolean.`);
    }
  }
  return {
    platform,
    token,
    ...(apnsEnvironment !== undefined ? { apnsEnvironment } : {}),
    previewKey,
    preferences: {
      needsAnswer: prefsRecord.needsAnswer as boolean,
      responseReady: prefsRecord.responseReady as boolean,
      runFailed: prefsRecord.runFailed as boolean,
      botNeedsMe: prefsRecord.botNeedsMe as boolean,
      scheduledTasks: prefsRecord.scheduledTasks as boolean,
      showMessageText: prefsRecord.showMessageText as boolean,
    },
  };
}

export function parseAidenRemoteLiveActivityToken(value: unknown): AidenRemoteLiveActivityToken {
  const record = isRecord(value) ? value : null;
  if (!record || !hasExactKeys(record, ["token"])) {
    throw new Error("Live Activity token payload must contain only token.");
  }
  if (typeof record.token !== "string" || !PUSH_IOS_HEX_TOKEN.test(record.token)) {
    throw new Error("Live Activity token must be a hexadecimal string.");
  }
  return { token: record.token };
}
