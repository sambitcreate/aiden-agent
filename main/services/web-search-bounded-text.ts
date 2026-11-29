/** Shared result-text bounding for the Gemini, Parallel MCP and Perplexity web-search cores. */

const CONTROL_CHARACTERS_GLOBAL = /\p{Cc}/gu;

function utf8ByteLength(value: string): number {
  return new TextEncoder().encode(value).byteLength;
}

function sliceUtf8(value: string, maximum: number): string {
  if (utf8ByteLength(value) <= maximum) return value;
  let result = "";
  let used = 0;
  for (const character of value) {
    const bytes = utf8ByteLength(character);
    if (used + bytes > maximum) break;
    result += character;
    used += bytes;
  }
  return result;
}

/**
 * Provider text as one line: control characters and whitespace runs become
 * single spaces, trimmed, and cut at a whole character within `maximum` UTF-8
 * bytes. Anything that is not a string becomes "".
 */
export function boundedText(value: unknown, maximum: number): string {
  if (typeof value !== "string") return "";
  const normalized = value.replace(CONTROL_CHARACTERS_GLOBAL, " ").replace(/\s+/gu, " ").trim();
  return sliceUtf8(normalized, maximum);
}
