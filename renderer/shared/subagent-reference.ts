// Lightweight subagent identifier and message-reference validators.
// Backed only by subagent-safe-text-core.ts and main/shared/guards.ts so main-process
// startup message parsing and chat identity checks never pull in `entities` or `remark`.

import { isRecord } from "../../main/shared/guards.js";
import {
  containsHtmlEntityEscape,
  controlVariants,
  GFM_WWW_AUTOLINK_TRIGGER,
  hasPairedUnderscores,
  mayRequireRendererMarkdownCheck,
  nonMarkdownPolicyIsUnsafe,
  REDACTED_MARKER_TRIGGER,
  settledSanitizeVariant,
  stripGeneratedRedactions,
} from "./subagent-safe-text-core.js";

export const SUBAGENT_RUN_SNAPSHOT_VERSION = 1 as const;
export const MAX_SUBAGENT_RUNS_PER_GENERATION = 8;
export const MAX_SUBAGENT_LABEL_CHARS = 120;

export type SubagentSnapshotRole = "scout" | "planner" | "reviewer" | "implementer";

export type SubagentRunState =
  | "queued"
  | "starting"
  | "running"
  | "completed"
  | "failed"
  | "timed_out"
  | "interrupted";

export const SUBAGENT_TERMINAL_STATES: ReadonlySet<SubagentRunState> = new Set([
  "completed",
  "failed",
  "timed_out",
  "interrupted",
]);

/** Bounded reference copied onto a terminal assistant message. */
export interface SubagentMessageReferenceV1 {
  version: typeof SUBAGENT_RUN_SNAPSHOT_VERSION;
  generationId: string;
  runIds: string[];
  /**
   * New V1 writers include renderer-ready terminal metadata. This remains
   * optional so persisted references written before the metadata was added can
   * still be replayed without a migration.
   */
  items?: SubagentMessageReferenceItemV1[];
  total: number;
  completed: number;
  failed: number;
  timedOut: number;
  interrupted: number;
}

export interface SubagentMessageReferenceItemV1 {
  runId: string;
  label: string;
  role: SubagentSnapshotRole;
  state: Exclude<SubagentRunState, "queued" | "starting" | "running">;
}

const ROLES = new Set<SubagentSnapshotRole>(["scout", "planner", "reviewer", "implementer"]);
const SAFE_ID = /^[A-Za-z0-9._:-]+$/u;
const IDENTIFIER_ENCODING_SEPARATOR = /[._:-]/u;
const IDENTIFIER_ENCODING_SEPARATORS = /[._:-]/gu;
const MAX_IDENTIFIER_ENCODING_SLICES = 512;
const NON_INTRAWORD_UNDERSCORES = /(?:^|(?<=[._:-]))_+|_+(?=$|[._:-])/gu;

function nonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function hasControl(value: string, allowNewlines: boolean): boolean {
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (allowNewlines && (code === 10 || code === 13)) continue;
    if (code <= 31 || (code >= 127 && code <= 159) || code === 0x2028 || code === 0x2029) {
      return true;
    }
  }
  return false;
}

function isSafeNonMarkdownIdentifierText(value: string): boolean {
  if (settledSanitizeVariant(value, true) !== value) return false;
  if (nonMarkdownPolicyIsUnsafe(value, true)) return false;
  if (REDACTED_MARKER_TRIGGER.test(value)) {
    const stripped = stripGeneratedRedactions(value);
    if (stripped !== value && nonMarkdownPolicyIsUnsafe(stripped, true)) return false;
  }
  if (hasPairedUnderscores(value)) {
    const withoutBoundaryUnderscores = value.replace(NON_INTRAWORD_UNDERSCORES, "");
    if (withoutBoundaryUnderscores !== value) {
      if (nonMarkdownPolicyIsUnsafe(withoutBoundaryUnderscores, true)) return false;
      if (REDACTED_MARKER_TRIGGER.test(withoutBoundaryUnderscores)) {
        const stripped = stripGeneratedRedactions(withoutBoundaryUnderscores);
        if (stripped !== withoutBoundaryUnderscores && nonMarkdownPolicyIsUnsafe(stripped, true)) {
          return false;
        }
      }
    }
    const withoutAllUnderscores = value.replace(/_/gu, "");
    if (withoutAllUnderscores !== value) {
      if (nonMarkdownPolicyIsUnsafe(withoutAllUnderscores, true)) return false;
      if (REDACTED_MARKER_TRIGGER.test(withoutAllUnderscores)) {
        const stripped = stripGeneratedRedactions(withoutAllUnderscores);
        if (stripped !== withoutAllUnderscores && nonMarkdownPolicyIsUnsafe(stripped, true)) {
          return false;
        }
      }
    }
  }
  if (GFM_WWW_AUTOLINK_TRIGGER.test(value)) {
    if (nonMarkdownPolicyIsUnsafe(`http://${value}`, true)) return false;
  }
  return true;
}

function identifierEncodingSlicesAreSafe(value: string): boolean {
  const starts = [0];
  const ends = [value.length];
  for (let index = 0; index < value.length; index += 1) {
    if (!IDENTIFIER_ENCODING_SEPARATOR.test(value[index]!)) continue;
    if (index > 0) ends.push(index);
    if (index + 1 < value.length) starts.push(index + 1);
  }

  const seen = new Set<string>([value]);
  let checked = 0;
  for (const start of starts) {
    for (const end of ends) {
      if (end <= start || (start === 0 && end === value.length) || end - start < 8) continue;
      checked += 1;
      if (checked > MAX_IDENTIFIER_ENCODING_SLICES) return false;
      const slice = value.slice(start, end);
      if (!seen.has(slice)) {
        if (!isSafeNonMarkdownIdentifierText(slice)) return false;
        seen.add(slice);
      }
      const compact = slice.replace(IDENTIFIER_ENCODING_SEPARATORS, "");
      if (compact.length >= 8 && !seen.has(compact)) {
        if (!isSafeNonMarkdownIdentifierText(compact)) return false;
        seen.add(compact);
      }
    }
  }
  const compact = value.replace(IDENTIFIER_ENCODING_SEPARATORS, "");
  if (compact.length >= 8 && !seen.has(compact)) {
    if (!isSafeNonMarkdownIdentifierText(compact)) return false;
  }
  return true;
}

