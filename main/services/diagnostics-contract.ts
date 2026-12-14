import { BARE_CREDENTIAL_TOKEN } from "../../renderer/shared/credential-tokens.js";
import { createHash, randomUUID } from "node:crypto";
import { types as utilTypes } from "node:util";
import { normalizeDiagnosticErrorType } from "../../renderer/shared/diagnostics.js";

export const DIAGNOSTIC_EVENT_VERSION = 1 as const;
export const MAX_DIAGNOSTIC_EVENT_BYTES = 4_096;
export const MAX_DIAGNOSTIC_FIELD_LENGTH = 240;
export const MAX_DIAGNOSTIC_FIELDS = 16;

export const DIAGNOSTIC_LEVELS = ["debug", "info", "warn", "error", "fatal"] as const;
export type DiagnosticLevel = (typeof DIAGNOSTIC_LEVELS)[number];

export const DIAGNOSTIC_AREAS = [
  "app",
  "assistant",
  "attachments",
  "bots",
  "chat",
  "computer-use",
  "config",
  "credentials",
  "diagnostics",
  "dictation",
  "electron",
  "generation",
  "git",
  "ipc",
  "mcp",
  "models",
  "persistence",
  "providers",
  "remote",
  "renderer",
  "schedules",
  "shortcuts",
  "skills",
  "subagents",
  // Recorded by earlier versions; an export still reads those records.
  "telegram",
  "terminal",
  "updater",
  "usage",
  "voice",
  "workspaces",
] as const;
export type DiagnosticArea = (typeof DIAGNOSTIC_AREAS)[number];

export const DIAGNOSTIC_BASE_EVENT_NAMES = [
  "unknown",
  "session-started",
  "legacy-log",
  "bootstrap-import-failed",
  "main-window-created",
  "renderer-process-gone",
  "renderer-crash-loop",
  "diagnostic-mode-enabled",
  "renderer-recovery",
  "renderer-unresponsive",
  "renderer-responsive",
  "renderer-load-failed",
  "renderer-preload-failed",
  "renderer-ready",
  "renderer-global-error",
  "renderer-unhandled-rejection",
  "renderer-react-uncaught",
  "renderer-react-caught",
  "renderer-react-recoverable",
  "renderer-route-error",
  "renderer-invalidation-listener-failed",
  "child-process-gone",
  "browser-tab-process-gone",
  "electron-ready",
  "startup-reconciled",
  "remote-request-failed",
  "remote-request-slow",
  "tailscale-status-read-unavailable",
  "peer-host-repinned",
  "peer-host-connection-failed",
  "process-monitor-installed",
  "uncaught-exception",
  "unhandled-rejection",
  "node-warning",
  "process-exit",
  "process-signal",
  "provider-failed",
  "compaction-budget-exceeded",
  "compaction-budget-recovered",
  "compaction-failed",
  "todo-storage-disabled",
  "todo-snapshot-invalid",
  "store-write-failed",
  "memory-indexed",
  "skills-discovery-failed",
  "oversize",
  "rotation-fixture",
  "retention-check",
  "backpressure-fixture",
  "write-failure",
  "mcp-recovered",
] as const;
export type DiagnosticBaseEventName = (typeof DIAGNOSTIC_BASE_EVENT_NAMES)[number];
export type DiagnosticEventName =
  | DiagnosticBaseEventName
  | `${DiagnosticArea}-failed`
  | `${DiagnosticArea}-degraded`;

export const DIAGNOSTIC_OUTCOMES = [
  "cancelled",
  "completed",
  "degraded",
  "failed",
  "recovered",
  "rejected",
  "started",
  "timed-out",
  "unavailable",
] as const;
export type DiagnosticOutcome = (typeof DIAGNOSTIC_OUTCOMES)[number];

export const DIAGNOSTIC_CODES = [
  "cancelled",
  "cleanup-failed",
  "contract-rejected",
  "corrupt-data",
  "directory-sync-failed",
  "disk-full",
  "internal-error",
  "invalid-state",
  "io-failed",
  "launch-failed",
  "network-failed",
  "not-found",
  "permission-denied",
  "provider-failed",
  "rate-limited",
  "renderer-crashed",
  "renderer-exception",
  "authentication-failed",
  "invalid-request",
  "service-unavailable",
  "crash-loop",
  "storage-failed",
  "timed-out",
  "unknown",
  "unresponsive",
] as const;
export type DiagnosticCode = (typeof DIAGNOSTIC_CODES)[number];

