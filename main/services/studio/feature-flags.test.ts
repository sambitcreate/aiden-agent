import assert from "node:assert/strict";
import test from "node:test";
import {
  DESIGN_MODE_KILL_SWITCH,
  createImagesEnabled,
  designModeEnabled,
  studioAssetsEnabled,
  studioCapabilities,
} from "./feature-flags.js";

// Retired pre-launch flags that may still be set in developers' shells; none change anything.
const RETIRED_DESIGN_STUDIO_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_STUDIO";
const OLD_CREATE_IMAGES_FLAG = "AIDEN_EXPERIMENTAL_CREATE_IMAGES";
const OLD_DESIGN_MODE_FLAG = "AIDEN_EXPERIMENTAL_DESIGN_MODE";
const DESIGN_OFF = { [DESIGN_MODE_KILL_SWITCH]: "0" };

test("Create Images and the shared asset store are always on regardless of retired flags", () => {
  assert.equal(createImagesEnabled({}), true);
  assert.equal(studioAssetsEnabled({}), true);
  assert.deepEqual(studioCapabilities({}), { createImages: true, designMode: true });
  for (const value of ["0", "", "false", "1", "true"]) {
    assert.equal(createImagesEnabled({ [OLD_CREATE_IMAGES_FLAG]: value }), true, value);
    assert.equal(studioAssetsEnabled({ [OLD_CREATE_IMAGES_FLAG]: value }), true, value);
    assert.deepEqual(
      studioCapabilities({ ...DESIGN_OFF, [OLD_CREATE_IMAGES_FLAG]: value }),
      { createImages: true, designMode: false },
      value,
    );
  }
});

test("the retired Design Studio flag turns nothing else on or off", () => {
  assert.deepEqual(studioCapabilities({ ...DESIGN_OFF, [RETIRED_DESIGN_STUDIO_FLAG]: "1" }), {
    createImages: true,
    designMode: false,
  });
  assert.equal(studioAssetsEnabled({ [RETIRED_DESIGN_STUDIO_FLAG]: "0" }), true);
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

test("turning design mode off leaves Create Images on", () => {
  assert.deepEqual(studioCapabilities(DESIGN_OFF), { createImages: true, designMode: false });
  assert.equal(studioAssetsEnabled(DESIGN_OFF), true);
});