/**
 * Shared privacy and syntax boundary for every identifier that can be
 * persisted in child history or reflected to a renderer.
 */
export function isSafeSubagentIdentifier(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value.length <= 160 &&
    value.normalize("NFKC") === value &&
    SAFE_ID.test(value) &&
    isSafeNonMarkdownIdentifierText(value) &&
    identifierEncodingSlicesAreSafe(value)
  );
}

function safeReferenceLabel(value: unknown, maximum: number): value is string {
  if (
    typeof value !== "string" ||
    value.trim().length === 0 ||
    value.length > maximum ||
    hasControl(value, false)
  ) {
    return false;
  }
  // Fail closed on HTML entity escapes or Markdown-sensitive syntax so
  // synchronous stored-message reads remain safe without loading `entities` or `remark`.
  if (containsHtmlEntityEscape(value) || mayRequireRendererMarkdownCheck(value)) {
    return false;
  }
  const { hadControls, spaced } = controlVariants(value);
  if (hadControls || spaced !== value) return false;
  return settledSanitizeVariant(spaced, true) === value && !nonMarkdownPolicyIsUnsafe(value, true);
}

export function parseSubagentMessageReferenceV1(
  value: unknown,
): SubagentMessageReferenceV1 | undefined {
  if (!isRecord(value)) return undefined;
  const keys = Object.keys(value);
  const legacyKeys = [
    "version",
    "generationId",
    "runIds",
    "total",
    "completed",
    "failed",
    "timedOut",
    "interrupted",
  ];
  const enriched = keys.length === legacyKeys.length + 1 && "items" in value;
  if (
    (keys.length !== legacyKeys.length && !enriched) ||
    !legacyKeys.every((key) => key in value) ||
    keys.some((key) => !legacyKeys.includes(key) && key !== "items") ||
    value.version !== SUBAGENT_RUN_SNAPSHOT_VERSION ||
    !isSafeSubagentIdentifier(value.generationId) ||
    !Array.isArray(value.runIds) ||
    value.runIds.length < 1 ||
    value.runIds.length > MAX_SUBAGENT_RUNS_PER_GENERATION ||
    value.runIds.some((runId) => !isSafeSubagentIdentifier(runId)) ||
    new Set(value.runIds).size !== value.runIds.length ||
    !nonNegativeInteger(value.total) ||
    !nonNegativeInteger(value.completed) ||
    !nonNegativeInteger(value.failed) ||
    !nonNegativeInteger(value.timedOut) ||
    !nonNegativeInteger(value.interrupted)
  ) {
    return undefined;
  }
  const total =
    (value.completed as number) +
    (value.failed as number) +
    (value.timedOut as number) +
    (value.interrupted as number);
  if (value.total !== value.runIds.length || total !== value.total) return undefined;

  let items: SubagentMessageReferenceItemV1[] | undefined;
  if (enriched) {
    if (!Array.isArray(value.items) || value.items.length !== value.runIds.length) return undefined;
    const parsedItems: SubagentMessageReferenceItemV1[] = [];
    for (let index = 0; index < value.items.length; index += 1) {
      const item = value.items[index];
      if (
        !isRecord(item) ||
        Object.keys(item).length !== 4 ||
        !["runId", "label", "role", "state"].every((key) => key in item) ||
        !isSafeSubagentIdentifier(item.runId) ||
        item.runId !== value.runIds[index] ||
        !safeReferenceLabel(item.label, MAX_SUBAGENT_LABEL_CHARS) ||
        typeof item.role !== "string" ||
        !ROLES.has(item.role as SubagentSnapshotRole) ||
        typeof item.state !== "string" ||
        !SUBAGENT_TERMINAL_STATES.has(item.state as SubagentRunState)
      ) {
        return undefined;
      }
      parsedItems.push({
        runId: item.runId,
        label: item.label,
        role: item.role as SubagentSnapshotRole,
        state: item.state as SubagentMessageReferenceItemV1["state"],
      });
    }
    const itemCounts = {
      completed: parsedItems.filter(({ state }) => state === "completed").length,
      failed: parsedItems.filter(({ state }) => state === "failed").length,
      timedOut: parsedItems.filter(({ state }) => state === "timed_out").length,
      interrupted: parsedItems.filter(({ state }) => state === "interrupted").length,
    };
    if (
      itemCounts.completed !== value.completed ||
      itemCounts.failed !== value.failed ||
      itemCounts.timedOut !== value.timedOut ||
      itemCounts.interrupted !== value.interrupted
    ) {
      return undefined;
    }
    items = parsedItems;
  }

  return {
    version: SUBAGENT_RUN_SNAPSHOT_VERSION,
    generationId: value.generationId,
    runIds: [...(value.runIds as string[])],
    ...(items ? { items } : {}),
    total: value.total,
    completed: value.completed,
    failed: value.failed,
    timedOut: value.timedOut,
    interrupted: value.interrupted,
  };
}
