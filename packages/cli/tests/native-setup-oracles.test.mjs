import assert from "node:assert/strict";
import test from "node:test";
import { assertSetupPrompt, assertStoppedSetupLaunches } from "./fixtures/native-setup-oracles.mjs";

test("setup request preserves exact text in both pinned serializer representations", () => {
  assert.equal(assertSetupPrompt([{ role: "system", content: "Ordinary instructions" }, { role: "user", content: "Verify managed setup" }]), "Verify managed setup");
  assert.equal(assertSetupPrompt([{ role: "user", content: [{ type: "text", text: "Verify managed setup" }] }]), "Verify managed setup");
});

test("an earlier user message cannot hide behind the expected final message", () => {
  for (const earlier of ["Hidden setup message", "", "Verify managed setup"]) {
    assert.throws(() => assertSetupPrompt([{ role: "user", content: earlier }, { role: "user", content: "Verify managed setup" }]), /exactly one foreground/u);
  }
});

test("additional text, nontext parts and unexpected fields are never discarded", () => {
  for (const content of [
    [{ type: "text", text: "Verify managed setup" }, { type: "text", text: "Hidden extra" }],
    [{ type: "text", text: "Verify managed setup" }, { type: "image_url", image_url: { url: "synthetic-only" } }],
    [{ type: "image_url", text: "Verify managed setup" }],
    [{ type: "text", text: "Verify managed setup", hidden: "extra content" }],
  ]) assert.throws(() => assertSetupPrompt([{ role: "user", content }]));
  assert.throws(() => assertSetupPrompt([{ role: "user", content: "Verify managed setup", name: "unexpected" }]), /Unexpected user-message/u);
});

test("malformed or altered text is neither coerced nor trimmed", () => {
  for (const content of [null, 42, [], [[{ type: "text", text: "Verify managed setup" }]], [{ type: "text", text: 42 }],
    [{ type: "text", text: "" }], " Verify managed setup", "Verify managed setup\n", "Verify managed setup plus hidden text"]) {
    assert.throws(() => assertSetupPrompt([{ role: "user", content }]));
  }
});

test("two stopped launches require distinct IDs and numeric persisted revocations", () => {
  assert.deepEqual(assertStoppedSetupLaunches([{ id: "launch-one", revokedAt: 1234 }, { id: "launch-two", revokedAt: 1235 }]), ["launch-one", "launch-two"]);
  for (const revokedAt of [undefined, null, "1235", false, NaN, Infinity]) {
    assert.throws(() => assertStoppedSetupLaunches([{ id: "launch-one", revokedAt: 1234 }, { id: "launch-two", revokedAt }]));
  }
  assert.throws(() => assertStoppedSetupLaunches([{ id: "same", revokedAt: 1 }, { id: "same", revokedAt: 2 }]));
  assert.throws(() => assertStoppedSetupLaunches([{ id: "only-one", revokedAt: 1 }]));
});
