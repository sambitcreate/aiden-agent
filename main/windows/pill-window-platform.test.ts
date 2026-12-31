import assert from "node:assert/strict";
import test from "node:test";
import { shouldPositionDictationPill } from "./pill-window-platform.js";

test("dictation pill positioning respects Wayland compositor ownership and Ozone overrides", () => {
  assert.equal(shouldPositionDictationPill("darwin", undefined), true);
  assert.equal(shouldPositionDictationPill("linux", "x11"), true);
  assert.equal(shouldPositionDictationPill("linux", "wayland"), false);
  assert.equal(shouldPositionDictationPill("linux", "WAYLAND"), false);
  assert.equal(
    shouldPositionDictationPill("linux", { env: { WAYLAND_DISPLAY: "wayland-0" }, argv: [] }),
    false,
  );
  assert.equal(
    shouldPositionDictationPill("linux", {
      env: { XDG_SESSION_TYPE: "x11", ELECTRON_OZONE_PLATFORM_HINT: "wayland" },
      argv: [],
    }),
    true,
  );
  // Chromium's effective --ozone-platform decides, whatever the session says.
  const effective = (value: string) => ({
    hasSwitch: (name: string) => name === "ozone-platform",
    getSwitchValue: (name: string) => (name === "ozone-platform" ? value : ""),
  });
  assert.equal(
    shouldPositionDictationPill("linux", {
      env: { XDG_SESSION_TYPE: "wayland" },
      commandLine: effective("x11"),
    }),
    true,
  );
  assert.equal(
    shouldPositionDictationPill("linux", {
      env: { XDG_SESSION_TYPE: "x11" },
      commandLine: effective("wayland"),
    }),
    false,
  );
  assert.equal(
    shouldPositionDictationPill("linux", {
      env: { XDG_SESSION_TYPE: "wayland" },
      argv: ["aiden-agent", "--ozone-platform=x11"],
    }),
    true,
  );
  assert.equal(
    shouldPositionDictationPill("linux", {
      env: { XDG_SESSION_TYPE: "x11" },
      argv: ["aiden-agent", "--ozone-platform-hint=wayland"],
    }),
    true,
  );
});
