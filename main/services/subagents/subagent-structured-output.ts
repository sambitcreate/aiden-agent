// ReDoS-safe structured output (`outputSchema` + `submit_result`) for native
// subagents (Track B, Slice B1).
//
// Electron-free so Electron main and headless `aiden serve` share the exact
// same schema validation, adversarial arg hardening, recursive secret
// redaction, and digest-only manifest metadata. Directly reuses
// `main/services/chat-orchestration/result-schema.ts` with zero duplicate Ajv
// logic.

import { createHash } from "node:crypto";
import { types } from "node:util";
import type { AgentTool, AgentToolResult } from "@earendil-works/pi-agent-core";
import { Type } from "typebox";
import {
  containsHighConfidenceSecretIncludingEncodings,
  redactMultilineCredentialBlocks,
  redactSecretNamedSameLineValues,
  redactSensitiveNextLineBlocks,
  sanitizeCredentialText,
  sanitizeSubagentText,
} from "../../../renderer/shared/subagent-safe-text.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import {
  checkResult,
  compileResultSchema,
  isStorableResult,
  isStorableResultSchema,
  RESULT_MAX_BYTES,
  RESULT_MAX_DEPTH,
  RESULT_MAX_VALUES,
  RESULT_SCHEMA_MAX_BYTES,
} from "../chat-orchestration/result-schema.js";
import { REDACTED_CREDENTIAL } from "./subagent-work-text-filter.js";

export {
  RESULT_MAX_BYTES as SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES,
  RESULT_MAX_DEPTH as SUBAGENT_STRUCTURED_OUTPUT_MAX_DEPTH,
  RESULT_MAX_VALUES as SUBAGENT_STRUCTURED_OUTPUT_MAX_VALUES,
  RESULT_SCHEMA_MAX_BYTES as SUBAGENT_OUTPUT_SCHEMA_MAX_BYTES,
};

export const SUBMIT_RESULT_TOOL_NAME = "submit_result" as const;

export const SUBAGENT_STRUCTURED_OUTPUT_STATUSES = [
  "valid",
  "missing",
  "invalid",
] as const;

export type SubagentStructuredOutputStatus =
  (typeof SUBAGENT_STRUCTURED_OUTPUT_STATUSES)[number];

const OUTPUT_SCHEMA_DIGEST_PATTERN = /^[a-f0-9]{64}$/u;
const DANGEROUS_OBJECT_KEYS: ReadonlySet<string> = new Set([
  "__proto__",
  "constructor",
  "prototype",
]);
const DISALLOWED_CONTROL_AND_BIDI_VALUE_CHARS =
  // eslint-disable-next-line no-control-regex -- intentionally stripping NUL, control, and bidi override characters from JSON payloads
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/gu;
const DISALLOWED_CONTROL_AND_BIDI_KEY_CHARS =
  // eslint-disable-next-line no-control-regex -- intentionally stripping NUL, newlines, control, and bidi override characters from JSON keys
  /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/gu;

export function isSubagentStructuredOutputStatus(
  value: unknown,
): value is SubagentStructuredOutputStatus {
  return (
    typeof value === "string" &&
    (SUBAGENT_STRUCTURED_OUTPUT_STATUSES as readonly string[]).includes(value)
  );
}

export function isSubagentOutputSchemaDigest(value: unknown): value is string {
  return typeof value === "string" && OUTPUT_SCHEMA_DIGEST_PATTERN.test(value);
}

