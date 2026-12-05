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

test("resolveLinuxDisplayBackend follows Ozone CLI, hint, environment, and session precedence", () => {
  const waylandSession = { XDG_SESSION_TYPE: "wayland", WAYLAND_DISPLAY: "wayland-0" };
  const x11Session = { XDG_SESSION_TYPE: "x11", DISPLAY: ":0" };

  // Session fallback
  assert.equal(resolveLinuxDisplayBackend({ env: waylandSession, argv: [] }), "wayland");
  assert.equal(resolveLinuxDisplayBackend({ env: x11Session, argv: [] }), "x11");
  assert.equal(resolveLinuxDisplayBackend({ env: {}, argv: [] }), "x11");

  // ELECTRON_OZONE_PLATFORM_HINT overrides session
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...waylandSession, ELECTRON_OZONE_PLATFORM_HINT: "x11" },
      argv: [],
    }),
    "x11",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...x11Session, ELECTRON_OZONE_PLATFORM_HINT: "wayland" },
      argv: [],
    }),
    "wayland",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...waylandSession, ELECTRON_OZONE_PLATFORM_HINT: "auto" },
      argv: [],
    }),
    "wayland",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...x11Session, ELECTRON_OZONE_PLATFORM_HINT: "auto" },
      argv: [],
    }),
    "x11",
  );

  // OZONE_PLATFORM overrides ELECTRON_OZONE_PLATFORM_HINT
  assert.equal(
    resolveLinuxDisplayBackend({
      env: {
        ...waylandSession,
        ELECTRON_OZONE_PLATFORM_HINT: "wayland",
        OZONE_PLATFORM: "x11",
      },
      argv: [],
    }),
    "x11",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: {
        ...x11Session,
        ELECTRON_OZONE_PLATFORM_HINT: "x11",
        OZONE_PLATFORM: "wayland",
      },
      argv: [],
    }),
    "wayland",
  );

  // --ozone-platform-hint CLI switch overrides environment variables
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...waylandSession, OZONE_PLATFORM: "wayland" },
      argv: ["aiden-agent", "--ozone-platform-hint=x11"],
    }),
    "x11",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...x11Session, ELECTRON_OZONE_PLATFORM_HINT: "x11" },
      commandLine: commandLine({ "ozone-platform-hint": "wayland" }),
    }),
    "wayland",
  );

  // --ozone-platform CLI switch takes highest precedence
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...waylandSession, OZONE_PLATFORM: "wayland" },
      commandLine: commandLine({
        "ozone-platform": "x11",
        "ozone-platform-hint": "wayland",
      }),
    }),
    "x11",
  );
  assert.equal(
    resolveLinuxDisplayBackend({
      env: { ...x11Session, OZONE_PLATFORM: "x11" },
      argv: ["aiden-agent", "--ozone-platform-hint=x11", "--ozone-platform", "wayland"],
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
