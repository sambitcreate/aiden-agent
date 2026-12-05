// Strict Response-Model ID Verification for Subagents (Track C, Slice C3).
//
// Strictly Electron-free with zero external dependencies so Electron main and
// `packages/cli` execute the exact same verification logic synchronously on
// assistant `message_end` BEFORE recording usage or executing any tool call.
//
// Rules:
// - Never uses regex, glob, substring, or case-folding on `modelResponseAliases`.
// - Missing/blank observed `message.model` fails closed on non-error/non-aborted turns.
// - Safe display copy sanitizes control/bidi chars and caps IDs to <= 160 chars;
//   never includes raw HTTP headers, URLs, credentials, or response payloads.

import { isPlainObject } from "../../shared/guards.js";
import { sanitizeSubagentText } from "../../../renderer/shared/subagent-safe-text.js";

export const MAX_MODEL_RESPONSE_ALIAS_KEYS = 64;
export const MAX_MODEL_RESPONSE_ALIASES_PER_KEY = 16;
export const MAX_MODEL_RESPONSE_ID_CHARS = 320;
export const MAX_VERIFICATION_DISPLAY_ID_CHARS = 160;

const FORBIDDEN_RECORD_KEYS = new Set<string>(["__proto__", "constructor", "prototype"]);
const SAFE_MODEL_ID_CHARS = /^[^\p{Cc}\p{Cf}\p{Zl}\p{Zp}]+$/u;
const MODEL_KEY_SHAPE = /^[^/]+\/.+$/u;

export function isValidResponseAliasKey(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= 3 &&
    value.length <= MAX_MODEL_RESPONSE_ID_CHARS &&
    value.trim() === value &&
    SAFE_MODEL_ID_CHARS.test(value) &&
    MODEL_KEY_SHAPE.test(value) &&
    !FORBIDDEN_RECORD_KEYS.has(value)
  );
}

export function isValidResponseAliasValue(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= 1 &&
    value.length <= MAX_MODEL_RESPONSE_ID_CHARS &&
    value.trim() === value &&
    !value.includes("*") &&
    SAFE_MODEL_ID_CHARS.test(value)
  );
}

/**
 * Strict server-side parser for `settings:setSubagentModels`.
 * Rejects prototype-pollution keys, invalid types, wildcards, control/bidi chars, and out-of-bounds maps.
 */
export function parseSubagentModelResponseAliasesStrict(
  value: unknown,
): Record<string, string[]> {
  if (!isPlainObject(value)) {
    throw new Error("modelResponseAliases must be a plain object.");
  }
  for (const ownKey of Object.getOwnPropertyNames(value)) {
    if (FORBIDDEN_RECORD_KEYS.has(ownKey)) {
      throw new Error("modelResponseAliases contains a disallowed key.");
    }
  }
  const entries = Object.entries(value);
  if (entries.length > MAX_MODEL_RESPONSE_ALIAS_KEYS) {
    throw new Error(
      `modelResponseAliases supports at most ${MAX_MODEL_RESPONSE_ALIAS_KEYS} model keys.`,
    );
  }
  const result: Record<string, string[]> = {};
  for (const [key, rawAliases] of entries) {
    if (!isValidResponseAliasKey(key)) {
      throw new Error("modelResponseAliases contains an invalid provider/model key.");
    }
    if (!Array.isArray(rawAliases)) {
      throw new Error(`modelResponseAliases["${key}"] must be a list of response model IDs.`);
    }
    if (rawAliases.length === 0 || rawAliases.length > MAX_MODEL_RESPONSE_ALIASES_PER_KEY) {
      throw new Error(
        `modelResponseAliases["${key}"] must contain 1..${MAX_MODEL_RESPONSE_ALIASES_PER_KEY} IDs.`,
      );
    }
    const deduped: string[] = [];
    const seen = new Set<string>();
    for (const alias of rawAliases) {
      if (typeof alias === "string" && alias.includes("*")) {
        throw new Error(
          `modelResponseAliases["${key}"] must use exact response model IDs without wildcards.`,
        );
      }
      if (!isValidResponseAliasValue(alias)) {
        throw new Error(`modelResponseAliases["${key}"] contains an invalid response model ID.`);
      }
      if (!seen.has(alias)) {
        seen.add(alias);
        deduped.push(alias);
      }
    }
    result[key] = deduped;
  }
  return result;
}