function isPlainJsonObject(value: unknown): value is Record<string, unknown> {
  if (!isRecord(value)) {
    return false;
  }
  if (types.isProxy(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function defineSafeProperty(
  target: Record<string, unknown>,
  key: string,
  value: unknown,
): void {
  Object.defineProperty(target, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  });
}

type SafeJsonCloneResult =
  | { readonly ok: true; readonly value: unknown }
  | { readonly ok: false; readonly error: string };

/**
 * Materializes an untrusted JS value into a pure, plain JSON-compatible clone
 * BEFORE `checkResult`, `compileResultSchema`, or `JSON.stringify` ever touches
 * it. Rejects cycles, proxies, getters/accessors, BigInt, functions, symbols,
 * `undefined`, `NaN`/`Infinity`, non-plain objects, prototype-pollution keys
 * (`__proto__`, `constructor`, `prototype`), and excessive depth/value counts.
 */
export function safeCloneJsonData(
  input: unknown,
  label: "outputSchema" | "submit_result",
): SafeJsonCloneResult {
  let seenValues = 0;
  const ancestors = new Set<object>();

  function visit(value: unknown, depth: number): SafeJsonCloneResult {
    seenValues += 1;
    if (seenValues > RESULT_MAX_VALUES) {
      return {
        ok: false,
        error: `${label} holds more than ${RESULT_MAX_VALUES.toLocaleString("en-US")} values.`,
      };
    }
    if (depth > RESULT_MAX_DEPTH) {
      return {
        ok: false,
        error: `${label} is nested more than ${RESULT_MAX_DEPTH} levels deep.`,
      };
    }
    if (value === null || typeof value === "boolean" || typeof value === "string") {
      return { ok: true, value };
    }
    if (typeof value === "number") {
      if (!Number.isFinite(value)) {
        return {
          ok: false,
          error: `${label} cannot contain NaN or Infinity.`,
        };
      }
      return { ok: true, value };
    }
    if (
      typeof value === "undefined" ||
      typeof value === "bigint" ||
      typeof value === "function" ||
      typeof value === "symbol"
    ) {
      return {
        ok: false,
        error: `${label} must contain only plain JSON values.`,
      };
    }
    if (types.isProxy(value)) {
      return {
        ok: false,
        error: `${label} cannot contain proxy objects.`,
      };
    }
    if (typeof value !== "object") {
      return {
        ok: false,
        error: `${label} must contain only plain JSON values.`,
      };
    }
    if (ancestors.has(value)) {
      return {
        ok: false,
        error: `${label} cannot contain circular references.`,
      };
    }
    if (Array.isArray(value)) {
      ancestors.add(value);
      const out: unknown[] = [];
      try {
        for (let index = 0; index < value.length; index += 1) {
          const descriptor = Object.getOwnPropertyDescriptor(value, index);
          if (!descriptor || !("value" in descriptor)) {
            return {
              ok: false,
              error: `${label} arrays cannot contain sparse holes or getter properties.`,
            };
          }
          const cloned = visit(descriptor.value, depth + 1);
          if (!cloned.ok) return cloned;
          out.push(cloned.value);
        }
      } finally {
        ancestors.delete(value);
      }
      return { ok: true, value: out };
    }
    if (!isPlainJsonObject(value)) {
      return {
        ok: false,
        error: `${label} must contain only plain JSON objects, arrays, and primitives.`,
      };
    }
    ancestors.add(value);
    const out: Record<string, unknown> = {};
    try {
      for (const key of Object.keys(value)) {
        if (DANGEROUS_OBJECT_KEYS.has(key)) {
          return {
            ok: false,
            error: `${label} cannot contain reserved property "${key}".`,
          };
        }
        const descriptor = Object.getOwnPropertyDescriptor(value, key);
        if (!descriptor || !("value" in descriptor)) {
          return {
            ok: false,
            error: `${label} cannot contain accessor/getter properties.`,
          };
        }
        seenValues += 1;
        if (seenValues > RESULT_MAX_VALUES) {
          return {
            ok: false,
            error: `${label} holds more than ${RESULT_MAX_VALUES.toLocaleString("en-US")} values.`,
          };
        }
        const cloned = visit(descriptor.value, depth + 1);
        if (!cloned.ok) return cloned;
        defineSafeProperty(out, key, cloned.value);
      }
    } finally {
      ancestors.delete(value);
    }
    return { ok: true, value: out };
  }

  return visit(input, 0);
}

function canonicalJson(value: unknown, depth = 0): string {
  if (depth > RESULT_MAX_DEPTH) return "null";
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalJson(item, depth + 1)).join(",")}]`;
  }
  if (isRecord(value)) {
    const entries = Object.keys(value)
      .sort()
      .map(
        (key) => `${JSON.stringify(key)}:${canonicalJson(value[key], depth + 1)}`,
      );
    return `{${entries.join(",")}}`;
  }
  return JSON.stringify(value) ?? "null";
}

function deepFreezeJson<T>(value: T, depth = 0): Readonly<T> {
  if (depth > RESULT_MAX_DEPTH || value === null || typeof value !== "object") {
    return value;
  }
  if (Array.isArray(value)) {
    for (const item of value) deepFreezeJson(item, depth + 1);
  } else {
    for (const key of Object.keys(value as Record<string, unknown>)) {
      deepFreezeJson((value as Record<string, unknown>)[key], depth + 1);
    }
  }
  return Object.freeze(value);
}

/** Deterministic 64-hex SHA-256 digest of a validated JSON schema's canonical form. */
export function subagentOutputSchemaDigest(
  schema: Readonly<Record<string, unknown>>,
): string {
  return createHash("sha256").update(canonicalJson(schema)).digest("hex");
}

export interface ValidatedSubagentOutputSchema {
  readonly schema: Readonly<Record<string, unknown>>;
  readonly digest: string;
}

/**
 * Validates and deep-freezes a task's `outputSchema` via `result-schema.ts`
 * (`<= 16 KiB`, zero regex keywords, local `#/$defs` only, bounded cost).
 * Throws a concise descriptive error on any violation.
 */
