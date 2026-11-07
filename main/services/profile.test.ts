import assert from "node:assert/strict";
import test from "node:test";
import { createProfileService, normalizeProfileName, validateProfileName } from "./profile-core.js";

test("normalizes profile names without retaining control characters", () => {
  assert.equal(normalizeProfileName("  Sambit\n\tBiswas  "), "Sambit Biswas");
  assert.equal(normalizeProfileName("A\u0000iden"), "A iden");
  assert.equal(normalizeProfileName("A\u0085iden"), "A iden");
});

test("profile service seeds a normalized host default once and preserves stored names", async () => {
  let settings: { profileName?: string } = {}, defaults = 0, writes = 0;
  const profile = createProfileService({ getSettings: async () => settings,
    setSettings: async patch => { writes++; settings = patch; },
    systemDisplayName: async () => { defaults++; return "  Ada\nLovelace  "; },
  });
  assert.deepEqual(await profile.get(), { name: "Ada Lovelace" });
  assert.deepEqual(await profile.get(), { name: "Ada Lovelace" });
  assert.equal(defaults, 1); assert.equal(writes, 1);
  assert.deepEqual(await profile.setName("  Grace\tHopper "), { name: "Grace Hopper" });
  assert.deepEqual(settings, { profileName: "Grace Hopper" });
});

test("a stale profile operation or failed persistence returns no saved profile", async () => {
  let writes = 0;
  const profile = createProfileService({ getSettings: async () => ({}),
    setSettings: async () => { writes++; throw new Error("Disk unavailable"); },
    systemDisplayName: async () => "Default",
  });
  await assert.rejects(profile.setName("Too late", () => false), /no longer active/u);
  await assert.rejects(profile.get(() => false), /no longer active/u);
  assert.equal(writes, 0);
  await assert.rejects(profile.setName("Not saved"), /Disk unavailable/u);
  assert.equal(writes, 1);
});

test("validates profile name presence and length", () => {
  assert.equal(validateProfileName("  Sambit Biswas "), "Sambit Biswas");
  assert.throws(() => validateProfileName("\n\t"), /Enter the name/u);
  assert.throws(() => validateProfileName("x".repeat(81)), /up to 80 characters/u);
});