/** Lenient parser for persisted settings.json reads. */
export function parseSubagentModelResponseAliasesLenient(
  value: unknown,
): Record<string, string[]> | undefined {
  if (!isPlainObject(value)) return undefined;
  const result: Record<string, string[]> = {};
  let keyCount = 0;
  for (const [key, rawAliases] of Object.entries(value)) {
    if (keyCount >= MAX_MODEL_RESPONSE_ALIAS_KEYS) break;
    if (!isValidResponseAliasKey(key) || !Array.isArray(rawAliases)) continue;
    const deduped: string[] = [];
    const seen = new Set<string>();
    for (const alias of rawAliases) {
      if (deduped.length >= MAX_MODEL_RESPONSE_ALIASES_PER_KEY) break;
      if (!isValidResponseAliasValue(alias) || seen.has(alias)) continue;
      seen.add(alias);
      deduped.push(alias);
    }
    if (deduped.length > 0) {
      result[key] = deduped;
      keyCount += 1;
    }
  }
  return Object.keys(result).length > 0 ? result : undefined;
}

export function sanitizeVerificationModelDisplay(value: unknown): string {
  if (typeof value !== "string") return "(missing)";
  const cleaned = sanitizeSubagentText(value)
    .replace(/\s+/gu, " ")
    .trim();
  if (!cleaned) return "(empty)";
  if (cleaned.length <= MAX_VERIFICATION_DISPLAY_ID_CHARS) return cleaned;
  return `${cleaned.slice(0, MAX_VERIFICATION_DISPLAY_ID_CHARS - 1)}…`;
}

export interface VerifySubagentResponseModelInput {
  readonly expectedProviderId: string;
  readonly expectedModelId: string;
  readonly observedModel: unknown;
  readonly aliases?: Readonly<Record<string, readonly string[]>>;
}

export type SubagentResponseModelVerificationResult =
  | { readonly ok: true }
  | {
      readonly ok: false;
      readonly code: "model_verification_failed";
      readonly expected: string;
      readonly observed: string;
      readonly message: string;
    };

export class SubagentModelVerificationError extends Error {
  readonly code = "model_verification_failed" as const;
  readonly expected: string;
  readonly observed: string;

  constructor(input: {
    readonly expected: string;
    readonly observed: string;
    readonly message: string;
  }) {
    super(input.message);
    this.name = "SubagentModelVerificationError";
    this.expected = input.expected;
    this.observed = input.observed;
  }
}

/**
 * Strictly verify the provider-reported `AssistantMessage.model` against the
 * host-resolved expected model.
 *
 * Allowed exact case-sensitive matches ONLY:
 * 1. `observed === expectedModelId`
 * 2. `observed === "${expectedProviderId}/${expectedModelId}"`
 * 3. If `expectedModelId` itself contains `/` (e.g. OpenRouter `anthropic/claude-sonnet-4-6`),
 *    exact leaf match `observed === expectedModelId.slice(expectedModelId.lastIndexOf("/") + 1)`
 * 4. Exact case-sensitive entry in `aliases["${expectedProviderId}/${expectedModelId}"]`
 *
 * Missing/blank observed IDs fail closed.
 */
export function verifySubagentResponseModel(
  input: VerifySubagentResponseModelInput,
): SubagentResponseModelVerificationResult {
  const expectedKey = `${input.expectedProviderId}/${input.expectedModelId}`;
  const expectedDisplay = sanitizeVerificationModelDisplay(expectedKey);
  if (typeof input.observedModel !== "string" || !input.observedModel.trim()) {
    const observedDisplay = sanitizeVerificationModelDisplay(input.observedModel);
    return {
      ok: false,
      code: "model_verification_failed",
      expected: expectedDisplay,
      observed: observedDisplay,
      message: `Subagent response model verification failed: expected ${expectedDisplay}, but provider returned ${observedDisplay}.`,
    };
  }

  const observed = input.observedModel.trim();
  const exactAllowed = new Set<string>([input.expectedModelId, expectedKey]);
  const slashIndex = input.expectedModelId.lastIndexOf("/");
  if (slashIndex > 0 && slashIndex < input.expectedModelId.length - 1) {
    exactAllowed.add(input.expectedModelId.slice(slashIndex + 1));
  }
  if (
    input.aliases &&
    Object.prototype.hasOwnProperty.call(input.aliases, expectedKey)
  ) {
    const configured = input.aliases[expectedKey];
    if (Array.isArray(configured)) {
      for (const alias of configured) {
        if (typeof alias === "string" && alias.length > 0) {
          exactAllowed.add(alias);
        }
      }
    }
  }

  if (exactAllowed.has(observed)) {
    return { ok: true };
  }

  const observedDisplay = sanitizeVerificationModelDisplay(observed);
  return {
    ok: false,
    code: "model_verification_failed",
    expected: expectedDisplay,
    observed: observedDisplay,
    message: `Subagent response model verification failed: expected ${expectedDisplay}, but provider returned ${observedDisplay}.`,
  };
}