export function validateAndFreezeSubagentOutputSchema(
  raw: unknown,
): ValidatedSubagentOutputSchema {
  const cloned = safeCloneJsonData(raw, "outputSchema");
  if (!cloned.ok) {
    throw new Error(`Invalid subagent outputSchema: ${cloned.error}`);
  }
  if (!isRecord(cloned.value)) {
    throw new Error("Invalid subagent outputSchema: must be a JSON Schema object.");
  }
  const compiled = compileResultSchema(cloned.value);
  if (!compiled.ok) {
    throw new Error(
      `Invalid subagent outputSchema: ${compiled.error.replace(/\bresult_schema\b/gu, "outputSchema")}`,
    );
  }
  if (!isStorableResultSchema(cloned.value)) {
    throw new Error("Invalid subagent outputSchema: schema failed storage bounds check.");
  }
  const digest = subagentOutputSchemaDigest(cloned.value);
  const frozen = deepFreezeJson(cloned.value);
  return { schema: frozen, digest };
}

const INLINE_REDACTED_ASSIGNMENT =
  /(?<![A-Za-z0-9_-])(?:\*{1,2}|_{1,2}|~~)?["'`]?[A-Za-z0-9_.-]{1,64}["'`]?(?:\*{1,2}|_{1,2}|~~)?\s*[:=]\s*\[REDACTED(?: [A-Z -]+)?\]/gu;

function jsonLeafRoundTripsSafely(value: string): boolean {
  const probe = JSON.stringify({ v: value });
  return sanitizeSubagentText(probe) === probe;
}

function redactStructuredString(
  raw: string,
  options: {
    readonly isKey: boolean;
    readonly stripAbsolutePaths?: boolean;
    readonly forBackgroundReport?: boolean;
  },
): string {
  const stripped = raw.replace(
    options.isKey
      ? DISALLOWED_CONTROL_AND_BIDI_KEY_CHARS
      : DISALLOWED_CONTROL_AND_BIDI_VALUE_CHARS,
    options.isKey ? " " : "",
  );
  if (stripped.length === 0) return "";
  let safe = redactMultilineCredentialBlocks(stripped);
  safe = redactSensitiveNextLineBlocks(safe);
  safe = redactSecretNamedSameLineValues(sanitizeCredentialText(safe));
  if (safe !== stripped) {
    // Strip the sensitive assignment key before `[REDACTED]` inside JSON string
    // values (e.g. `token=[REDACTED]` -> `[REDACTED CREDENTIAL]`) so downstream
    // line-based sanitizers never re-match `token=[REDACTED]"}` and chop JSON.
    safe = safe.replace(INLINE_REDACTED_ASSIGNMENT, REDACTED_CREDENTIAL);
  }
  if (options.stripAbsolutePaths) {
    safe = sanitizeSubagentText(safe);
    safe = safe.replace(INLINE_REDACTED_ASSIGNMENT, REDACTED_CREDENTIAL);
  }
  if (containsHighConfidenceSecretIncludingEncodings(safe)) {
    safe = REDACTED_CREDENTIAL;
  }
  if (options.forBackgroundReport && !options.isKey) {
    if (!jsonLeafRoundTripsSafely(safe)) {
      safe = sanitizeSubagentText(safe).replace(
        INLINE_REDACTED_ASSIGNMENT,
        REDACTED_CREDENTIAL,
      );
      if (!jsonLeafRoundTripsSafely(safe)) {
        safe = REDACTED_CREDENTIAL;
      }
    }
  }
  return safe;
}

function pairIndicatesCredentialLeak(key: string, value: string): boolean {
  if (!key || !value || value === REDACTED_CREDENTIAL) return false;
  const probe = `${key}: ${value}`;
  return (
    sanitizeCredentialText(probe) !== probe ||
    redactSecretNamedSameLineValues(probe) !== probe ||
    containsHighConfidenceSecretIncludingEncodings(probe)
  );
}

function keyIsSensitiveCredentialName(key: string): boolean {
  return pairIndicatesCredentialLeak(key, "sensitive-value-12345");
}

function redactStringLeavesRecursively(node: unknown, depth: number): unknown {
  if (depth > RESULT_MAX_DEPTH) return null;
  if (typeof node === "string") {
    return node.length > 0 ? REDACTED_CREDENTIAL : "";
  }
  if (Array.isArray(node)) {
    return node.map((item) => redactStringLeavesRecursively(item, depth + 1));
  }
  if (isRecord(node)) {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(node)) {
      if (DANGEROUS_OBJECT_KEYS.has(key)) continue;
      defineSafeProperty(out, key, redactStringLeavesRecursively(node[key], depth + 1));
    }
    return out;
  }
  return node;
}

