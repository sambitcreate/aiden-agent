// Pure, linear-time OS notification formatter and privacy redaction pipeline.
//
// Modeled on OpenCode PR #70818 and Aiden's subagent notification privacy
// standard: when `previewsEnabled` is false, only the sanitized title and a
// fixed state phrase are emitted. When `previewsEnabled` is true, a bounded
// 8 KB prefix is stripped of bidi/control characters and Markdown syntax,
// scrubbed for high-confidence credentials, collapsed to a single line, and
// clipped cleanly on a word boundary.

import { sanitizeCredentialText } from "../../renderer/shared/subagent-safe-text.js";

/** Maximum prefix scanned per notification field so large outputs stay O(1) bounded. */
export const NOTIFICATION_PREVIEW_MAX_SCAN_CHARS = 8192;
export const NOTIFICATION_TITLE_MAX_CHARS = 80;
export const NOTIFICATION_BODY_MAX_CHARS = 120;

export type NotificationEventCategory =
  | "needs_input"
  | "error"
  | "timed_out"
  | "scheduled_task"
  | "bot_update"
  | "goal_done"
  | "goal_paused";

export interface NotificationPayloadInput {
  readonly title: string;
  readonly body: string;
  readonly category: NotificationEventCategory;
  readonly previewsEnabled: boolean;
  readonly titleFallback?: string;
  readonly maxTitleChars?: number;
  readonly maxBodyChars?: number;
}

export interface FormattedNotificationPayload {
  readonly title: string;
  readonly body: string;
}

// Bidi formatting characters (RLO, LRO, isolates, marks, BOM) that can spoof
// or corrupt desktop notification banners.
const BIDI_CHAR_RE = /[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069\uFEFF]/gu;

function isDisallowedControlCode(code: number): boolean {
  if (code === 0x09 || code === 0x0a || code === 0x0d) return false;
  return code < 0x20 || (code >= 0x7f && code <= 0x9f);
}

/** Fixed state phrase emitted when notification previews are disabled (or body is empty). */
export function fixedNotificationBody(category: NotificationEventCategory): string {
  switch (category) {
    case "needs_input":
      return "Needs your input";
    case "error":
      return "Stopped with an error";
    case "timed_out":
      return "Timed out";
    case "scheduled_task":
    case "bot_update":
    case "goal_done":
    case "goal_paused":
      return "New update in chat";
  }
}

function stripBidiAndControl(text: string): string {
  const withoutBidi = text.replace(BIDI_CHAR_RE, "");
  let out = "";
  for (let i = 0; i < withoutBidi.length; i += 1) {
    const code = withoutBidi.charCodeAt(i);
    if (!isDisallowedControlCode(code)) out += withoutBidi[i];
  }
  return out;
}

function collapseSingleLine(text: string): string {
  return text.replace(/\s+/gu, " ").trim();
}

/**
 * Strip common Markdown constructs in linear time on a bounded prefix so
 * desktop banners show clean prose instead of raw syntax markers.
 */