/** Stable MCP failure classes, recorded as `mcpFailure` (see mcp-failure-diagnostics.ts). */
export const MCP_FAILURE_CODES = [
  "auth-required",
  "auth-rejected",
  "auth-refresh-unavailable",
  "oauth-error",
  "oauth-registration-rejected",
  "oauth-issuer-mismatch",
  "oauth-insecure-endpoint",
  "session-expired",
  "http-4xx",
  "http-5xx",
  "timeout",
  "network",
  "tls",
  "protocol",
  "connection-closed",
  "stdio-exit",
  "stdio-spawn",
  "stdio-approval",
  "credentials-unavailable",
  "oversized",
  "cancelled",
  "unknown",
] as const;
export type McpFailureCode = (typeof MCP_FAILURE_CODES)[number];

/** Category of a remote MCP host that is not a bundled connector's endpoint, recorded as `serverHostKind`. */
export const MCP_SERVER_HOST_KINDS = ["loopback", "private-ip", "public-ip", "custom"] as const;
export type McpServerHostKind = (typeof MCP_SERVER_HOST_KINDS)[number];

/** Registered OAuth error codes, recorded as `oauthError` (RFC 6749, 6750, 7591, 8707, OIDC). Anything else is "other". */
export const MCP_OAUTH_ERROR_CODES = [
  "access_denied",
  "account_selection_required",
  "consent_required",
  "insufficient_scope",
  "interaction_required",
  "invalid_client",
  "invalid_client_metadata",
  "invalid_grant",
  "invalid_redirect_uri",
  "invalid_request",
  "invalid_response",
  "invalid_scope",
  "invalid_software_statement",
  "invalid_target",
  "invalid_token",
  "login_required",
  "server_error",
  "temporarily_unavailable",
  "unapproved_software_statement",
  "unauthorized_client",
  "unsupported_grant_type",
  "unsupported_response_type",
  "other",
] as const;

export type DiagnosticSafeFieldValue = boolean | number | string | null;
export type DiagnosticSafeFields = Readonly<Record<string, DiagnosticSafeFieldValue>>;

export interface DiagnosticEventInput {
  level: DiagnosticLevel;
  area: DiagnosticArea;
  event: DiagnosticEventName;
  operationId?: string;
  durationMs?: number;
  outcome?: DiagnosticOutcome;
  code?: DiagnosticCode;
  fields?: DiagnosticSafeFields;
}

export interface DiagnosticEventV1 extends DiagnosticEventInput {
  version: typeof DIAGNOSTIC_EVENT_VERSION;
  at: string;
  sessionId: string;
}

export interface DiagnosticErrorProjection {
  code: DiagnosticCode;
  errorType: string;
  causeCode?: DiagnosticCode;
  httpStatus?: number;
  fingerprint?: string;
}

