// Page-reported strings come out as one bounded line (design mode v2 Phase 4a, S149).

import assert from "node:assert/strict";
import test from "node:test";

import { pageText } from "./page-text.ts";

test("pageText squashes every whitespace run, removes Cc and Cf, trims and clips at a surrogate boundary", () => {
  assert.equal(
    pageText("  Price\r\n\tcard\u000b\u000c here\u2028and\u2029there  ", 100),
    "Price card here and there",
  );
  assert.equal(pageText("a\u0000b\u007fc\u202ed\u200be\u2066f", 100), "abcdef");
  assert.equal(pageText("\n\n", 10), "");
  // "😀" is two code units: a cap that lands inside it keeps the whole pair or none of it.
  const clipped = pageText("ab😀cd", 3)!;
  assert.ok(clipped === "ab" || clipped === "ab😀", clipped);
  assert.ok(!/[\ud800-\udbff]$/u.test(clipped), "no lone high surrogate");
  assert.equal(pageText(42, 10), null);
  assert.equal(pageText(undefined, 10), null);
});

test("a\\u0020\\u200b\\u0020b becomes 'a b', and a clip that lands after a space leaves no trailing space", () => {
  assert.equal(pageText("a \u200b b", 10), "a b");
  assert.equal(pageText("abc def", 4), "abc");
  assert.equal(pageText("x".repeat(100_000), 80)!.length, 80);
});
