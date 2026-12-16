import { ComposerDeliveryRegistry } from "./composer-delivery";

export const MAX_QUOTES_PER_MESSAGE = 10;
export const MAX_QUOTE_EXCERPT_CHARS = 8_000;
export const MAX_QUOTES_TOTAL_BYTES = 128 * 1024;
export const TEXT_QUOTE_TRUNCATION_MARKER = "… [truncated]";

export type TextQuoteSource =
  | {
      kind: "message";
      role: "assistant" | "user";
      messageId?: string;
    }
  | {
      kind: "file";
      path: string;
    };

export interface TextQuoteInput {
  source: TextQuoteSource;
  text: string;
}

export interface TextQuote {
  id: string;
  source: TextQuoteSource;
  text: string;
  truncated?: boolean;
}

export type MaterializeTextQuoteResult =
  | {
      accepted: true;
      quote: TextQuote;
      quotes: TextQuote[];
      duplicate: boolean;
    }
  | {
      accepted: false;
      reason: "empty" | "limit" | "budget";
    };

const utf8Encoder = new TextEncoder();

export function normalizeQuotedText(raw: string): { text: string; truncated: boolean } {
  const normalized = raw.replace(/\r\n?/gu, "\n").trim();
  if (!normalized) return { text: "", truncated: false };
  if (normalized.length <= MAX_QUOTE_EXCERPT_CHARS) {
    return { text: normalized, truncated: false };
  }
  const suffix = normalized.includes("\n")
    ? `\n${TEXT_QUOTE_TRUNCATION_MARKER}`
    : ` ${TEXT_QUOTE_TRUNCATION_MARKER}`;
  const budget = Math.max(1, MAX_QUOTE_EXCERPT_CHARS - suffix.length);
  const sliced = normalized.slice(0, budget).trimEnd();
  return { text: `${sliced}${suffix}`, truncated: true };
}

export function quoteSourceLabel(source: TextQuoteSource): string {
  if (source.kind === "file") {
    const normalizedPath = source.path.replace(/\\/gu, "/");
    const lastSlash = normalizedPath.lastIndexOf("/");
    return lastSlash >= 0 ? normalizedPath.slice(lastSlash + 1) || normalizedPath : normalizedPath;
  }
  return source.role === "assistant" ? "Assistant reply" : "Your message";
}

export function quoteSourceDetail(source: TextQuoteSource): string {
  if (source.kind === "file") return source.path;
  return source.role === "assistant" ? "Assistant reply" : "Your message";
}

export function quotePreviewLine(text: string): string {
  return text.replace(/\s+/gu, " ").trim();
}

export function textQuoteDedupKey(quote: Pick<TextQuote, "source" | "text">): string {
  const sourceKey =
    quote.source.kind === "file"
      ? `file:${quote.source.path}`
      : `message:${quote.source.role}:${quote.source.messageId ?? ""}`;
  return `${sourceKey}\0${quote.text}`;
}

export function textQuotesSerializedBytes(quotes: readonly TextQuote[]): number {
  if (quotes.length === 0) return 0;
  return utf8Encoder.encode(formatTextQuotesForPrompt(quotes, "")).byteLength;
}

export function materializeTextQuoteDraft(
  input: TextQuoteInput,
  existing: readonly TextQuote[],
  id: string,
): MaterializeTextQuoteResult {
  const { text, truncated } = normalizeQuotedText(input.text);
  if (!text) return { accepted: false, reason: "empty" };

  const source: TextQuoteSource =
    input.source.kind === "file"
      ? { kind: "file", path: input.source.path }
      : {
          kind: "message",
          role: input.source.role,
          ...(input.source.messageId ? { messageId: input.source.messageId } : {}),
        };

  const candidate: TextQuote = {
    id,
    source,
    text,
    ...(truncated ? { truncated: true } : {}),
  };

  const dedupKey = textQuoteDedupKey(candidate);
  const duplicateIndex = existing.findIndex((item) => textQuoteDedupKey(item) === dedupKey);
  if (duplicateIndex >= 0) {
    return {
      accepted: true,
      quote: existing[duplicateIndex]!,
      quotes: [...existing],
      duplicate: true,
    };
  }

  if (existing.length >= MAX_QUOTES_PER_MESSAGE) {
    return { accepted: false, reason: "limit" };
  }

  const next = [...existing, candidate];
  if (textQuotesSerializedBytes(next) > MAX_QUOTES_TOTAL_BYTES) {
    return { accepted: false, reason: "budget" };
  }

  return {
    accepted: true,
    quote: candidate,
    quotes: next,
    duplicate: false,
  };
}

export function mergeFailedSendQuotes(
  submitted: readonly TextQuote[],
  current: readonly TextQuote[],
): TextQuote[] {
  const merged: TextQuote[] = [];
  const seen = new Set<string>();
  for (const quote of [...submitted, ...current]) {
    const key = textQuoteDedupKey(quote);
    if (seen.has(key)) continue;
    if (merged.length >= MAX_QUOTES_PER_MESSAGE) break;
    const candidate = [...merged, quote];
    if (textQuotesSerializedBytes(candidate) > MAX_QUOTES_TOTAL_BYTES) break;
    seen.add(key);
    merged.push(quote);
  }
  return merged;
}

function escapeXmlAttr(value: string): string {
  return value
    .replace(/&/gu, "&amp;")
    .replace(/"/gu, "&quot;")
    .replace(/</gu, "&lt;")
    .replace(/>/gu, "&gt;");
}

function unescapeXmlAttr(value: string): string {
  return value
    .replace(/&gt;/gu, ">")
    .replace(/&lt;/gu, "<")
    .replace(/&quot;/gu, '"')
    .replace(/&amp;/gu, "&");
}

function escapeQuoteBody(value: string): string {
  return value.replace(/<\//gu, "<\\/");
}

function unescapeQuoteBody(value: string): string {
  return value.replace(/<\\\//gu, "</");
}

const QUOTED_EXCERPTS_OPEN = "<quoted-excerpts>\n";
const QUOTED_EXCERPTS_CLOSE = "\n</quoted-excerpts>";
const QUOTE_BLOCK_PATTERN =
  /^<quote source="(assistant|user|file)"(?: path="([^"]*)")?(?: truncated="(true)")?>\n([\s\S]*?)\n<\/quote>$/u;

/**
 * Serializes attached text quotes as a deterministic leading block before the
 * user's prompt so the model receives exact provenance and quoted excerpts
 * while staying within `MAX_CHAT_MESSAGE_CONTENT_BYTES`.
 */
export function formatTextQuotesForPrompt(
  quotes: readonly TextQuote[],
  promptText: string,
): string {
  if (quotes.length === 0) return promptText;
  const serializedQuotes = quotes.map((quote) => {
    const attrs =
      quote.source.kind === "file"
        ? `source="file" path="${escapeXmlAttr(quote.source.path)}"`
        : `source="${quote.source.role}"`;
    const truncatedAttr = quote.truncated ? ' truncated="true"' : "";
    return `<quote ${attrs}${truncatedAttr}>\n${escapeQuoteBody(quote.text)}\n</quote>`;
  });
  const header = `${QUOTED_EXCERPTS_OPEN}${serializedQuotes.join("\n")}${QUOTED_EXCERPTS_CLOSE}`;
  return promptText ? `${header}\n\n${promptText}` : header;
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

export const textQuoteDelivery = new ComposerDeliveryRegistry<TextQuoteInput>();
export const TEXT_QUOTE_UNAVAILABLE =
  "The chat composer isn't available to receive this quote right now.";
