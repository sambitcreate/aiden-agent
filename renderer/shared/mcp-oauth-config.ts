import { validateMcpExposureFields } from "./mcp-exposure.js";

/** Supported loopback hostnames for MCP OAuth redirects (RFC 8252). */
export type McpOAuthLoopbackHost = "127.0.0.1" | "localhost";

/** Fixed loopback port every MCP OAuth sign-in redirects to (RFC 8252). */
export const MCP_OAUTH_LOOPBACK_PORT = 41390;

/** Build the MCP OAuth loopback redirect URI for a loopback host and port. */
export function mcpOAuthLoopbackRedirectUri(
  host: McpOAuthLoopbackHost = "127.0.0.1",
  port: number = MCP_OAUTH_LOOPBACK_PORT,
): string {
  return `http://${host}:${port}/callback`;
}

/** The redirect URI Aiden registers by default, and the one to register for a pre-registered client. */
export const MCP_OAUTH_REDIRECT_URI = mcpOAuthLoopbackRedirectUri("127.0.0.1");

/** Alternate `localhost` loopback redirect URI for dynamic-registration servers that reject `127.0.0.1`. */
export const MCP_OAUTH_LOCALHOST_REDIRECT_URI = mcpOAuthLoopbackRedirectUri("localhost");

/** Rewrite the hostname of a loopback redirect URI while preserving its bound port and path. */
export function mcpOAuthRedirectUriWithHost(
  redirectUri: string,
  host: McpOAuthLoopbackHost,
): string {
  const url = new URL(redirectUri);
  url.hostname = host;
  return url.href;
}

const LOOPBACK_SERVICE_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);

export function isMcpLoopbackHost(hostname: string): boolean {
  return LOOPBACK_SERVICE_HOSTS.has(hostname);
}

export function isMcpLoopbackServiceUrl(serviceUrl: string | URL | undefined): boolean {
  if (!serviceUrl) return false;
  let url: URL;
  try {
    url = serviceUrl instanceof URL ? new URL(serviceUrl.href) : new URL(serviceUrl);
  } catch {
    return false;
  }
  return (
    (url.protocol === "http:" || url.protocol === "https:") &&
    !url.username &&
    !url.password &&
    isMcpLoopbackHost(url.hostname)
  );
}

function ipv4Octets(host: string): [number, number, number, number] | undefined {
  const match = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/u.exec(host);
  if (!match) return undefined;
  const octets = match.slice(1).map(Number) as [number, number, number, number];
  return octets.every((part) => part >= 0 && part <= 255) ? octets : undefined;
}

function isDisallowedRemoteIpv4([a, b]: [number, number, number, number]): boolean {
  return a === 127 || a === 0 || (a === 169 && b === 254) || a >= 224;
}

export function parseMcpIpv6Groups(
  address: string,
): [number, number, number, number, number, number, number, number] | undefined {
  let text = address.toLowerCase();
  const lastColon = text.lastIndexOf(":");
  if (lastColon !== -1 && text.slice(lastColon + 1).includes(".")) {
    const octets = ipv4Octets(text.slice(lastColon + 1));
    if (!octets) return undefined;
    const high = ((octets[0] << 8) | octets[1]).toString(16);
    const low = ((octets[2] << 8) | octets[3]).toString(16);
    text = `${text.slice(0, lastColon + 1)}${high}:${low}`;
  }
  const halves = text.split("::");
  if (halves.length > 2) return undefined;
  const parseSegment = (segment: string): number[] | undefined => {
    if (!segment) return [];
    const parts = segment.split(":");
    const values: number[] = [];
    for (const part of parts) {
      if (!/^[0-9a-f]{1,4}$/u.test(part)) return undefined;
      values.push(Number.parseInt(part, 16));
    }
    return values;
  };
  if (halves.length === 1) {
    const groups = parseSegment(halves[0]!);
    return groups && groups.length === 8
      ? (groups as [number, number, number, number, number, number, number, number])
      : undefined;
  }
  const left = parseSegment(halves[0]!);
  const right = parseSegment(halves[1]!);
  if (!left || !right) return undefined;
  const missing = 8 - (left.length + right.length);
  if (missing < 1) return undefined;
  return [...left, ...Array<number>(missing).fill(0), ...right] as [
    number,
    number,
    number,
    number,
    number,
    number,
    number,
    number,
  ];
}

/**
 * Decode embedded IPv4 addresses only for IPv6 forms with an unambiguous
 * final-32-bit layout: IPv4-mapped (`::ffff:0:0/96`), IPv4-compatible
 * (`::/96` excluding `::` and `::1`), and the well-known NAT64 prefix
 * (`64:ff9b::/96`, RFC 6052). RFC 8215 local-use `64:ff9b:1::/48` allows
 * variable prefix lengths and EAM mappings, so callers treat it conservatively.
 */