/**
 * Recursively redacts credentials, NUL, control, and bidi characters across
 * every string value AND object key in a validated JSON payload without
 * mutating the input or polluting prototypes. Secret-named keys also redact
 * string leaves nested inside arrays or objects under that key.
 */
export function redactStructuredOutputValue(
  value: unknown,
  options: {
    readonly stripAbsolutePaths?: boolean;
    readonly forBackgroundReport?: boolean;
  } = {},
): unknown {
  function walk(node: unknown, depth: number): unknown {
    if (depth > RESULT_MAX_DEPTH) return null;
    if (node === null || typeof node === "boolean" || typeof node === "number") {
      return node;
    }
    if (typeof node === "string") {
      return redactStructuredString(node, {
        isKey: false,
        stripAbsolutePaths: options.stripAbsolutePaths,
        forBackgroundReport: options.forBackgroundReport,
      });
    }
    if (Array.isArray(node)) {
      return node.map((item) => walk(item, depth + 1));
    }
    if (isRecord(node)) {
      const out: Record<string, unknown> = {};
      for (const key of Object.keys(node)) {
        if (DANGEROUS_OBJECT_KEYS.has(key)) continue;
        const safeKey = redactStructuredString(key, {
          isKey: true,
          stripAbsolutePaths: options.stripAbsolutePaths,
          forBackgroundReport: options.forBackgroundReport,
        });
        if (!safeKey || DANGEROUS_OBJECT_KEYS.has(safeKey)) continue;
        let safeValue = walk(node[key], depth + 1);
        if (keyIsSensitiveCredentialName(safeKey)) {
          safeValue = redactStringLeavesRecursively(safeValue, depth + 1);
        } else if (
          typeof safeValue === "string" &&
          pairIndicatesCredentialLeak(safeKey, safeValue)
        ) {
          safeValue = REDACTED_CREDENTIAL;
        }
        defineSafeProperty(out, safeKey, safeValue);
      }
      return out;
    }
    return null;
  }

  return walk(value, 0);
}

export interface SubagentSubmitResultOutcome {
  readonly ok: boolean;
  readonly accepted?: true;
  readonly error?: string;
}

export interface SubagentStructuredOutputCollector {
  readonly schema: Readonly<Record<string, unknown>>;
  readonly digest: string;
  readonly status: SubagentStructuredOutputStatus;
  readonly value: unknown;
  readonly json: string | undefined;
  readonly lastError: string | undefined;
  readonly attempts: number;
  submit(
    rawParams: unknown,
    hooks?: {
      readonly isReportingTurn?: () => boolean;
      readonly signal?: AbortSignal;
    },
  ): SubagentSubmitResultOutcome;
}

function sanitizeValidationFeedback(message: string): string {
  const cleaned = redactStructuredString(message, { isKey: false }).replace(
    /[\r\n]+/gu,
    " ",
  );
  return cleaned.trim().slice(0, 500) || "The submitted result does not match outputSchema.";
}

/**
 * Per-run collector for `submit_result`. Validates against the frozen schema,
 * keeps the newest valid submission, and runs recursive secret redaction +
 * post-redaction 64 KiB cap enforcement before storing.
 */
