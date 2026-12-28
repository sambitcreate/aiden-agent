import type { TextQuote, TextQuoteSource } from "./text-quote-delivery";

export const QUOTED_EXCERPTS_OPEN = "<quoted-excerpts>\n";
export const QUOTED_EXCERPTS_CLOSE = "\n</quoted-excerpts>";
const QUOTE_BLOCK_PATTERN =
  /^<quote source="(assistant|user|file)"(?: path="([^"]*)")?(?: truncated="(true)")?>\n([\s\S]*?)\n<\/quote>$/u;

function unescapeXmlAttr(value: string): string {
  return value
    .replace(/&gt;/gu, ">")
    .replace(/&lt;/gu, "<")
    .replace(/&quot;/gu, '"')
    .replace(/&amp;/gu, "&");
}

function unescapeQuoteBody(value: string): string {
  return value.replace(/<\\\//gu, "</");
}

/**
 * Extracts leading `<quoted-excerpts>` blocks serialized by
 * `formatTextQuotesForPrompt` so sent user bubbles can render read-only quote
 * chips above the prompt body. Unrecognized content is returned unchanged.
 */
export function extractLeadingTextQuotes(content: string): {
  quotes: TextQuote[];
  body: string;
} {
  if (!content.startsWith(QUOTED_EXCERPTS_OPEN)) {
    return { quotes: [], body: content };
  }
  const closeIndex = content.indexOf(QUOTED_EXCERPTS_CLOSE, QUOTED_EXCERPTS_OPEN.length);
  if (closeIndex < 0) {
    return { quotes: [], body: content };
  }
  const inner = content.slice(QUOTED_EXCERPTS_OPEN.length, closeIndex);
  const rawBlocks = inner.split("\n</quote>\n");
  const quotes: TextQuote[] = [];
  for (let index = 0; index < rawBlocks.length; index += 1) {
    const raw = index < rawBlocks.length - 1 ? `${rawBlocks[index]}\n</quote>` : rawBlocks[index]!;
    const match = QUOTE_BLOCK_PATTERN.exec(raw);
    if (!match) {
      return { quotes: [], body: content };
    }
    const sourceKind = match[1] as "assistant" | "user" | "file";
    const encodedPath = match[2];
    const truncated = match[3] === "true";
    const text = unescapeQuoteBody(match[4] ?? "");
    if (sourceKind === "file" && !encodedPath) {
      return { quotes: [], body: content };
    }
    const source: TextQuoteSource =
      sourceKind === "file"
        ? { kind: "file", path: unescapeXmlAttr(encodedPath!) }
        : { kind: "message", role: sourceKind };
    quotes.push({
      id: `transcript-quote-${index}`,
      source,
      text,
      ...(truncated ? { truncated: true } : {}),
    });
  }
  if (quotes.length === 0) {
    return { quotes: [], body: content };
  }
  const remainder = content.slice(closeIndex + QUOTED_EXCERPTS_CLOSE.length);
  const body = remainder.startsWith("\n\n")
    ? remainder.slice(2)
    : remainder.startsWith("\n")
      ? remainder.slice(1)
      : remainder;
  return { quotes, body };
}