export function embeddedMcpIpv4Address(address: string): string | undefined {
  const groups = parseMcpIpv6Groups(address);
  if (!groups) return undefined;
  const [g0, g1, g2, g3, g4, g5, high, low] = groups;
  const isIpv4Compatible =
    g0 === 0 &&
    g1 === 0 &&
    g2 === 0 &&
    g3 === 0 &&
    g4 === 0 &&
    g5 === 0 &&
    !(high === 0 && (low === 0 || low === 1));
  const isIpv4Mapped = g0 === 0 && g1 === 0 && g2 === 0 && g3 === 0 && g4 === 0 && g5 === 0xffff;
  const isNat64WellKnown =
    g0 === 0x0064 && g1 === 0xff9b && g2 === 0 && g3 === 0 && g4 === 0 && g5 === 0;
  if (!isIpv4Compatible && !isIpv4Mapped && !isNat64WellKnown) return undefined;
  return `${high >> 8}.${high & 255}.${low >> 8}.${low & 255}`;
}

function isDisallowedRemoteOAuthHost(hostname: string): boolean {
  if (hostname.startsWith("[") && hostname.endsWith("]")) {
    const bare = hostname.slice(1, -1).toLowerCase();
    if (bare.includes("%")) return true;
    const embedded = embeddedMcpIpv4Address(bare);
    if (embedded !== undefined) {
      const octets = ipv4Octets(embedded);
      return octets ? isDisallowedRemoteIpv4(octets) : true;
    }
    const groups = parseMcpIpv6Groups(bare);
    if (!groups) return true;
    const [g0, g1, g2, g3, g4, g5, g6, g7] = groups;
    if (
      g0 === 0 &&
      g1 === 0 &&
      g2 === 0 &&
      g3 === 0 &&
      g4 === 0 &&
      g5 === 0 &&
      g6 === 0 &&
      (g7 === 0 || g7 === 1)
    )
      return true;
    if (g0 === 0 && g1 === 0 && g2 === 0 && g3 === 0 && g4 === 0xffff && g5 === 0) return true;
    if (g0 === 0x0064 && g1 === 0xff9b && g2 === 0x0001) return true;
    if (g0 === 0x0100 && g1 === 0 && g2 === 0 && g3 === 0) return true;
    if (g0 === 0x2001 && g1 === 0) return true;
    if (g0 === 0x2002) return true;
    return (g0 & 0xffc0) === 0xfe80 || (g0 & 0xff00) === 0xff00;
  }
  const normalized = hostname.replace(/\.+$/u, "").toLowerCase();
  if (!normalized || normalized === "localhost" || normalized.endsWith(".localhost")) return true;
  const octets = ipv4Octets(normalized);
  return octets ? isDisallowedRemoteIpv4(octets) : false;
}

function parseCheckedOAuthUrl(
  value: unknown,
  options: { allowLoopback: boolean; label: string },
): string {
  if (
    typeof value !== "string" ||
    !value ||
    value.length > 2048 ||
    value.trim() !== value ||
    [...value].some((char) => char.charCodeAt(0) <= 32 || char.charCodeAt(0) === 127)
  ) {
    throw new Error(`${options.label} must be a URL of at most 2,048 characters.`);
  }
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw new Error(`${options.label} is invalid.`);
  }
  if (url.username || url.password || url.hash) {
    throw new Error(
      `${options.label} requires HTTPS${options.allowLoopback ? " (or HTTP on loopback)" : ""}, without credentials or a fragment.`,
    );
  }
  if (options.allowLoopback) {
    if (
      url.protocol !== "https:" &&
      !(url.protocol === "http:" && isMcpLoopbackHost(url.hostname))
    ) {
      throw new Error(
        `${options.label} requires HTTPS (or HTTP on loopback), without credentials or a fragment.`,
      );
    }
    return url.href;
  }
  if (url.protocol !== "https:" || isDisallowedRemoteOAuthHost(url.hostname)) {
    throw new Error(
      `${options.label} requires a non-loopback HTTPS URL without credentials or a fragment.`,
    );
  }
  return url.href;
}

/** Validate an OAuth discovery, authorization, registration, or token URL for `serviceUrl`. */
export function parseMcpOAuthEndpointUrl(value: unknown, serviceUrl?: string | URL): string {
  return parseCheckedOAuthUrl(value, {
    allowLoopback: isMcpLoopbackServiceUrl(serviceUrl),
    label: "OAuth endpoint URL",
  });
}