export function createSubagentStructuredOutputCollector(
  rawSchema: Readonly<Record<string, unknown>>,
): SubagentStructuredOutputCollector {
  const validated = validateAndFreezeSubagentOutputSchema(rawSchema);
  let status: SubagentStructuredOutputStatus = "missing";
  let latestValue: unknown = undefined;
  let latestJson: string | undefined = undefined;
  let lastError: string | undefined = undefined;
  let attempts = 0;

  return {
    schema: validated.schema,
    digest: validated.digest,
    get status() {
      return status;
    },
    get value() {
      return latestValue === undefined ? undefined : structuredClone(latestValue);
    },
    get json() {
      return latestJson;
    },
    get lastError() {
      return lastError;
    },
    get attempts() {
      return attempts;
    },
    submit(rawParams, hooks) {
      if (hooks?.signal?.aborted) {
        return {
          ok: false,
          error: "Subagent execution was cancelled before submit_result completed.",
        };
      }
      if (hooks?.isReportingTurn?.()) {
        return {
          ok: false,
          error: "submit_result is unavailable during the final text-only report turn.",
        };
      }
      attempts += 1;

      const recordFailure = (rawError: string): SubagentSubmitResultOutcome => {
        const error = sanitizeValidationFeedback(rawError);
        if (status !== "valid") {
          status = "invalid";
          lastError = error;
        }
        return { ok: false, error };
      };

      if (
        !isPlainJsonObject(rawParams) ||
        !hasExactKeys(rawParams, ["result"])
      ) {
        return recordFailure('submit_result requires an object with exactly one key: "result".');
      }
      const resultDescriptor = Object.getOwnPropertyDescriptor(rawParams, "result");
      if (!resultDescriptor || !("value" in resultDescriptor)) {
        return recordFailure("submit_result result property cannot be a getter or accessor.");
      }
      if (resultDescriptor.value === undefined) {
        return recordFailure("submit_result needs a result matching outputSchema.");
      }

      const cloned = safeCloneJsonData(resultDescriptor.value, "submit_result");
      if (!cloned.ok) {
        return recordFailure(cloned.error);
      }

      const checked = checkResult(validated.schema, cloned.value);
      if (!checked.ok) {
        return recordFailure(
          checked.error.replace(/\bresult_schema\b/gu, "outputSchema"),
        );
      }

      const redacted = redactStructuredOutputValue(cloned.value);
      let serialized: string;
      try {
        serialized = JSON.stringify(redacted) ?? "";
      } catch {
        return recordFailure("Submitted result could not be serialized as JSON.");
      }
      if (
        Buffer.byteLength(serialized, "utf8") > RESULT_MAX_BYTES ||
        !isStorableResult(redacted)
      ) {
        return recordFailure(
          `Submitted result exceeds the ${RESULT_MAX_BYTES / 1024} KiB limit after safety redaction. Send a shorter result.`,
        );
      }

      status = "valid";
      latestValue = redacted;
      latestJson = serialized;
      lastError = undefined;
      return { ok: true, accepted: true };
    },
  };
}

/**
 * Internal read-only child tool `submit_result`. Exempt from human approval;
 * mounted ONLY when a task supplies `outputSchema`.
 */
export function createSubagentSubmitResultTool(
  collector: SubagentStructuredOutputCollector,
  hooks: {
    readonly isReportingTurn: () => boolean;
  },
): AgentTool {
  const schemaText = JSON.stringify(collector.schema);
  return {
    name: SUBMIT_RESULT_TOOL_NAME,
    label: "Submit Structured Result",
    description:
      "Submit your verified structured JSON result matching the task's outputSchema. " +
      "Exempt from approval. Call again to replace an earlier submission; invalid payloads return field-level errors so you can self-correct. " +
      "You must submit a valid result before finishing.\n\noutputSchema:\n" +
      schemaText,
    parameters: Type.Object(
      {
        result: Type.Unknown({
          description: "Structured JSON value matching the task's outputSchema.",
        }),
      },
      { additionalProperties: false },
    ),
    execute: async (_toolCallId, params, signal) => {
      const outcome = collector.submit(params, {
        isReportingTurn: hooks.isReportingTurn,
        signal,
      });
      return {
        content: [{ type: "text", text: JSON.stringify(outcome) }],
        details: {
          ok: outcome.ok,
          status: collector.status,
        },
        ...(outcome.ok ? {} : { isError: true }),
      } as AgentToolResult<{ ok: boolean; status: SubagentStructuredOutputStatus }>;
    },
  };
}

