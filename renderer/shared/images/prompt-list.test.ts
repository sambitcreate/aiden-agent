import assert from "node:assert/strict";
import test from "node:test";
import {
  normalizePromptListItems,
  parsePromptListFromText,
  PROMPT_LIST_MAX_ITEM_BYTES,
  PROMPT_LIST_MAX_ITEMS,
  resolvePromptList,
  truncateUtf8,
  utf8ByteLength,
} from "./prompt-list.js";

test("normalizePromptListItems trims, drops blanks, and caps at 16 items", () => {
  const raw = [
    "  First prompt  ",
    "   ",
    "",
    ...Array.from({ length: 20 }, (_, index) => `Item ${index + 2}`),
  ];
  const normalized = normalizePromptListItems(raw);
  assert.equal(normalized.length, PROMPT_LIST_MAX_ITEMS);
  assert.equal(normalized[0], "First prompt");
  assert.equal(normalized[15], "Item 16");
});

test("resolvePromptList interpolates ${var} tokens across every item and collects unresolved names", () => {
  const result = resolvePromptList(
    [
      "Morning ${subject} in ${style}",
      "   ",
      "Evening ${subject} with ${missing}",
    ],
    { subject: "lighthouse", style: "woodblock print" },
  );
  assert.deepEqual(result.prompts, [
    "Morning lighthouse in woodblock print",
    "Evening lighthouse with ${missing}",
  ]);
  assert.deepEqual(result.unresolved, ["missing"]);
});

test("parsePromptListFromText splits by newline or blank-line and bounds each item to 4 KiB UTF-8", () => {
  const multi = "Line one\n\nLine two\nLine three";
  assert.deepEqual(parsePromptListFromText(multi, "newline"), ["Line one", "Line two", "Line three"]);
  assert.deepEqual(parsePromptListFromText(multi, "blank-line"), ["Line one", "Line two\nLine three"]);

  // Emoji are 4 bytes in UTF-8; truncation must stay within 4 KiB without splitting a surrogate pair.
  const huge = "🌊".repeat(2_000);
  const [bounded] = parsePromptListFromText(huge);
  assert.ok(bounded);
  assert.ok(utf8ByteLength(bounded) <= PROMPT_LIST_MAX_ITEM_BYTES);
  assert.equal(bounded.endsWith("🌊"), true);
  assert.equal(truncateUtf8("abc", 10), "abc");
});
