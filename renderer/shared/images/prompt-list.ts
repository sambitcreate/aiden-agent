// Helpers for Prompt List batch nodes (1..16 prompt items, each <= 4 KiB). Electron-free.
import { interpolatePromptVariables } from "./prompt-variables.js";
import { IMAGE_WORKFLOW_LIMITS } from "./schema.js";

export const PROMPT_LIST_MIN_ITEMS = 1;
export const PROMPT_LIST_MAX_ITEMS = IMAGE_WORKFLOW_LIMITS.maxPromptListItems;
export const PROMPT_LIST_MAX_ITEM_BYTES = IMAGE_WORKFLOW_LIMITS.maxPromptListItemBytes;

export interface ResolvedPromptList {
  prompts: string[];
  unresolved: string[];
}

const utf8Encoder = new TextEncoder();

export function utf8ByteLength(text: string): number {
  return utf8Encoder.encode(text).byteLength;
}

/** Truncates a string to at most `maxBytes` of UTF-8 without splitting a code point. */
export function truncateUtf8(text: string, maxBytes: number): string {
  if (utf8ByteLength(text) <= maxBytes) return text;
  let result = "";
  let bytes = 0;
  for (const char of text) {
    const charBytes = utf8ByteLength(char);
    if (bytes + charBytes > maxBytes) break;
    result += char;
    bytes += charBytes;
  }
  return result;
}

/** Returns trimmed non-empty prompt items, capped at `PROMPT_LIST_MAX_ITEMS`. */
export function normalizePromptListItems(items: readonly string[]): string[] {
  const result: string[] = [];
  for (const raw of items) {
    const trimmed = raw.trim();
    if (trimmed.length === 0) continue;
    result.push(trimmed);
    if (result.length >= PROMPT_LIST_MAX_ITEMS) break;
  }
  return result;
}

/**
 * Resolves a Prompt List node's items against optional `${varName}` variables,
 * omitting blank items and bounding each resolved prompt to `maxPromptBytes`.
 */
export function resolvePromptList(
  items: readonly string[],
  variables?: Readonly<Record<string, string>>,
): ResolvedPromptList {
  const normalized = normalizePromptListItems(items);
  const prompts: string[] = [];
  const unresolvedSet = new Set<string>();
  const hasVars = variables !== undefined && Object.keys(variables).length > 0;
  for (const item of normalized) {
    if (!hasVars) {
      prompts.push(truncateUtf8(item, IMAGE_WORKFLOW_LIMITS.maxPromptBytes));
      continue;
    }
    const interpolated = interpolatePromptVariables(item, variables);
    for (const missing of interpolated.unresolved) unresolvedSet.add(missing);
    const trimmed = interpolated.text.trim();
    if (trimmed.length > 0) {
      prompts.push(truncateUtf8(trimmed, IMAGE_WORKFLOW_LIMITS.maxPromptBytes));
    }
  }
  return { prompts, unresolved: [...unresolvedSet] };
}

/** Splits pasted text into up to `PROMPT_LIST_MAX_ITEMS` prompt items, each bounded to 4 KiB. */
export function parsePromptListFromText(
  text: string,
  delimiter: "newline" | "blank-line" = "newline",
): string[] {
  const parts = delimiter === "blank-line" ? text.split(/\r?\n\s*\r?\n/u) : text.split(/\r?\n/u);
  return normalizePromptListItems(parts).map((item) => truncateUtf8(item, PROMPT_LIST_MAX_ITEM_BYTES));
}