/**
 * Formats a background subagent's terminal report when structured output was
 * verified, keeping valid JSON 100% intact when it fits within `maxChars` and
 * emitting an explicit non-corrupt omission note rather than slicing JSON
 * mid-object when it exceeds `maxChars`.
 */
function fitSanitizedSummaryToBudget(sanitizedSummary: string, budget: number): string | undefined {
  if (budget < 16 || !sanitizedSummary) return undefined;
  let candidate = sanitizedSummary;
  for (let attempt = 0; attempt < 8; attempt += 1) {
    if (candidate.length <= budget && sanitizeSubagentText(candidate) === candidate) {
      return candidate;
    }
    let end = Math.max(0, budget - 1 - attempt * 16);
    if (end < 15) return undefined;
    if (/[\uD800-\uDBFF]/u.test(candidate[end - 1]!)) end -= 1;
    candidate = sanitizeSubagentText(`${sanitizedSummary.slice(0, end)}…`).trim();
  }
  return candidate.length <= budget && sanitizeSubagentText(candidate) === candidate
    ? candidate
    : undefined;
}

export function formatBackgroundStructuredReport(
  summary: string,
  structuredOutput: unknown,
  maxChars: number,
): { readonly report: string; readonly reportTruncated: boolean } {
  const backgroundSafe = redactStructuredOutputValue(structuredOutput, {
    stripAbsolutePaths: true,
    forBackgroundReport: true,
  });
  const compactJson = JSON.stringify(backgroundSafe);
  const byteSize = Buffer.byteLength(compactJson, "utf8");
  const jsonHeader = "Verified structured output (JSON):\n";
  const jsonBlock = `${jsonHeader}${compactJson}`;
  // Pre-sanitize summary BEFORE measuring budgets so expanding redactions
  // (`api_key=1234` -> `api_key=[REDACTED]`, short paths -> `[REDACTED ABSOLUTE PATH]`)
  // can never push the combined report over `maxChars` and trigger mid-JSON slicing.
  const cleanSummary = sanitizeSubagentText(summary.replace(/\0/gu, "")).trim();
  const safeJsonFits =
    jsonBlock.length <= maxChars && sanitizeSubagentText(jsonBlock) === jsonBlock;

  if (safeJsonFits) {
    if (!cleanSummary) {
      return { report: jsonBlock, reportTruncated: false };
    }
    const separator = "\n\n";
    const full = `${cleanSummary}${separator}${jsonBlock}`;
    if (full.length <= maxChars && sanitizeSubagentText(full).length <= maxChars) {
      return { report: full, reportTruncated: false };
    }
    // Trim prose summary first so the schema-verified JSON block stays 100% intact.
    const summaryBudget = maxChars - separator.length - jsonBlock.length;
    const trimmed = fitSanitizedSummaryToBudget(cleanSummary, summaryBudget);
    if (trimmed) {
      const candidate = `${trimmed}${separator}${jsonBlock}`;
      if (candidate.length <= maxChars && sanitizeSubagentText(candidate).length <= maxChars) {
        return { report: candidate, reportTruncated: true };
      }
    }
    return { report: jsonBlock, reportTruncated: true };
  }

  // Never clip JSON mid-object masquerading as valid JSON.
  const omissionNote =
    `Verified structured JSON output (${byteSize.toLocaleString("en-US")} bytes) exceeded the ${maxChars.toLocaleString("en-US")}-character inline background report cap and was omitted rather than truncated mid-JSON.`;
  if (!cleanSummary) {
    return { report: omissionNote.slice(0, maxChars), reportTruncated: true };
  }
  const combined = `${cleanSummary}\n\n${omissionNote}`;
  if (combined.length <= maxChars && sanitizeSubagentText(combined).length <= maxChars) {
    return { report: combined, reportTruncated: true };
  }
  const summaryBudget = Math.max(0, maxChars - omissionNote.length - 2);
  const trimmed = fitSanitizedSummaryToBudget(cleanSummary, summaryBudget);
  if (trimmed) {
    const candidate = `${trimmed}\n\n${omissionNote}`;
    if (candidate.length <= maxChars && sanitizeSubagentText(candidate).length <= maxChars) {
      return { report: candidate, reportTruncated: true };
    }
  }
  return {
    report: omissionNote.slice(0, maxChars),
    reportTruncated: true,
  };
}
