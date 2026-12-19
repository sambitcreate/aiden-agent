import { isRecord } from "../../shared/guards.js";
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
