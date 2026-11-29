import assert from "node:assert/strict";
import test from "node:test";
import { isRecord } from "./guards.js";

test("isRecord accepts objects, including null-prototype and parsed ones", () => {
  assert.equal(isRecord({}), true);
  assert.equal(isRecord({ a: 1 }), true);
  assert.equal(isRecord(Object.create(null)), true);
  assert.equal(isRecord(JSON.parse('{"nested":{"ok":true}}')), true);
});

test("isRecord rejects null, arrays and primitives", () => {
  for (const value of [null, undefined, [], [1, 2], "x", "", 0, 1, Number.NaN, true, false, 1n]) {
    assert.equal(isRecord(value), false, `expected ${String(value)} to be rejected`);
  }
});
