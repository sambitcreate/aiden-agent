import assert from "node:assert/strict";
import test from "node:test";
import {
  hasCliSwitch,
  isWaylandSession,
  readCliSwitchValue,
  resolveLinuxDisplayBackend,
  type LinuxCommandLineLike,
} from "./linux-display-backend-core.js";

function commandLine(switches: Record<string, string>): LinuxCommandLineLike {
  return {
    hasSwitch: (name) => Object.prototype.hasOwnProperty.call(switches, name),
    getSwitchValue: (name) => switches[name] ?? "",
  };
}

test("session detection identifies Wayland from XDG_SESSION_TYPE or WAYLAND_DISPLAY", () => {
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "wayland" }), true);
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "Wayland" }), true);
  assert.equal(isWaylandSession({ WAYLAND_DISPLAY: "wayland-1" }), true);
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "tty", WAYLAND_DISPLAY: "wayland-0" }), true);
  assert.equal(isWaylandSession({ XDG_SESSION_TYPE: "x11", DISPLAY: ":0" }), false);
  assert.equal(isWaylandSession({ WAYLAND_DISPLAY: "   " }), false);
  assert.equal(isWaylandSession({}), false);
});

test("CLI switch parsing handles equals, split arguments, overrides, and -- terminator", () => {
  assert.equal(readCliSwitchValue(["aiden", "--ozone-platform=x11"], "ozone-platform"), "x11");
  assert.equal(
    readCliSwitchValue(["aiden", "--ozone-platform", "wayland"], "ozone-platform"),
    "wayland",
  );
  assert.equal(
    readCliSwitchValue(
      ["aiden", "--ozone-platform=wayland", "--ozone-platform=x11"],
      "ozone-platform",
    ),
    "x11",
  );
  assert.equal(
    readCliSwitchValue(["aiden", "--", "--ozone-platform=wayland"], "ozone-platform"),
    undefined,
  );
  assert.equal(hasCliSwitch(["aiden", "--password-store"], "password-store"), true);
  assert.equal(hasCliSwitch(["aiden", "--", "--password-store=basic"], "password-store"), false);
});

test("resolveLinuxDisplayBackend follows Chromium: --ozone-platform wins, then the session", () => {
  const waylandSession = { XDG_SESSION_TYPE: "wayland", WAYLAND_DISPLAY: "wayland-0" };
  const x11Session = { XDG_SESSION_TYPE: "x11", DISPLAY: ":0" };

  // Session fallback when no switch is present.
  assert.equal(resolveLinuxDisplayBackend({ env: waylandSession, argv: [] }), "wayland");
  assert.equal(resolveLinuxDisplayBackend({ env: x11Session, argv: [] }), "x11");
  assert.equal(resolveLinuxDisplayBackend({ env: {}, argv: [] }), "x11");

  // Hints and Ozone environment variables are not Chromium selectors, so stale
  // values never move the backend away from what Chromium picked.
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...x11Session, ELECTRON_OZONE_PLATFORM_HINT: "wayland", OZONE_PLATFORM: "wayland" },
      argv: ["aiden-agent", "--ozone-platform-hint=wayland"],
    }),
    "x11",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...waylandSession, ELECTRON_OZONE_PLATFORM_HINT: "x11", OZONE_PLATFORM: "x11" },
      commandLine: commandLine({ "ozone-platform-hint": "x11" }),
    }),
    "wayland",
  );

  // The effective --ozone-platform on Electron's command line wins over the session.
  assert.equal(
    resolveLinuxDisplayBackend({
      env: waylandSession,
      commandLine: commandLine({ "ozone-platform": "x11" }),
      argv: ["aiden-agent", "--ozone-platform=wayland"],
    }),
    "x11",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: x11Session,
      commandLine: commandLine({ "ozone-platform": "wayland" }),
    }),
    "wayland",
  );
  // A user-passed switch in argv is honored when no command line is available.
  assert.equal(
    resolveLinuxDisplayBackend({
      env: x11Session,
      argv: ["aiden-agent", "--ozone-platform", "wayland"],
    }),
    "wayland",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: waylandSession,
      commandLine: commandLine({ "ozone-platform": "headless" }),
    }),
    "x11",
  );
});