function stripMarkdownLinear(text: string): string {
  const lines = text.split(/\r?\n/u);
  const cleanedLines: string[] = [];

  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    // Drop fenced code delimiters (```lang or ~~~lang) and horizontal rules.
    if (/^(?:`{3,}|~{3,})[^\n]*$/u.test(trimmed)) continue;
    if (/^(?:[-*_]\s*){3,}$/u.test(trimmed)) continue;

    // Strip leading blockquote markers, ATX headings, and unordered list bullets.
    let line = rawLine.replace(/^\s*(?:>\s?)+/u, "");
    line = line.replace(/^\s*#{1,6}\s+/u, "");
    line = line.replace(/^\s*[-*+]\s+/u, "");
    cleanedLines.push(line);
  }

  let out = cleanedLines.join("\n");

  // Replace Markdown images ![alt](url) -> alt, and links [label](url) -> label.
  out = out.replace(/!\[([^\]]*)\]\([^)\s]*(?:\s+"[^"]*")?\)/gu, "$1");
  out = out.replace(/\[([^\]]+)\]\([^)\s]*(?:\s+"[^"]*")?\)/gu, "$1");

  // Strip inline code backticks while preserving the code text.
  out = out.replace(/`+([^`\n]+)`+/gu, "$1");
  out = out.replace(/`/gu, "");

  // Strip emphasis and strikethrough markers without touching snake_case identifiers.
  out = out.replace(/\*\*([^*\n]+)\*\*/gu, "$1");
  out = out.replace(/~~([^~\n]+)~~/gu, "$1");
  out = out.replace(/(^|[\s([{"'])__([^_\n]+)__(?=$|[\s)\]}"'.,!?;:])/gu, "$1$2");
  out = out.replace(/(^|[\s([{"'])\*([^*\n]+)\*(?=$|[\s)\]}"'.,!?;:])/gu, "$1$2");
  out = out.replace(/(^|[\s([{"'])_([^_\n]+)_(?=$|[\s)\]}"'.,!?;:])/gu, "$1$2");

  return out;
}

/**
 * Clip a single-line string to at most `maxChars` Unicode code points,
 * preferring a word boundary when one is available in the second half of the
 * budget, and appending `"…"` when truncated.
 */
function clipAtWordBoundary(text: string, maxChars: number): string {
  const points = [...text];
  if (points.length <= maxChars) return text;
  if (maxChars <= 1) return "…";

  const limit = maxChars - 1;
  const slice = points.slice(0, limit);
  const nextPoint = points[limit];

  // If the cut lands right before whitespace, the slice already ends on a word boundary.
  if (nextPoint === " ") {
    return `${slice.join("").trimEnd()}…`;
  }

  const lastSpace = slice.lastIndexOf(" ");
  // Prefer a word boundary when it keeps a meaningful prefix (at least half the budget).
  if (lastSpace >= Math.floor(limit / 2)) {
    const prefix = slice.slice(0, lastSpace).join("").trimEnd();
    if (prefix.length > 0) return `${prefix}…`;
  }

  return `${slice.join("").trimEnd()}…`;
}

/** Sanitize a notification title into a clean, bounded single line. */
export function sanitizeNotificationTitle(
  rawTitle: string,
  fallback = "Aiden",
  maxChars = NOTIFICATION_TITLE_MAX_CHARS,
): string {
  const bounded = rawTitle.slice(0, NOTIFICATION_PREVIEW_MAX_SCAN_CHARS);
  const stripped = stripMarkdownLinear(stripBidiAndControl(bounded));
  const cleaned = collapseSingleLine(sanitizeCredentialText(stripped));
  const finalTitle = cleaned || fallback;
  return clipAtWordBoundary(finalTitle, maxChars);
}

/** Format a notification body respecting the `previewsEnabled` privacy gate. */
export function formatNotificationBody(
  rawBody: string,
  category: NotificationEventCategory,
  previewsEnabled: boolean,
  maxChars = NOTIFICATION_BODY_MAX_CHARS,
): string {
  if (!previewsEnabled) {
    return fixedNotificationBody(category);
  }
  const bounded = rawBody.slice(0, NOTIFICATION_PREVIEW_MAX_SCAN_CHARS);
  const noBidi = stripBidiAndControl(bounded);
  const stripped = stripMarkdownLinear(noBidi);
  const scrubbed = sanitizeCredentialText(stripped);
  const singleLine = collapseSingleLine(scrubbed);
  if (!singleLine) {
    return fixedNotificationBody(category);
  }
  return clipAtWordBoundary(singleLine, maxChars);
}

/** Format both title and body for an OS notification banner. */
export function formatNotificationPayload(
  input: NotificationPayloadInput,
): FormattedNotificationPayload {
  return {
    title: sanitizeNotificationTitle(
      input.title,
      input.titleFallback ?? "Aiden",
      input.maxTitleChars ?? NOTIFICATION_TITLE_MAX_CHARS,
    ),
    body: formatNotificationBody(
      input.body,
      input.category,
      input.previewsEnabled,
      input.maxBodyChars ?? NOTIFICATION_BODY_MAX_CHARS,
    ),
  };
}
