import assert from "node:assert/strict";
import test from "node:test";
import {
  CREATE_IMAGES_FEATURE_FLAG,
  DESIGN_LIVE_KILL_SWITCH,
  DESIGN_MODE_KILL_SWITCH,
  designLiveEnabled,
  designModeEnabled,
  studioAssetsEnabled,
  studioCapabilities,
} from "./feature-flags.js";

// The retired Design Studio flag, still set in some developers' shells.
const RETIRED_DESIGN_STUDIO_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_STUDIO";
// Design mode's flag before launch; it no longer changes anything.
const OLD_DESIGN_MODE_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_MODE";
// Design mode v2's flag before launch; it no longer changes anything.
const OLD_DESIGN_LIVE_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_LIVE";
const DESIGN_OFF = { [DESIGN_MODE_KILL_SWITCH]: "0" };

/** Asserts the named capabilities, field by field, so a new capability needs no edit here. */
function assertCapabilities(
  environment: Record<string, string>,
  expected: Partial<ReturnType<typeof studioCapabilities>>,
  message?: string,
): void {
  const capabilities = studioCapabilities(environment);
  for (const [name, value] of Object.entries(expected)) {
    assert.equal(
      capabilities[name as keyof typeof capabilities],
      value,
      `${name}${message ? ` (${message})` : ""}`,
    );
  }
}

test("Create Images stays off unless its own experimental flag is set", () => {
  assertCapabilities(DESIGN_OFF, { createImages: false, designMode: false });
  assertCapabilities(
    { ...DESIGN_OFF, [CREATE_IMAGES_FEATURE_FLAG]: " TRUE " },
    {
      createImages: true,
      designMode: false,
    },
  );
  for (const value of ["0", "", "yes", "on", "false"]) {
    assertCapabilities(
      { ...DESIGN_OFF, [CREATE_IMAGES_FEATURE_FLAG]: value },
      { createImages: false, designMode: false },
      value,
    );
  }
});

test("the retired Design Studio flag turns nothing on", () => {
  assertCapabilities(
    { ...DESIGN_OFF, [RETIRED_DESIGN_STUDIO_FLAG]: "1" },
    {
      createImages: false,
      designMode: false,
    },
  );
  assert.deepEqual(
    Object.entries(studioCapabilities({ ...DESIGN_OFF, [RETIRED_DESIGN_STUDIO_FLAG]: "1" })).filter(
      ([, on]) => on,
    ),
    [],
    "no capability is on",
  );
  assert.equal(studioAssetsEnabled({ [RETIRED_DESIGN_STUDIO_FLAG]: "1" }), false);
});

test("the shared asset store opens only while Create Images is on", () => {
  assert.equal(studioAssetsEnabled({}), false);
  assert.equal(studioAssetsEnabled({ [CREATE_IMAGES_FEATURE_FLAG]: "1" }), true);
  assert.equal(studioAssetsEnabled({ [CREATE_IMAGES_FEATURE_FLAG]: "true" }), true);
});

test("design mode is on unless AIDEN_DESIGN_MODE turns it off", () => {
  assert.equal(DESIGN_MODE_KILL_SWITCH, "AIDEN_DESIGN_MODE");
  assert.equal(designModeEnabled({}), true);
  for (const value of ["0", " false ", "OFF", "no"]) {
    assert.equal(designModeEnabled({ [DESIGN_MODE_KILL_SWITCH]: value }), false, value);
  }
  for (const value of ["1", "", "true", "yes", "maybe"]) {
    assert.equal(designModeEnabled({ [DESIGN_MODE_KILL_SWITCH]: value }), true, value);
  }
  // The pre-launch flag neither turns it on nor off.
  assert.equal(designModeEnabled({ [OLD_DESIGN_MODE_FLAG]: "0" }), true);
  assert.equal(designModeEnabled({ ...DESIGN_OFF, [OLD_DESIGN_MODE_FLAG]: "1" }), false);
  assert.equal(designModeEnabled({ [RETIRED_DESIGN_STUDIO_FLAG]: "0" }), true);
});

test("design mode and Create Images are independent capabilities", () => {
  assertCapabilities({}, { createImages: false, designMode: true });
  assertCapabilities(
    { [CREATE_IMAGES_FEATURE_FLAG]: "1" },
    { createImages: true, designMode: true },
  );
  assertCapabilities(
    { ...DESIGN_OFF, [CREATE_IMAGES_FEATURE_FLAG]: "1" },
    {
      createImages: true,
      designMode: false,
    },
  );
});

test("design mode does not open the shared asset store", () => {
  assert.equal(studioAssetsEnabled({}), false);
});

test("live apps are on by default unless AIDEN_DESIGN_LIVE turns them off", () => {
  assert.equal(DESIGN_LIVE_KILL_SWITCH, "AIDEN_DESIGN_LIVE");
  assert.equal(designLiveEnabled({}), true);
  for (const value of ["0", " false ", "OFF", "no"]) {
    assert.equal(designLiveEnabled({ [DESIGN_LIVE_KILL_SWITCH]: value }), false, value);
  }
  for (const value of ["1", "", "true", "yes", "maybe"]) {
    assert.equal(designLiveEnabled({ [DESIGN_LIVE_KILL_SWITCH]: value }), true, value);
  }
  // The pre-launch experimental flag neither turns live apps on nor off.
  assert.equal(designLiveEnabled({ [OLD_DESIGN_LIVE_FLAG]: "0" }), true);
  assert.equal(
    designLiveEnabled({ [DESIGN_LIVE_KILL_SWITCH]: "0", [OLD_DESIGN_LIVE_FLAG]: "1" }),
    false,
  );
});

test("live apps stay off whenever design mode is off, and studioCapabilities reports both", () => {
  assert.equal(designLiveEnabled({ ...DESIGN_OFF }), false);
  assert.equal(designLiveEnabled({ ...DESIGN_OFF, [DESIGN_LIVE_KILL_SWITCH]: "1" }), false);
  assert.equal(designLiveEnabled({ ...DESIGN_OFF, [OLD_DESIGN_LIVE_FLAG]: "1" }), false);
  assertCapabilities({}, { createImages: false, designMode: true, designLive: true });
  assertCapabilities(
    { [DESIGN_LIVE_KILL_SWITCH]: "0" },
    { createImages: false, designMode: true, designLive: false },
  );
  assertCapabilities(DESIGN_OFF, { createImages: false, designMode: false, designLive: false });
});
