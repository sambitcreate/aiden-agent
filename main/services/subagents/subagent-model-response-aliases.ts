// Pure response-model alias parsers for subagent model settings.
// Kept in a lightweight leaf module so startup config validation does not pull
// in subagent-safe-text.ts (entities / unified / remark).

import { isPlainObject } from "../../shared/guards.js";

export const MAX_MODEL_RESPONSE_ALIAS_KEYS = 64;
export const MAX_MODEL_RESPONSE_ALIASES_PER_KEY = 16;
export const MAX_MODEL_RESPONSE_ID_CHARS = 320;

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
export function parseSubagentModelResponseAliasesStrict(value: unknown): Record<string, string[]> {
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
