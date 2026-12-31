import assert from "node:assert/strict";
import test from "node:test";
import {
  mergeProviderThinkingPreference,
  normalizeProviderThinkingLevel,
} from "./provider-thinking.js";

test("provider thinking preferences are bounded, nested, and model-specific", () => {
  const current = { "opencode-go": { "ox-alpha-free": "low" as const } };
  assert.deepEqual(
    mergeProviderThinkingPreference(current, "opencode-go", "ox-alpha-free", "max"),
    { "opencode-go": { "ox-alpha-free": "max" } },
  );
  assert.throws(
    () => mergeProviderThinkingPreference({}, "", "model", "high"),
    /Invalid provider thinking preference/u,
  );
  assert.throws(
    () => mergeProviderThinkingPreference({}, "provider", "", "high"),
    /Invalid provider thinking preference/u,
  );
  assert.throws(
    () => mergeProviderThinkingPreference({}, "p".repeat(257), "model", "high"),
    /Invalid provider thinking preference/u,
  );
  assert.throws(
    () => mergeProviderThinkingPreference({}, "provider", "m".repeat(257), "high"),
    /Invalid provider thinking preference/u,
  );
});

test("provider thinking preferences cap distinct providers and total models", () => {
  const providers = Object.fromEntries(
    Array.from({ length: 128 }, (_, index) => [`provider-${index}`, { model: "low" as const }]),
  );
  assert.throws(
    () => mergeProviderThinkingPreference(providers, "provider-new", "model", "high"),
    /Too many provider thinking preferences/u,
  );
  assert.deepEqual(
    mergeProviderThinkingPreference(providers, "provider-0", "model", "high")["provider-0"],
    { model: "high" },
  );

  const models = Object.fromEntries(
    Array.from({ length: 512 }, (_, index) => [`model-${index}`, "low" as const]),
  );
  const atModelLimit = { provider: models };
  assert.throws(
    () => mergeProviderThinkingPreference(atModelLimit, "provider", "model-new", "high"),
    /Too many provider thinking preferences/u,
  );
  assert.equal(
    mergeProviderThinkingPreference(atModelLimit, "provider", "model-0", "high").provider?.[
      "model-0"
    ],
    "high",
  );
});

test("provider thinking normalization prefers medium and stays inside declared levels", () => {
  assert.equal(normalizeProviderThinkingLevel(["low", "high", "max"], "medium"), "high");
  assert.equal(normalizeProviderThinkingLevel(["low", "medium", "high"], undefined), "medium");
  assert.equal(normalizeProviderThinkingLevel(["high", "max"], "max"), "max");
});