const CREDENTIAL_ASSIGNMENT =
  /((?<![A-Za-z0-9_-])(?:access[._ -]?token|api[._ -]?key|authorization|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key|token)\s*(?:["']?\s*:\s*|=\s*))(?:(?:Basic|Bearer)\s+[^\s,;]+|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^\s,;]+)/giu;
const AUTHORIZATION_VALUE = /(?<![A-Za-z0-9])(?:Basic|Bearer)\s+[A-Za-z0-9._~+/=-]+/giu;
const CREDENTIAL_URL = /([a-z][a-z0-9+.-]*:\/\/)[^/@\s]+@/giu;
const URL_VALUE = /\b(?:https?|wss?|file):\/\/[^\s"'`<>]+/giu;
const WINDOWS_PATH = /(?<![A-Za-z0-9])[A-Za-z]:[\\/][^\r\n"'`<>;,]+/gu;
const UNC_PATH = /(?<![A-Za-z0-9])\\\\[^\r\n"'`<>;,]+/gu;
const POSIX_PATH =
  /(^|[\s("'`=:])\/(?:Applications|Library|System|Users|Volumes|bin|dev|etc|home|mnt|opt|private|root|sbin|srv|tmp|usr|var)(?:\/[^\r\n)"'`<>;,]*)?/gmu;
const GENERIC_POSIX_PATH = /(^|[\s("'`=:])\/(?!\/)(?:[^/\s"'`<>;,]+\/)+[^\s)"'`<>;,]*/gmu;
const CONTROL_CHARACTERS = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/gu; // eslint-disable-line no-control-regex -- strip control characters from diagnostic text
const LONG_IDENTIFIER = /\b[0-9a-f]{32,}\b/giu;
const UUID_VALUE = /\b[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\b/giu;
const SAFE_NAME = /^[a-z][a-z0-9-]{0,63}$/u;
const SAFE_VERSION = /^[0-9A-Za-z][0-9A-Za-z.+_-]{0,63}$/u;
const SAFE_REFERENCE = /^RD-[A-Za-z0-9-]{8,80}$/u;
const SAFE_FINGERPRINT = /^[0-9a-f]{16}$/u;

const NUMBER_FIELDS = new Set([
  "accepted",
  "rejected",
  "evicted",
  "attempt",
  "attempts",
  "backoffMs",
  "contextWindowTokens",
  "crashCount",
  "exitCode",
  "heapUsedBytes",
  "inputTokens",
  "loadErrorCode",
  "outputTokens",
  "overBudgetTokens",
  "pid",
  "ppid",
  "rssBytes",
  "safetyTokens",
  "sequence",
  "suppressed",
  "uptimeSeconds",
]);
const BOOLEAN_FIELDS = new Set([
  "isMainFrame",
  "keptLastGood",
  "retryable",
  "snapshotFailed",
  "truncated",
]);
/** A hostname or bracketed IPv6 literal: never a URL, path, port, query or userinfo. */
const SAFE_HOSTNAME =
  /^(?:(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*|\[[0-9a-f:.]{2,45}\])$/u;
/** Node and undici error codes (ECONNREFUSED, UND_ERR_SOCKET, CERT_HAS_EXPIRED, …). */
const SAFE_ERRNO = /^[A-Z][A-Z0-9_]{1,47}$/u;
const EXPORT_OMITTED_FIELDS = new Set(["legacyScope", "message"]);
const ENUM_STRING_FIELDS: Readonly<Record<string, ReadonlySet<string>>> = {
  causeCode: new Set(DIAGNOSTIC_CODES),
  compactionFailure: new Set([
    "summary-budget",
    "summary-provider",
    "budget-recovery",
    "journal",
    "host-inference",
    "host-policy",
    "local-compiler",
    "other",
  ]),
  compactionReason: new Set(["threshold", "overflow", "manual"]),
  recoveryStage: new Set(["local-compiler", "semantic-summary", "checkpoint"]),
  localCompilerCause: new Set([
    "history_limit",
    "unsafe_boundary",
    "empty_summary",
    "insufficient_reduction",
    "busy",
    "cancelled",
    "timeout",
    "worker_failed",
    "worker_exited",
    "cleanup_failed",
  ]),
  failurePhase: new Set([
    "renderer-script",
    "renderer-promise",
    "renderer-react",
    "renderer-route",
    "mcp-tool-discovery",
    "mcp-recent-failure",
    "mcp-prewarm",
    "mcp-stdio-approval",
    "mcp-bot-inventory",
    "mcp-sign-in",
    "peer-connect",
    "peer-feed",
    "peer-probe",
    "peer-request",
    "peer-stream",
    "provider-request",
    "provider-compaction",
  ]),
  peerFailure: new Set([
    "auth",
    "dns",
    "identity_changed",
    "invalid_response",
    "network",
    "protocol",
    "refused",
    "timeout",
    "tls",
    "unreachable",
  ]),
  peerRoute: new Set(["lan", "tailscale", "mixed", "unknown"]),
  mcpFailure: new Set(MCP_FAILURE_CODES),
  oauthError: new Set(MCP_OAUTH_ERROR_CODES),
  transport: new Set(["http", "stdio"]),
  serverHostKind: new Set(MCP_SERVER_HOST_KINDS),
  providerCategory: new Set([
    "authentication",
    "quota",
    "rate_limit",
    "context_window",
    "context_management",
    "output_limit",
    "interrupted",
    "timeout",
    "service_unavailable",
    "model_unavailable",
    "network",
    "invalid_request",
    "unknown",
  ]),
  transportCause: new Set([
    "connection-error",
    "dns",
    "connection-reset",
    "connection-refused",
    "socket-closed",
    "websocket-closed",
    "fetch-failed",
    "network-unknown",
  ]),
  arch: new Set(["arm64", "ia32", "universal", "unknown", "x64"]),
  failureCategory: new Set(["command-failed", "invalid-response", "timed-out"]),
  origin: new Set(["uncaughtException", "unhandledRejection", "unknown"]),
  platform: new Set([
    "aix",
    "android",
    "darwin",
    "freebsd",
    "haiku",
    "linux",
    "openbsd",
    "sunos",
    "unknown",
    "win32",
  ]),
  processType: new Set([
    "Browser",
    "GPU",
    "Pepper Plugin",
    "Renderer",
    "Utility",
    "Zygote",
    "unknown",
  ]),
  reason: new Set([
    "abnormal-exit",
    "busy",
    "clean-exit",
    "crashed",
    "integrity-failure",
    "killed",
    "launch-failed",
    "memory-eviction",
    "not-ready",
    "oom",
    "unknown",
    "unavailable",
  ]),
  remoteCode: new Set([
    "authentication_failed",
    "cancelled",
    "contract_invalid",
    "credential_revoked",
    "forbidden",
    "internal_error",
    "not_found",
    "rate_limited",
    "request_failed",
    "timeout",
    "unavailable",
    "unknown",
  ]),
  latencyBucket: new Set(["2s-plus", "5s-plus", "10s-plus"]),
  method: new Set(["CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "TRACE"]),
  profile: new Set(["development", "production"]),
  rendererContext: new Set(["root", "router", "subtree", "window"]),
  routeCategory: new Set([
    "bots",
    "chats",
    "files",
    "git",
    "health",
    "pairing",
    "schedules",
    "speech",
    "usage",
    "workspaces",
    "unknown",
  ]),
  runtimeProfile: new Set(["development", "production"]),
  signal: new Set(["SIGHUP", "SIGINT", "SIGTERM"]),
  statusClass: new Set(["2xx", "4xx", "5xx"]),
  storeClass: new Set([
    "cache",
    "chat",
    "config",
    "health",
    "journal",
    "settings",
    "subagent",
    "unknown",
    "usage",
  ]),
  tailscalePhase: new Set(["node", "serve"]),
};

function normalizedStringField(key: string, value: string): string | undefined {
  // Route templates are structural constants emitted by the Aiden Remote
  // router itself (for example `/chats/:id/turns`). They are content-free by
  // construction — never a query string, header, credential, body, or a
  // caller-controlled literal path — so the generic content scrubber is not
  // applied; instead a strict grammar admits only bounded leading-slash paths
  // of lowercase static segments and `:param` placeholders.
  if (key === "route") return normalizedDiagnosticRoute(value);
  // Main-generated renderer references are opaque UUIDs, not content identifiers.
  // Admit the exact UUID grammar before the generic ID redactor removes it.
  if (
    key === "referenceId" &&
    /^RD-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u.test(value)
  )
    return value;
  const sanitized = sanitizeDiagnosticText(value);
  if (!sanitized) return undefined;
  const enumerated = ENUM_STRING_FIELDS[key];
  if (enumerated) return enumerated.has(sanitized) ? sanitized : undefined;
  if (key === "errorType") return normalizeDiagnosticErrorType(sanitized);
  if (key === "fingerprint" || key === "serverRef")
    return SAFE_FINGERPRINT.test(sanitized) ? sanitized : undefined;
  if (key === "serverHost")
    return sanitized.length <= 253 && SAFE_HOSTNAME.test(sanitized) ? sanitized : undefined;
  if (key === "errno") return SAFE_ERRNO.test(sanitized) ? sanitized : undefined;
  if (key === "referenceId") return SAFE_REFERENCE.test(sanitized) ? sanitized : undefined;
  if (["appVersion", "chromeVersion", "electronVersion", "nodeVersion"].includes(key)) {
    return SAFE_VERSION.test(sanitized) ? sanitized : undefined;
  }
  if (key === "legacyScope") return SAFE_NAME.test(sanitized) ? sanitized : undefined;
  if (key === "message") return sanitized;
  return undefined;
}

function normalizedDiagnosticRoute(value: string): string | undefined {
  if (value.length === 0 || [...value].length > MAX_DIAGNOSTIC_FIELD_LENGTH) {
    return undefined;
  }
  if (value[0] !== "/" || value.includes("//") || /[?%#@\\\s]/u.test(value)) {
    return undefined;
  }
  for (const segment of value.split("/")) {
    if (segment.length === 0) continue;
    if (segment.startsWith(":")) {
      if (!/^:[a-z][A-Za-z0-9]{0,63}$/u.test(segment)) return undefined;
    } else if (!/^[a-z0-9][a-z0-9._~-]{0,127}$/u.test(segment)) {
      return undefined;
    }
  }
  return value;
}

function boundedNumber(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(-Number.MAX_SAFE_INTEGER, Math.min(Number.MAX_SAFE_INTEGER, value));
}

/**
 * Credentials in free text, and nothing else: `password=…` and `api_key: …`
 * assignments, Basic/Bearer values, self-identifying tokens and URL userinfo.
 * Unlike `sanitizeDiagnosticText` it keeps URLs and paths.
 */
export function redactCredentialText(value: string, replacement = "[withheld]"): string {
  return value
    .replace(CREDENTIAL_ASSIGNMENT, `$1${replacement}`)
    .replace(AUTHORIZATION_VALUE, replacement)
    .replace(BARE_CREDENTIAL_TOKEN, replacement)
    .replace(CREDENTIAL_URL, `$1${replacement}@`);
}

export function sanitizeDiagnosticText(
  value: string,
  maxLength = MAX_DIAGNOSTIC_FIELD_LENGTH,
): string {
  return value
    .normalize("NFKC")
    .replace(CONTROL_CHARACTERS, " ")
    .replace(CREDENTIAL_ASSIGNMENT, "$1[REDACTED]")
    .replace(AUTHORIZATION_VALUE, "[REDACTED AUTHORIZATION]")
    .replace(BARE_CREDENTIAL_TOKEN, "[REDACTED TOKEN]")
    .replace(CREDENTIAL_URL, "$1[REDACTED]@")
    .replace(URL_VALUE, "[REDACTED URL]")
    .replace(WINDOWS_PATH, "[REDACTED PATH]")
    .replace(UNC_PATH, "[REDACTED PATH]")
    .replace(POSIX_PATH, "$1[REDACTED PATH]")
    .replace(GENERIC_POSIX_PATH, "$1[REDACTED PATH]")
    .replace(UUID_VALUE, "[REDACTED ID]")
    .replace(LONG_IDENTIFIER, "[REDACTED ID]")
    .replace(/\s+/gu, " ")
    .trim()
    .slice(0, Math.max(0, maxLength));
}

function safeOperationId(value: string | undefined): string | undefined {
  if (!value) return undefined;
  return /^op-[0-9a-f]{16}$/u.test(value) ? value : undefined;
}

const DIAGNOSTIC_EVENT_NAME_SET: ReadonlySet<string> = new Set([
  ...DIAGNOSTIC_BASE_EVENT_NAMES,
  ...DIAGNOSTIC_AREAS.flatMap((area) => [`${area}-failed`, `${area}-degraded`]),
]);

function safeEventName(value: string): DiagnosticEventName {
  const candidate = value
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/gu, "-")
    .replace(/^-+|-+$/gu, "");
  return SAFE_NAME.test(candidate) && DIAGNOSTIC_EVENT_NAME_SET.has(candidate)
    ? (candidate as DiagnosticEventName)
    : "unknown";
}

export function normalizeDiagnosticFields(
  fields: DiagnosticSafeFields | undefined,
): DiagnosticSafeFields | undefined {
  if (!fields) return undefined;
  const normalized: Record<string, DiagnosticSafeFieldValue> = {};
  for (const [key, value] of Object.entries(fields)) {
    if (Object.keys(normalized).length >= MAX_DIAGNOSTIC_FIELDS) break;
    if (typeof value === "string") {
      const safe = normalizedStringField(key, value);
      if (safe !== undefined) normalized[key] = safe;
    } else if (key === "httpStatus" && validHttpStatus(value)) {
      normalized[key] = value;
    } else if (typeof value === "number" && NUMBER_FIELDS.has(key)) {
      normalized[key] = boundedNumber(value);
    } else if (typeof value === "boolean" && BOOLEAN_FIELDS.has(key)) {
      normalized[key] = value;
    } else if (
      value === null &&
      (key === "errorType" || key === "fingerprint" || key === "remoteCode")
    ) {
      normalized[key] = null;
    }
  }
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

export function exportableDiagnosticFields(
  fields: DiagnosticSafeFields | undefined,
): DiagnosticSafeFields | undefined {
  const normalized = normalizeDiagnosticFields(fields);
  if (!normalized) return undefined;
  const projected = Object.fromEntries(
    Object.entries(normalized).filter(([key]) => !EXPORT_OMITTED_FIELDS.has(key)),
  );
  return Object.keys(projected).length > 0 ? projected : undefined;
}

export function isDiagnosticEventName(value: unknown): value is DiagnosticEventName {
  return typeof value === "string" && DIAGNOSTIC_EVENT_NAME_SET.has(value);
}

export function createDiagnosticSessionId(): string {
  return `session-${randomUUID()}`;
}

export function createDiagnosticOperationId(): string {
  return `op-${randomUUID().replace(/-/gu, "").slice(0, 16)}`;
}

export function createDiagnosticEvent(
  input: DiagnosticEventInput,
  sessionId: string,
  now: () => Date = () => new Date(),
): DiagnosticEventV1 {
  const operationId = safeOperationId(input.operationId);
  const fields = normalizeDiagnosticFields(input.fields);
  const event: DiagnosticEventV1 = {
    version: DIAGNOSTIC_EVENT_VERSION,
    at: now().toISOString(),
    sessionId,
    level: DIAGNOSTIC_LEVELS.includes(input.level) ? input.level : "error",
    area: DIAGNOSTIC_AREAS.includes(input.area) ? input.area : "diagnostics",
    event: safeEventName(input.event),
    ...(operationId ? { operationId } : {}),
    ...(input.durationMs === undefined
      ? {}
      : { durationMs: Math.max(0, Math.round(boundedNumber(input.durationMs))) }),
    ...(input.outcome && DIAGNOSTIC_OUTCOMES.includes(input.outcome)
      ? { outcome: input.outcome }
      : {}),
    ...(input.code && DIAGNOSTIC_CODES.includes(input.code) ? { code: input.code } : {}),
    ...(fields ? { fields } : {}),
  };
  const serialized = JSON.stringify(event);
  if (Buffer.byteLength(serialized, "utf8") > MAX_DIAGNOSTIC_EVENT_BYTES) {
    return {
      version: DIAGNOSTIC_EVENT_VERSION,
      at: event.at,
      sessionId,
      level: event.level,
      area: event.area,
      event: event.event,
      outcome: event.outcome,
      code: event.code,
      fields: { truncated: true },
    };
  }
  return event;
}

function errorCode(error: unknown): string | undefined {
  const candidate = diagnosticProperty(error, "code");
  return typeof candidate === "string" && candidate.length <= 64
    ? candidate.toUpperCase()
    : undefined;
}

/** Never invoke error getters or stringify untrusted error/request payloads. */
function diagnosticProperty(value: unknown, key: string): unknown {
  if (!value || typeof value !== "object" || utilTypes.isProxy(value)) return undefined;
  try {
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    return descriptor && "value" in descriptor ? descriptor.value : undefined;
  } catch {
    return undefined;
  }
}

function validHttpStatus(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 100 && value <= 599;
}

function structuralHttpStatus(error: unknown): number | undefined {
  for (const key of ["status", "statusCode"]) {
    const value = diagnosticProperty(error, key);
    if (validHttpStatus(value)) return value;
  }
  return undefined;
}

function diagnosticErrorName(error: unknown): unknown {
  if (utilTypes.isProxy(error)) return undefined;
  const ownName = diagnosticProperty(error, "name");
  if (ownName !== undefined) return ownName;
  try {
    if (error instanceof DOMException) {
      return Object.getOwnPropertyDescriptor(DOMException.prototype, "name")?.get?.call(error);
    }
    if (utilTypes.isNativeError(error)) {
      let prototype = Object.getPrototypeOf(error);
      for (let depth = 0; prototype && depth < 5 && !utilTypes.isProxy(prototype); depth += 1) {
        const name = diagnosticProperty(prototype, "name");
        if (name !== undefined) return name;
        prototype = Object.getPrototypeOf(prototype);
      }
      return "Error";
    }
    return undefined;
  } catch {
    return undefined;
  }
}

function diagnosticCodeFor(error: unknown): DiagnosticCode {
  const code = errorCode(error);
  const name = diagnosticErrorName(error);
  if (name === "AbortError" || code === "ABORT_ERR") return "cancelled";
  if (name === "TimeoutError") return "timed-out";
  if (code === "SUBAGENT_TREE_BUDGET_EXHAUSTED") return "contract-rejected";
  if (code === "ENOENT") return "not-found";
  if (code === "EACCES" || code === "EPERM") return "permission-denied";
  if (code === "ENOSPC" || code === "EDQUOT") return "disk-full";
  if (code === "ETIMEDOUT" || code === "ESOCKETTIMEDOUT") return "timed-out";
  if (
    [
      "ECONNREFUSED",
      "ECONNRESET",
      "ENETUNREACH",
      "EHOSTUNREACH",
      "EAI_AGAIN",
      "ENOTFOUND",
      "UND_ERR_SOCKET",
    ].includes(code ?? "")
  ) {
    return "network-failed";
  }
  const status = structuralHttpStatus(error);
  if (status === 401 || status === 403) return "authentication-failed";
  if (status === 404) return "not-found";
  if (status === 429) return "rate-limited";
  if (status === 408 || status === 504) return "timed-out";
  if (status !== undefined && status >= 500) return "service-unavailable";
  if (status === 400 || status === 422) return "invalid-request";
  return "unknown";
}

export function projectDiagnosticError(error: unknown): DiagnosticErrorProjection {
  const errorType = normalizeDiagnosticErrorType(diagnosticErrorName(error));
  const chain: unknown[] = [];
  let current = error;
  while (current && typeof current === "object" && chain.length < 5 && !chain.includes(current)) {
    chain.push(current);
    current = diagnosticProperty(current, "cause");
  }
  const outerCode = diagnosticCodeFor(error);
  const classifiedCause = chain.slice(1).find((cause) => diagnosticCodeFor(cause) !== "unknown");
  const causeCode = classifiedCause === undefined ? undefined : diagnosticCodeFor(classifiedCause);
  const code = outerCode === "unknown" ? (causeCode ?? outerCode) : outerCode;
  // Keep status evidence on the same envelope as the selected classification.
  // A wrapper's unrelated 200 must not accompany its cause's 503 failure.
  const source = outerCode === "unknown" && classifiedCause !== undefined ? classifiedCause : error;
  const httpStatus = structuralHttpStatus(source);
  // Fingerprints group closed causes, not call sites. V8 exposes stack through
  // an accessor which may execute custom formatting/name/message getters.
  // Never materialize it or hash arbitrary payload-derived data.
  const safeSource = [errorType, code, causeCode ?? "unknown", httpStatus ?? "unknown"].join(":");
  return {
    code,
    errorType,
    ...(causeCode ? { causeCode } : {}),
    ...(httpStatus === undefined ? {} : { httpStatus }),
    ...(safeSource
      ? { fingerprint: createHash("sha256").update(safeSource).digest("hex").slice(0, 16) }
      : {}),
  };
}

export function rendererDiagnosticClassification(
  errorType: string,
  suppressed: number = 0,
): Pick<DiagnosticEventInput, "code" | "outcome"> {
  if (errorType === "AbortError") return { code: "cancelled", outcome: "cancelled" };
  return { code: "renderer-exception", outcome: suppressed ? "degraded" : "failed" };
}

export function diagnosticEventLine(event: DiagnosticEventV1): string {
  return `${JSON.stringify(event)}\n`;
}
