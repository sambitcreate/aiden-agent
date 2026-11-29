import assert from "node:assert/strict";
import test from "node:test";
import { asString, hasExactKeys, isRecord, ownRecord } from "./guards.js";

test("isRecord accepts only non-array objects", () => {
  assert.equal(isRecord({}), true);
  assert.equal(isRecord(Object.create(null)), true);
  for (const value of [null, undefined, [], "x", 1, true]) assert.equal(isRecord(value), false);
});

test("ownRecord returns the same object for records and null for everything else", () => {
  const record = { a: 1 };
  assert.equal(ownRecord(record), record);
  const bare = Object.create(null) as Record<string, unknown>;
  assert.equal(ownRecord(bare), bare);
  for (const value of [null, undefined, [], [1], "x", 0, 1, false, true]) assert.equal(ownRecord(value), null);
});

test("hasExactKeys enforces own required keys and rejects unknown keys", () => {
  assert.equal(hasExactKeys({ a: 1, b: 2 }, ["a"], ["b"]), true);
  assert.equal(hasExactKeys({ a: 1 }, ["a"], ["b"]), true);
  assert.equal(hasExactKeys({ b: 2 }, ["a"], ["b"]), false);
  assert.equal(hasExactKeys({ a: 1, extra: true }, ["a"]), false);
  assert.equal(hasExactKeys(Object.create({ a: 1 }) as Record<string, unknown>, ["a"]), false);
  const parsed = JSON.parse('{"a":1,"__proto__":{"b":2}}') as Record<string, unknown>;
  assert.equal(hasExactKeys(parsed, ["a"], ["b"]), false);
});

test("asString returns the string when non-empty", () => {
  assert.equal(asString("hello", "x"), "hello");
  assert.equal(asString("0", "x"), "0"); // "0" is non-empty
});

test("asString rejects empty and non-string input but preserves whitespace-only strings", () => {
  assert.throws(() => asString("", "name"), { message: 'Expected non-empty string for "name".' });
  assert.throws(() => asString(123, "name"), { message: 'Expected non-empty string for "name".' });
  assert.throws(() => asString(null, "name"), /Expected non-empty string for "name"/);
  assert.throws(() => asString(undefined, "name"), /Expected non-empty string for "name"/);
  // Note: the validation is "length === 0", so whitespace-only IS accepted.
  assert.equal(asString("   ", "x"), "   ");
});
