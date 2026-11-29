import assert from "node:assert/strict";
import test from "node:test";

import { boundedText } from "./web-search-bounded-text.js";

test("bounded provider text is one trimmed line with control characters spaced out", () => {
  assert.equal(boundedText("  Weekly\u0000total\n\n\tfor\u007f  May  ", 100), "Weekly total for May");
  assert.equal(boundedText("\u0001\u0002 \n", 100), "");
});

test("bounded provider text that is not a string is empty", () => {
  for (const value of [undefined, null, 42, ["text"], { text: "text" }]) assert.equal(boundedText(value, 100), "");
});

test("bounded provider text stops at a whole character within the UTF-8 byte limit", () => {
  assert.equal(boundedText("abcdef", 4), "abcd");
  // "é" is two bytes and the emoji four, so neither is split.
  assert.equal(boundedText("aé", 2), "a");
  assert.equal(boundedText("aé", 3), "aé");
  assert.equal(boundedText("x😀y", 4), "x");
  assert.equal(boundedText("x😀y", 5), "x😀");
  assert.equal(boundedText("anything", 0), "");
});
