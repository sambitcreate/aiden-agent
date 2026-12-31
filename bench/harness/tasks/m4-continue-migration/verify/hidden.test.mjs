import { test } from "node:test";
import assert from "node:assert/strict";
import { createConfig } from "./src/config.js";

test("value returns fallback only when missing", () => {
  const cfg = createConfig({ a: { b: 0, c: null } });
  assert.equal(cfg.value("a.b", 5), 0);
  assert.equal(cfg.value("a.x", 5), 5);
  assert.equal(cfg.value("a.x", null), null);
});

test("get warns once per config object", () => {
  const warnings = [];
  const original = console.warn;
  console.warn = (msg) => warnings.push(String(msg));
  try {
    const cfg = createConfig({ a: 1 });
    assert.equal(cfg.get("a"), 1);
    cfg.get("a");
    createConfig({}).get("a");
  } finally {
    console.warn = original;
  }
  assert.deepEqual(warnings, ["cfg.get is deprecated", "cfg.get is deprecated"]);
});
