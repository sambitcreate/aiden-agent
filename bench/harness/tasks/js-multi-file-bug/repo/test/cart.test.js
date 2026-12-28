import { test } from "node:test";
import assert from "node:assert/strict";
import { total } from "../src/cart.js";

test("percent code", () => {
  assert.equal(total([{ price: 20, qty: 2 }], "SAVE10"), 36);
});
test("fixed code", () => {
  assert.equal(total([{ price: 20, qty: 1 }], "FIVEOFF"), 15);
});
