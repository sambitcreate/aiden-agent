import assert from "node:assert/strict";
import test from "node:test";
import { ComposerDeliveryRegistry } from "./composer-delivery";
import {
  extractLeadingTextQuotes,
  formatTextQuotesForPrompt,
  materializeTextQuoteDraft,
  MAX_QUOTE_EXCERPT_CHARS,
  MAX_QUOTES_PER_MESSAGE,
  normalizeQuotedText,
  quotePreviewLine,
  quoteSourceDetail,
  quoteSourceLabel,
  TEXT_QUOTE_TRUNCATION_MARKER,
  type TextQuote,
} from "./text-quote";

test("normalizeQuotedText trims whitespace, normalizes CRLF, and truncates oversized excerpts", () => {
  assert.deepEqual(normalizeQuotedText("   \r\n  "), { text: "", truncated: false });
  assert.deepEqual(normalizeQuotedText("  line 1\r\nline 2  "), {
    text: "line 1\nline 2",
    truncated: false,
  });

  const oversized = "a".repeat(MAX_QUOTE_EXCERPT_CHARS + 500);
  const result = normalizeQuotedText(oversized);
  assert.equal(result.truncated, true);
  assert.ok(result.text.endsWith(TEXT_QUOTE_TRUNCATION_MARKER));
  assert.ok(result.text.length <= MAX_QUOTE_EXCERPT_CHARS);
});

test("materializeTextQuoteDraft deduplicates, caps count, and formats source labels", () => {
  const first = materializeTextQuoteDraft(
    {
      source: { kind: "message", role: "assistant", messageId: "m-1" },
      text: "Use exponential backoff with jitter.",
    },
    [],
    "q-1",
  );
  assert.equal(first.accepted, true);
  if (!first.accepted) return;
  assert.equal(first.duplicate, false);
  assert.equal(quoteSourceLabel(first.quote.source), "Assistant reply");
  assert.equal(quotePreviewLine("line 1\n  line 2"), "line 1 line 2");

  const dup = materializeTextQuoteDraft(
    {
      source: { kind: "message", role: "assistant", messageId: "m-1" },
      text: "Use exponential backoff with jitter.",
    },
    first.quotes,
    "q-2",
  );
  assert.equal(dup.accepted, true);
  if (!dup.accepted) return;
  assert.equal(dup.duplicate, true);
  assert.equal(dup.quotes.length, 1);

  let quotes: TextQuote[] = [];
  for (let i = 0; i < MAX_QUOTES_PER_MESSAGE; i += 1) {
    const added = materializeTextQuoteDraft(
      { source: { kind: "file", path: `docs/file-${i}.md` }, text: `Passage ${i}` },
      quotes,
      `q-${i}`,
    );
    assert.equal(added.accepted, true);
    if (added.accepted) quotes = added.quotes;
  }
  assert.equal(quoteSourceLabel(quotes[0]!.source), "file-0.md");
  assert.equal(quoteSourceDetail(quotes[0]!.source), "docs/file-0.md");

  const overLimit = materializeTextQuoteDraft(
    { source: { kind: "file", path: "docs/extra.md" }, text: "One too many" },
    quotes,
    "q-over",
  );
  assert.deepEqual(overLimit, { accepted: false, reason: "limit" });
});

test("formatTextQuotesForPrompt and extractLeadingTextQuotes round-trip cleanly with escaping", () => {
  const quotes: TextQuote[] = [
    {
      id: "q-1",
      source: { kind: "message", role: "assistant" },
      text: "Handle </quote> and </quoted-excerpts> tags safely.",
    },
    {
      id: "q-2",
      source: { kind: "file", path: 'docs/"quoted"&spec.md' },
      text: "Line 1\nLine 2",
      truncated: true,
    },
  ];

  const serialized = formatTextQuotesForPrompt(
    quotes,
    "Can we make the jitter cap configurable per tenant?",
  );
  assert.ok(serialized.startsWith("<quoted-excerpts>\n"));
  assert.ok(serialized.includes("Can we make the jitter cap configurable per tenant?"));

  const parsed = extractLeadingTextQuotes(serialized);
  assert.equal(parsed.body, "Can we make the jitter cap configurable per tenant?");
  assert.equal(parsed.quotes.length, 2);
  assert.deepEqual(parsed.quotes[0]?.source, { kind: "message", role: "assistant" });
  assert.equal(parsed.quotes[0]?.text, "Handle </quote> and </quoted-excerpts> tags safely.");
  assert.deepEqual(parsed.quotes[1]?.source, {
    kind: "file",
    path: 'docs/"quoted"&spec.md',
  });
  assert.equal(parsed.quotes[1]?.text, "Line 1\nLine 2");
  assert.equal(parsed.quotes[1]?.truncated, true);

  // Quote-only message round-trips with empty body.
  const quoteOnly = formatTextQuotesForPrompt([quotes[0]!], "");
  const parsedQuoteOnly = extractLeadingTextQuotes(quoteOnly);
  assert.equal(parsedQuoteOnly.body, "");
  assert.equal(parsedQuoteOnly.quotes.length, 1);

  // Ordinary user messages stay untouched.
  assert.deepEqual(extractLeadingTextQuotes("Plain question"), {
    quotes: [],
    body: "Plain question",
  });
});

test("ComposerDeliveryRegistry supports workspace capture and chat capture (including no-workspace chats)", () => {
  const registry = new ComposerDeliveryRegistry<string>();
  const received: string[] = [];
  const unregister = registry.register({
    workspaceId: undefined,
    chatId: "chat-no-ws",
    available: () => true,
    receive: (payload) => {
      received.push(payload);
      return true;
    },
  });

  assert.equal(registry.capture(""), null);
  const recipient = registry.captureByChat("chat-no-ws");
  assert.ok(recipient);
  assert.equal(recipient.deliver("hello"), true);
  assert.equal(recipient.deliver("duplicate"), false, "single-use receipt");
  assert.deepEqual(received, ["hello"]);
  unregister();
});
