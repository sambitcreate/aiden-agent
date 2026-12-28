// Lightweight subagent identifier and message-reference validators.
// Backed only by subagent-safe-text-core.ts and main/shared/guards.ts so main-process
// startup message parsing and chat identity checks never pull in `entities` or `remark`.

import { hasExactKeys, isRecord } from "../../main/shared/guards.js";
import {
  controlVariants,
  GFM_WWW_AUTOLINK_TRIGGER,
  hasPairedUnderscores,
  HTML_ENTITY_ESCAPE,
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

export const SUBAGENT_SNAPSHOT_ROLES: ReadonlySet<SubagentSnapshotRole> = new Set([
  "scout",
  "planner",
  "reviewer",
  "implementer",
]);
const SAFE_ID = /^[A-Za-z0-9._:-]+$/u;
const IDENTIFIER_ENCODING_SEPARATORS = /[._:-]/gu;
const MAX_IDENTIFIER_ENCODING_SLICES = 512;
const NON_INTRAWORD_UNDERSCORES = /(?:^|(?<=[._:-]))_+|_+(?=$|[._:-])/gu;
const DISALLOWED_REFERENCE_LABEL_MARKDOWN = /!\[|\$\$|\$[^$]+\$|\][([]/u;
const INLINE_MARKDOWN_FORMATTING = /<[^>]*>|[*_`~\\]/gu;
const GFM_WWW_AUTOLINK_PREFIX = /\b(?=www\.)/giu;

export function nonNegativeSubagentInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

export function hasSubagentControlChar(value: string, allowNewlines: boolean): boolean {
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (allowNewlines && (code === 10 || code === 13)) continue;
    if (code <= 31 || (code >= 127 && code <= 159) || code === 0x2028 || code === 0x2029) {
      return true;
    }
  }
  return false;
}

function identifierCandidateIsUnsafe(candidate: string): boolean {
  if (nonMarkdownPolicyIsUnsafe(candidate, true)) return true;
  if (REDACTED_MARKER_TRIGGER.test(candidate)) {
    const stripped = stripGeneratedRedactions(candidate);
    if (stripped !== candidate && nonMarkdownPolicyIsUnsafe(stripped, true)) return true;
  }
  return false;
}

function isSafeCoreSubagentText(value: string): boolean {
  const { hadControls, spaced } = controlVariants(value);
  if (hadControls || spaced !== value) return false;
  if (settledSanitizeVariant(spaced, true) !== value || identifierCandidateIsUnsafe(value)) {
    return false;
  }
  if (!mayRequireRendererMarkdownCheck(value)) return true;
  if (hasPairedUnderscores(value)) {
    const stripped = value.replace(NON_INTRAWORD_UNDERSCORES, "");
    if (stripped !== value && identifierCandidateIsUnsafe(stripped)) return false;
  }
  const plain = value.replace(INLINE_MARKDOWN_FORMATTING, "");
  if (plain !== value && identifierCandidateIsUnsafe(plain)) return false;
  return !(
    GFM_WWW_AUTOLINK_TRIGGER.test(value) &&
    nonMarkdownPolicyIsUnsafe(value.replace(GFM_WWW_AUTOLINK_PREFIX, "http://"), true)
  );
}

function identifierEncodingSlicesAreSafe(value: string): boolean {
  const starts = [0];
  const ends = [value.length];
  for (let index = 0; index < value.length; index += 1) {
    if (!"._:-".includes(value[index]!)) continue;
    if (index > 0) ends.push(index);
    if (index + 1 < value.length) starts.push(index + 1);
  }

  const seen = new Set<string>([value]);
  const check = (candidate: string) => {
    if (seen.has(candidate)) return true;
    seen.add(candidate);
    return isSafeCoreSubagentText(candidate);
  };
  let checked = 0;
  for (const start of starts) {
    for (const end of ends) {
      if (end <= start || (start === 0 && end === value.length) || end - start < 8) continue;
      if ((checked += 1) > MAX_IDENTIFIER_ENCODING_SLICES) return false;
      const slice = value.slice(start, end);
      if (!check(slice)) return false;
      const compact = slice.replace(IDENTIFIER_ENCODING_SEPARATORS, "");
      if (compact.length >= 8 && !check(compact)) return false;
    }
  }
  const compact = value.replace(IDENTIFIER_ENCODING_SEPARATORS, "");
  return compact.length < 8 || check(compact);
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
    isSafeCoreSubagentText(value) &&
    identifierEncodingSlicesAreSafe(value)
  );
}

function safeReferenceLabel(value: unknown, maximum: number): value is string {
  return (
    typeof value === "string" &&
    value.trim().length > 0 &&
    value.length <= maximum &&
    !hasSubagentControlChar(value, false) &&
    !HTML_ENTITY_ESCAPE.test(value) &&
    !DISALLOWED_REFERENCE_LABEL_MARKDOWN.test(value) &&
    isSafeCoreSubagentText(value)
  );
}

const REQUIRED_REFERENCE_KEYS = [
  "version",
  "generationId",
  "runIds",
  "total",
  "completed",
  "failed",
  "timedOut",
  "interrupted",
] as const;
const OPTIONAL_REFERENCE_KEYS = ["items"] as const;

export function parseSubagentMessageReferenceV1(
  value: unknown,
): SubagentMessageReferenceV1 | undefined {
  if (!isRecord(value) || !hasExactKeys(value, REQUIRED_REFERENCE_KEYS, OPTIONAL_REFERENCE_KEYS)) {
    return undefined;
  }
  const { version, generationId, runIds, total, completed, failed, timedOut, interrupted } = value;
  if (
    version !== SUBAGENT_RUN_SNAPSHOT_VERSION ||
    !isSafeSubagentIdentifier(generationId) ||
    !Array.isArray(runIds) ||
    runIds.length < 1 ||
    runIds.length > MAX_SUBAGENT_RUNS_PER_GENERATION ||
    runIds.some((runId) => !isSafeSubagentIdentifier(runId)) ||
    new Set(runIds).size !== runIds.length ||
    !nonNegativeSubagentInteger(total) ||
    !nonNegativeSubagentInteger(completed) ||
    !nonNegativeSubagentInteger(failed) ||
    !nonNegativeSubagentInteger(timedOut) ||
    !nonNegativeSubagentInteger(interrupted) ||
    total !== runIds.length ||
    completed + failed + timedOut + interrupted !== total
  ) {
    return undefined;
  }

  let items: SubagentMessageReferenceItemV1[] | undefined;
  if ("items" in value) {
    if (!Array.isArray(value.items) || value.items.length !== runIds.length) return undefined;
    const parsedItems: SubagentMessageReferenceItemV1[] = [];
    const counts = { completed: 0, failed: 0, timed_out: 0, interrupted: 0 };
    for (let index = 0; index < value.items.length; index += 1) {
      const item = value.items[index];
      if (
        !isRecord(item) ||
        !hasExactKeys(item, ["runId", "label", "role", "state"]) ||
        !isSafeSubagentIdentifier(item.runId) ||
        item.runId !== runIds[index] ||
        !safeReferenceLabel(item.label, MAX_SUBAGENT_LABEL_CHARS) ||
        typeof item.role !== "string" ||
        !SUBAGENT_SNAPSHOT_ROLES.has(item.role as SubagentSnapshotRole) ||
        typeof item.state !== "string" ||
        !SUBAGENT_TERMINAL_STATES.has(item.state as SubagentRunState)
      ) {
        return undefined;
      }
      const state = item.state as SubagentMessageReferenceItemV1["state"];
      counts[state] += 1;
      parsedItems.push({
        runId: item.runId,
        label: item.label,
        role: item.role as SubagentSnapshotRole,
        state,
      });
    }
    if (
      counts.completed !== completed ||
      counts.failed !== failed ||
      counts.timed_out !== timedOut ||
      counts.interrupted !== interrupted
    ) {
      return undefined;
    }
    items = parsedItems;
  }

  return {
    version: SUBAGENT_RUN_SNAPSHOT_VERSION,
    generationId,
    runIds: [...(runIds as string[])],
    ...(items ? { items } : {}),
    total,
    completed,
    failed,
    timedOut,
    interrupted,
  };
}
