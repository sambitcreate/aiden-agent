/**
 * Shared failure vocabulary for ACP harness providers. Messages are written
 * for people; every message that may carry agent stderr or protocol data is
 * redacted before it leaves this layer.
 */

import { redactText } from "../../shared/redaction.js";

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