/** Explicit OAuth authority override; ordinary discovery remains the default. */
export function parseMcpOAuthMetadataUrl(value: unknown, serviceUrl?: string | URL): string {
  const hasServiceUrl =
    serviceUrl !== undefined && (serviceUrl instanceof URL || serviceUrl.trim() !== "");
  return parseCheckedOAuthUrl(value, {
    allowLoopback: hasServiceUrl ? isMcpLoopbackServiceUrl(serviceUrl) : true,
    label: "OAuth metadata URL",
  });
}

export function mcpOAuthMetadataUrlForServer(server: {
  transport?: unknown;
  oauth?: unknown;
  authServerMetadataUrl?: unknown;
  presetId?: unknown;
  url?: unknown;
}): string | undefined {
  if (server.authServerMetadataUrl === undefined) return undefined;
  if (server.transport === "stdio" || server.oauth !== true)
    throw new Error("OAuth metadata overrides require a remote server with OAuth sign-in enabled.");
  if (server.presetId) throw new Error("OAuth metadata overrides require a custom MCP server.");
  return parseMcpOAuthMetadataUrl(
    server.authServerMetadataUrl,
    typeof server.url === "string" ? server.url : undefined,
  );
}

const MAX_OAUTH_CLIENT_ID_CHARS = 256;
const MAX_OAUTH_CLIENT_SECRET_CHARS = 4096;

function hasControlCharacters(value: string): boolean {
  return [...value].some((char) => char.charCodeAt(0) < 32 || char.charCodeAt(0) === 127);
}

/**
 * A pre-registered OAuth client for a custom remote OAuth server. The secret
 * is optional (public clients) and requires a client ID.
 */
function validateMcpOAuthClient(server: {
  transport?: unknown;
  oauth?: unknown;
  presetId?: unknown;
  oauthClientId?: unknown;
  oauthClientSecret?: unknown;
}): void {
  if (server.oauthClientId === undefined && server.oauthClientSecret === undefined) return;
  if (server.transport === "stdio" || server.oauth !== true || server.presetId) {
    throw new Error(
      "An OAuth client ID requires a custom remote server with OAuth sign-in enabled.",
    );
  }
  const id = server.oauthClientId;
  if (
    typeof id !== "string" ||
    !id ||
    id.trim() !== id ||
    id.length > MAX_OAUTH_CLIENT_ID_CHARS ||
    hasControlCharacters(id)
  ) {
    throw new Error(
      `OAuth client ID must contain 1–${MAX_OAUTH_CLIENT_ID_CHARS} characters without surrounding spaces or control characters.`,
    );
  }
  const secret = server.oauthClientSecret;
  if (
    secret !== undefined &&
    (typeof secret !== "string" ||
      !secret ||
      secret.length > MAX_OAUTH_CLIENT_SECRET_CHARS ||
      hasControlCharacters(secret))
  ) {
    throw new Error(
      `OAuth client secret must contain 1–${MAX_OAUTH_CLIENT_SECRET_CHARS} characters without control characters.`,
    );
  }
}

export function validateMcpServerMetadata(server: {
  transport?: unknown;
  oauth?: unknown;
  authServerMetadataUrl?: unknown;
  oauthClientId?: unknown;
  oauthClientSecret?: unknown;
  description?: unknown;
  presetId?: unknown;
  authProvider?: unknown;
  url?: unknown;
  headers?: unknown;
  exposure?: unknown;
  hiddenTools?: unknown;
}): void {
  mcpOAuthMetadataUrlForServer(server);
  validateMcpExposureFields(server);
  if (server.authProvider !== undefined) {
    if (
      typeof server.authProvider !== "string" ||
      !/^[a-z0-9][a-z0-9_-]{0,127}$/u.test(server.authProvider)
    )
      throw new Error("Select a valid built-in provider for MCP authentication.");
    if (
      server.transport !== "http" ||
      server.oauth ||
      server.presetId ||
      server.authServerMetadataUrl !== undefined ||
      server.oauthClientId !== undefined ||
      server.oauthClientSecret !== undefined ||
      (server.headers && Object.keys(server.headers).length > 0)
    )
      throw new Error(
        "Provider authentication requires a custom HTTP server without OAuth or configured headers.",
      );
    if (typeof server.url !== "string")
      throw new Error("Provider authentication requires an HTTPS MCP URL.");
    const url = new URL(parseMcpOAuthMetadataUrl(server.url));
    if (url.protocol !== "https:")
      throw new Error("Provider authentication requires an HTTPS MCP URL.");
  }
  if (
    server.description !== undefined &&
    (typeof server.description !== "string" ||
      server.description.length > 1024 ||
      server.description.includes("\0"))
  )
    throw new Error("MCP description must contain at most 1,024 characters.");
  validateMcpOAuthClient(server);
}
