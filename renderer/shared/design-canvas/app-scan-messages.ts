// The canvas's parsers for the two request-only replies the live app bridge
// gained in design mode v2 Phase 5a: `tokens` (the root's CSS custom
// properties, S217) and `scanned` (the visible elements' grouped values,
// S223). See `tokens-core-source.ts` and `scan-core-source.ts` in main for the
// page side.
//
// The page runs first and can post anything (S11, S149): every field is
// checked and bounded, values go through the same parsers the inspector
// uses, anything malformed is dropped, and a reply carries no frame id —
// which frame answered is the canvas's own knowledge (S223).

import {
  alwaysOnScanValue,
  SCAN_PROPERTIES,
  scanPx,
  tokenColorToHex,
  SCAN_PROPERTY_CLASS,
  type AppCssVar,
  type ScanExample,
  type ScanGroup,
  type ScanProperty,
} from "./design-tokens.js";
import { parseInspectRect } from "./inspect-values.js";
import { pageText } from "./page-text.js";

export const APP_SCAN_LIMITS = {
  vars: 400,
  varValue: 200,
  groups: 300,
  examples: 3,
  elements: 1500,
  count: 1500,
  value: 64,
  selector: 300,
  tag: 64,
  text: 80,
  requestId: 128,
  /** Raw entries looked at before giving up, so a hostile array costs a bounded amount. */
  rawEntries: 2000,
} as const;

export type AppTokensReply = {
  type: "tokens";
  requestId: string;
  rootFontSize: number;
  vars: AppCssVar[];
  truncated: boolean;
};
export type AppScanReply = {
  type: "scanned";
  requestId: string;
  groups: ScanGroup[];
  elements: number;
  truncated: boolean;
};

const VAR_NAME = /^--[A-Za-z0-9_-]{1,98}$/u;
const PROPERTIES = new Set<string>(SCAN_PROPERTIES);

function requestIdOf(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 && value.length <= APP_SCAN_LIMITS.requestId
    ? value
    : null;
}

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/** `tokens` {requestId, rootFontSize, vars, truncated}: null without a request id or a vars list. */
export function parseAppTokensReply(raw: Record<string, unknown>): AppTokensReply | null {
  const requestId = requestIdOf(raw.requestId);
  if (!requestId || !Array.isArray(raw.vars)) return null;
  const vars: AppCssVar[] = [];
  const seen = new Set<string>();
  let truncated = raw.truncated === true;
  const length = Math.min(raw.vars.length, APP_SCAN_LIMITS.rawEntries);
  if (raw.vars.length > length) truncated = true;
  for (let index = 0; index < length; index += 1) {
    const entry = record(raw.vars[index]);
    if (
      !entry ||
      typeof entry.name !== "string" ||
      !VAR_NAME.test(entry.name) ||
      seen.has(entry.name)
    )
      continue;
    const value = pageText(entry.value, APP_SCAN_LIMITS.varValue);
    if (!value) continue;
    if (vars.length >= APP_SCAN_LIMITS.vars) {
      truncated = true;
      break;
    }
    seen.add(entry.name);
    vars.push({ name: entry.name, value });
  }
  const size = raw.rootFontSize;
  const rootFontSize =
    typeof size === "number" && Number.isFinite(size) && size >= 1 && size <= 200 ? size : 16;
  return { type: "tokens", requestId, rootFontSize, vars, truncated };
}

/** A group's value through the inspector's parsers: `<n>px` for lengths, hex for colours; null when it doesn't parse or is always on. */
function scanValue(property: ScanProperty, value: unknown): string | null {
  if (typeof value !== "string" || value.length > APP_SCAN_LIMITS.value) return null;
  if (alwaysOnScanValue(property, value)) return null;
  if (SCAN_PROPERTY_CLASS[property] === "color") return tokenColorToHex(value);
  const px = scanPx(value);
  return px === null || px <= 0 ? null : `${px}px`;
}

function parseExample(value: unknown): ScanExample | null {
  const raw = record(value);
  if (!raw) return null;
  const selector = pageText(raw.selector, APP_SCAN_LIMITS.selector);
  const tag = pageText(raw.tag, APP_SCAN_LIMITS.tag);
  const rect = parseInspectRect(raw.rect);
  if (!selector || !tag || !/^[a-z][a-z0-9-]*$/u.test(tag) || !rect) return null;
  return { selector, tag, text: pageText(raw.text, APP_SCAN_LIMITS.text) ?? "", rect };
}

/** `scanned` {requestId, groups, elements, truncated}: the first 300 valid groups, 3 valid examples each. */
export function parseScanReply(raw: Record<string, unknown>): AppScanReply | null {
  const requestId = requestIdOf(raw.requestId);
  if (!requestId || !Array.isArray(raw.groups)) return null;
  let truncated = raw.truncated === true;
  const merged = new Map<string, ScanGroup>();
  const length = Math.min(raw.groups.length, APP_SCAN_LIMITS.rawEntries);
  if (raw.groups.length > length) truncated = true;
  for (let index = 0; index < length; index += 1) {
    const entry = record(raw.groups[index]);
    if (!entry || typeof entry.property !== "string" || !PROPERTIES.has(entry.property)) continue;
    const property = entry.property as ScanProperty;
    const value = scanValue(property, entry.value);
    const count = entry.count;
    if (!value || typeof count !== "number" || !Number.isFinite(count) || count < 1) continue;
    const key = `${property}\u0000${value}`;
    let group = merged.get(key);
    if (!group) {
      if (merged.size >= APP_SCAN_LIMITS.groups) {
        truncated = true;
        continue;
      }
      group = { property, value, count: 0, examples: [] };
      merged.set(key, group);
    }
    group.count = Math.min(APP_SCAN_LIMITS.count, group.count + Math.floor(count));
    if (Array.isArray(entry.examples)) {
      for (const item of entry.examples.slice(0, 16)) {
        if (group.examples.length >= APP_SCAN_LIMITS.examples) break;
        const example = parseExample(item);
        if (example) group.examples.push(example);
      }
    }
  }
  const elements =
    typeof raw.elements === "number" && Number.isFinite(raw.elements)
      ? Math.max(0, Math.min(APP_SCAN_LIMITS.elements, Math.floor(raw.elements)))
      : 0;
  return { type: "scanned", requestId, groups: [...merged.values()], elements, truncated };
}
