import "../main/bots/test-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { QuoteChips } from "./quote-chip";
import type { TextQuote } from "../lib/text-quote";

afterEach(cleanup);

const SAMPLE_QUOTES: TextQuote[] = [
  {
    id: "q-assistant",
    source: { kind: "message", role: "assistant", messageId: "msg-1" },
    text: "Use exponential backoff with jitter capped at 30 seconds before routing exhausted events.",
  },
  {
    id: "q-file",
    source: { kind: "file", path: "docs/ARCHITECTURE.md" },
    text: "Webhook delivery workers persist dead-letter events to PostgreSQL.",
    truncated: true,
  },
];

test("QuoteChips renders removable composer cards, opens full-text popover on click, and removes via close button", () => {
  const removed: string[] = [];
  render(<QuoteChips quotes={SAMPLE_QUOTES} mode="composer" onRemove={(id) => removed.push(id)} />);

  assert.ok(screen.getByText("Assistant reply"));
  assert.ok(screen.getByText("ARCHITECTURE.md"));

  const fileTrigger = document.querySelector<HTMLButtonElement>(
    '[data-quote-chip-trigger="q-file"]',
  );
  assert.ok(fileTrigger);
  fireEvent.click(fileTrigger);

  const popover = document.querySelector('[data-quote-popover="q-file"]');
  assert.ok(popover, "clicking card opens inspection popover");
  assert.ok(popover.textContent?.includes("docs/ARCHITECTURE.md"));
  assert.ok(popover.textContent?.includes("Truncated"));
  assert.ok(popover.textContent?.includes("Webhook delivery workers persist dead-letter events"));

  const removeButton = document.querySelector<HTMLButtonElement>(
    '[data-quote-chip-remove="q-assistant"]',
  );
  assert.ok(removeButton);
  fireEvent.click(removeButton);
  assert.deepEqual(removed, ["q-assistant"]);
});

test("QuoteChips in transcript mode renders read-only chips without remove buttons", () => {
  render(<QuoteChips quotes={SAMPLE_QUOTES} mode="transcript" />);
  assert.equal(document.querySelectorAll("[data-quote-chip-remove]").length, 0);
  assert.equal(document.querySelectorAll("[data-quote-chip]").length, 2);
});
