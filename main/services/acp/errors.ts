/**
 * Shared failure vocabulary for ACP harness providers. Messages are written
 * for people; every message that may carry agent stderr or protocol data is
 * redacted before it leaves this layer.
 */

import { redactText } from "../../shared/redaction.js";
import { stripAnsi } from "../../shared/stderr-diagnostics.js";

export const MAX_STDERR_CAUSE_CODE_POINTS = 300;

const CRASH_CAUSE_TIERS: readonly (readonly RegExp[])[] = [
  // Highest priority: explicit runtime out-of-memory fatal lines.
  [/\bfatal error:\s*runtime:\s*out of memory\b/iu, /\bJavaScript heap out of memory\b/iu],
  // Panic and fatal runtime headers (Go, V8/C++, Python, Rust).
  [
    /^(?:\[[^\]]+\]\s*)?(?:fatal error|Fatal Python error|panic):\s*\S/iu,
    /^thread '[^']+' panicked at\b/u,
  ],
  // Fatal signal headers and non-prefixed out-of-memory lines.
  [
    /^(?:\[signal\s+)?SIG(?:SEGV|ABRT|BUS|FPE|ILL|KILL|TRAP|SYS|TERM|PIPE)\b/u,
    /^(?:fatal\s+)?signal:\s*\S/iu,
    /^(?:Segmentation fault|Bus error|Illegal instruction|Floating point exception|Abort trap|Aborted|Killed|terminate called\b|Assertion\b.*\bfailed)/iu,
    /\b(?:runtime:\s*)?out of memory\b/iu,
  ],
  // Standard error lines (exceptions, logger errors, spawn/network/proxy/auth failures).
  [
    /^(?:\[[^\]]+\]\s*)?(?:[A-Z][A-Za-z0-9_]*Error|Exception|ERR!?|ERROR|FATAL|CRITICAL)(?:\s*:|\s+\[|\s+[-–—])/u,
    /^(?:\[[^\]]+\]\s*)?(?:error|fatal):\s*\S/iu,
    /^[EF]\d{4}\s+/u,
    /^spawn failed:\s*\S/iu,
    /\b(?:ECONNREFUSED|ECONNRESET|ETIMEDOUT|ENOTFOUND|EAI_AGAIN|EHOSTUNREACH|ENETUNREACH|EPIPE|EACCES|ENOENT|proxyconnect|dial tcp|authentication failed|unauthorized|forbidden|invalid_grant|token expired|timed? out|connection refused|connection reset)\b/iu,
  ],
];

function boundCodePoints(text: string, limit: number): string {
  const trimmed = text.trim();
  if (limit <= 0) return "";
  const points = [...trimmed];
  if (points.length <= limit) return trimmed;
  if (limit === 1) return "…";
  return `${points
    .slice(0, limit - 1)
    .join("")
    .trimEnd()}…`;
}

const URL_LITERAL = /\b[a-z][a-z0-9+.-]*:\/\/(?:\[redacted\]|[^\s"'<>()[\]])+/giu;

function redactStderrCause(text: string): string {
  return redactSecrets(text).replace(URL_LITERAL, "[redacted]");
}

/**
 * Extract a single prioritized, redacted, bounded crash cause line from child
 * process stderr. Redaction runs before line selection and before truncation
 * so multiline or boundary-straddling secrets can never leak.
 */
export function extractStderrCrashCause(stderrTail: string): string | undefined {
  if (!stderrTail) return undefined;
  const sanitized = redactStderrCause(stripAnsi(stderrTail));
  const lines = sanitized
    .split(/\r?\n|\r/u)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  if (lines.length === 0) return undefined;

  let selected: string | undefined;
  for (const patterns of CRASH_CAUSE_TIERS) {
    for (let index = lines.length - 1; index >= 0; index -= 1) {
      const candidate = lines[index]!;
      if (patterns.some((pattern) => pattern.test(candidate))) {
        selected = candidate;
        break;
      }
    }
    if (selected !== undefined) break;
  }

  const chosen = selected ?? lines[lines.length - 1]!;
  const collapsed = redactStderrCause(chosen.replace(/\s+/gu, " ").trim());
  const bounded = boundCodePoints(collapsed, MAX_STDERR_CAUSE_CODE_POINTS);
  return bounded.length > 0 ? bounded : undefined;
}

export type AcpHarnessErrorCode =
  | "aborted"
  | "auth"
  | "install"
  | "invalid_input"
  | "process_exit"
  | "protocol"
  | "spawn"
  | "timeout"
  | "unavailable";

export class AcpHarnessError extends Error {
  constructor(
    readonly code: AcpHarnessErrorCode,
    message: string,
    options?: { cause?: unknown },
  ) {
    super(message);
    this.name = "AcpHarnessError";
    if (options?.cause !== undefined) (this as { cause?: unknown }).cause = options.cause;
  }
}

/** Remove credential-shaped substrings and registered secrets from text that may be shown or logged. */
export function redactSecrets(text: string): string {
  return redactText(text, {
    placeholder: "[redacted]",
    preserveAuthScheme: true,
    urlPlaceholder: "[redacted]",
    redactUrls: true,
    includeRegisteredSecrets: true,
  });
}

export function abortError(message = "The request was cancelled."): AcpHarnessError {
  return new AcpHarnessError("aborted", message);
}

export function isAbortError(error: unknown): boolean {
  if (error instanceof AcpHarnessError) return error.code === "aborted";
  return error instanceof Error && error.name === "AbortError";
}

export function errorMessage(error: unknown): string {
  if (error instanceof Error) return redactSecrets(error.message);
  if (error && typeof error === "object") {
    const record = error as { message?: unknown; data?: unknown };
    const data = record.data as { message?: unknown } | undefined;
    if (typeof data?.message === "string") return redactSecrets(data.message);
    if (typeof record.message === "string") return redactSecrets(record.message);
  }
  return redactSecrets(String(error));
}
