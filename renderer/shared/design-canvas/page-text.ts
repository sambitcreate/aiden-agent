// One sanitizer for page-reported strings (design mode v2 Phase 4a, S149).
// Selectors, text, component and owner names and font families end up in a
// one-line clipboard reference, a prompt block and tool output, so a line
// separator, a newline or a bidi override in any of them could fake a line or
// hide text. This keeps them single-line and bounded.

/** Longer raw strings are cut to this before cleaning, so a hostile megabyte costs a bounded amount. */
const RAW_CHARS = 8192;

/**
 * `value` as one bounded line: every whitespace run squashed to one space,
 * every other control (Cc) and format (Cf) character removed, squashed again,
 * trimmed, then clipped at a surrogate boundary to `cap` and trimmed at the
 * end again. Null for a non-string.
 */
export function pageText(value: unknown, cap: number): string | null {
  if (typeof value !== "string") return null;
  const raw = clip(value, RAW_CHARS);
  const cleaned = raw
    .replace(/\s+/gu, " ")
    .replace(/[\p{Cc}\p{Cf}]/gu, "")
    .replace(/\s+/gu, " ")
    .trim();
  return clip(cleaned, Math.max(0, cap)).trimEnd();
}

/** At most `cap` code units; a cut that would split a surrogate pair falls before it. */
function clip(value: string, cap: number): string {
  if (value.length <= cap) return value;
  let end = cap;
  const high = value.charCodeAt(end - 1);
  if (end > 0 && high >= 0xd800 && high <= 0xdbff) end -= 1;
  return value.slice(0, end);
}
