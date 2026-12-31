import assert from "node:assert/strict";
import test from "node:test";
import {
  applyLinuxPasswordStore,
  isChromiumRecognizedLinuxDesktop,
  probeLinuxSecretServiceBackend,
  resolveLinuxPasswordStore,
  resolveLinuxSessionBusAddress,
  selectBackendFromDbusNamesOutput,
  type DbusProbeRunner,
  type LinuxPasswordStoreCommandLine,
} from "./linux-password-store.js";

function createCommandLine(initial: Record<string, string> = {}) {
  const switches = new Map<string, string>(Object.entries(initial));
  const appended: Array<{ name: string; value?: string }> = [];
  const commandLine: LinuxPasswordStoreCommandLine = {
    hasSwitch: (name) => switches.has(name),
    getSwitchValue: (name) => switches.get(name) ?? "",
    appendSwitch: (name, value) => {
      appended.push({ name, value });
      switches.set(name, value ?? "");
    },
  };
  return { commandLine, appended, switches };
}

test("desktop recognition leaves GNOME/KDE native while probing Hyprland and tiling sessions", () => {
  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "Hyprland" }), false);
  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "sway" }), false);
  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "niri" }), false);
  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "COSMIC" }), false);
  assert.equal(isChromiumRecognizedLinuxDesktop({}), false);

  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "ubuntu:GNOME" }), true);
  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "KDE" }), true);
  assert.equal(isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "XFCE" }), true);
  assert.equal(isChromiumRecognizedLinuxDesktop({ DESKTOP_SESSION: "plasma" }), true);
  assert.equal(isChromiumRecognizedLinuxDesktop({ KDE_FULL_SESSION: "true" }), true);
  assert.equal(isChromiumRecognizedLinuxDesktop({ DESKTOP_SESSION: "mate" }), true);
  // Like Chromium, an unmatched XDG_CURRENT_DESKTOP still falls through to the
  // older variables, so a KDE session Chromium maps to KWallet keeps KWallet.
  assert.equal(
    isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "sway", KDE_FULL_SESSION: "true" }),
    true,
  );
  assert.equal(
    isChromiumRecognizedLinuxDesktop({ XDG_CURRENT_DESKTOP: "Hyprland", DESKTOP_SESSION: "xfce" }),
    true,
  );
});

test("session bus resolution honors DBUS_SESSION_BUS_ADDRESS and falls back to XDG_RUNTIME_DIR/bus", () => {
  assert.equal(
    resolveLinuxSessionBusAddress(
      { DBUS_SESSION_BUS_ADDRESS: "unix:path=/run/user/1000/bus" },
      () => false,
    ),
    "unix:path=/run/user/1000/bus",
  );
  assert.equal(
    resolveLinuxSessionBusAddress(
      { DBUS_SESSION_BUS_ADDRESS: "tcp:host=127.0.0.1,port=1234" },
      () => true,
    ),
    null,
  );
  // Address lists probe the first local Unix entry and skip other transports.
  assert.equal(
    resolveLinuxSessionBusAddress(
      {
        DBUS_SESSION_BUS_ADDRESS:
          "tcp:host=127.0.0.1,port=1234;unix:path=/run/user/1000/bus;unix:abstract=/tmp/dbus-x",
      },
      () => false,
    ),
    "unix:path=/run/user/1000/bus",
  );
  assert.equal(
    resolveLinuxSessionBusAddress(
      { DBUS_SESSION_BUS_ADDRESS: "tcp:host=127.0.0.1,port=1234;autolaunch:" },
      () => true,
    ),
    null,
  );
  assert.equal(
    resolveLinuxSessionBusAddress(
      { XDG_RUNTIME_DIR: "/run/user/1000" },
      (candidate) => candidate === "/run/user/1000/bus",
    ),
    "unix:path=/run/user/1000/bus",
  );
  assert.equal(
    resolveLinuxSessionBusAddress({ XDG_RUNTIME_DIR: "/run/user/1000" }, () => false),
    null,
  );
  assert.equal(
    resolveLinuxSessionBusAddress({ XDG_RUNTIME_DIR: "relative/dir" }, () => true),
    null,
  );
});

test("D-Bus name parsing matches exact Secret Service and KWallet names across tool output formats", () => {
  assert.equal(
    selectBackendFromDbusNamesOutput(
      'string "org.freedesktop.DBus"\nstring "org.freedesktop.secrets"\n',
    ),
    "gnome-libsecret",
  );
  assert.equal(
    selectBackendFromDbusNamesOutput("(['org.freedesktop.DBus', 'org.kde.kwalletd6'],)"),
    "kwallet6",
  );
  assert.equal(
    selectBackendFromDbusNamesOutput('as 2 "org.freedesktop.DBus" "org.kde.kwalletd5"'),
    "kwallet5",
  );
  // Secret Service takes priority over KWallet when both appear on a non-KDE session.
  assert.equal(
    selectBackendFromDbusNamesOutput("(['org.kde.kwalletd6', 'org.freedesktop.secrets'],)"),
    "gnome-libsecret",
  );
  // Substring spoofs must not match.
  assert.equal(
    selectBackendFromDbusNamesOutput(
      'string "org.freedesktop.secrets.spoof"\nstring "com.evil.org.kde.kwalletd6"\n',
    ),
    null,
  );
});

test("applyLinuxPasswordStore selects gnome-libsecret on Hyprland via XDG_RUNTIME_DIR/bus fallback", () => {
  const { commandLine, appended } = createCommandLine();
  const calls: Array<{ command: string; args: readonly string[]; bus?: string }> = [];
  const runProbe: DbusProbeRunner = (command, args, env) => {
    calls.push({ command, args, bus: env.DBUS_SESSION_BUS_ADDRESS });
    if (command === "dbus-send") return { status: null, stdout: "", errorCode: "ENOENT" };
    return {
      status: 0,
      stdout: "(['org.freedesktop.DBus', 'org.freedesktop.secrets'],)",
    };
  };

  const selected = applyLinuxPasswordStore(commandLine, {
    platform: "linux",
    env: {
      XDG_CURRENT_DESKTOP: "Hyprland",
      XDG_RUNTIME_DIR: "/run/user/1000",
    },
    argv: ["aiden-agent"],
    isUnixSocket: (candidate) => candidate === "/run/user/1000/bus",
    runProbe,
  });

  assert.equal(selected, "gnome-libsecret");
  assert.deepEqual(appended, [{ name: "password-store", value: "gnome-libsecret" }]);
  assert.equal(calls.length, 2);
  assert.equal(calls[0]?.command, "dbus-send");
  assert.equal(calls[1]?.command, "gdbus");
  assert.equal(calls[1]?.bus, "unix:path=/run/user/1000/bus");
});

test("falls back to activatable services and to KWallet when Secret Service is absent", () => {
  const calls: string[] = [];
  const activatableProbe: DbusProbeRunner = (command, args) => {
    calls.push(`${command}:${args[args.length - 1]}`);
    if (args[args.length - 1]?.endsWith("ListNames")) {
      return { status: 0, stdout: 'string "org.freedesktop.DBus"\n' };
    }
    return { status: 0, stdout: 'string "org.kde.kwalletd6"\n' };
  };

  assert.equal(
    probeLinuxSecretServiceBackend("unix:path=/run/user/1000/bus", {
      env: { PATH: "/usr/bin:/bin" },
      runProbe: activatableProbe,
    }),
    "kwallet6",
  );
  assert.deepEqual(calls, [
    "dbus-send:org.freedesktop.DBus.ListNames",
    "dbus-send:org.freedesktop.DBus.ListActivatableNames",
  ]);
});

test("skips probing when --password-store is explicit, off Linux, or on recognized desktops", () => {
  let probeCalled = false;
  const runProbe: DbusProbeRunner = () => {
    probeCalled = true;
    return { status: 0, stdout: 'string "org.freedesktop.secrets"\n' };
  };

  const explicitCommandLine = createCommandLine({ "password-store": "kwallet6" });
  assert.equal(
    applyLinuxPasswordStore(explicitCommandLine.commandLine, {
      platform: "linux",
      env: {
        XDG_CURRENT_DESKTOP: "Hyprland",
        DBUS_SESSION_BUS_ADDRESS: "unix:path=/run/user/1000/bus",
      },
      argv: ["aiden-agent"],
      runProbe,
    }),
    null,
  );
  assert.equal(explicitCommandLine.appended.length, 0);

  const explicitArgv = createCommandLine();
  assert.equal(
    applyLinuxPasswordStore(explicitArgv.commandLine, {
      platform: "linux",
      env: {
        XDG_CURRENT_DESKTOP: "Hyprland",
        DBUS_SESSION_BUS_ADDRESS: "unix:path=/run/user/1000/bus",
      },
      argv: ["aiden-agent", "--password-store=basic"],
      runProbe,
    }),
    null,
  );
  assert.equal(explicitArgv.appended.length, 0);

  const darwin = createCommandLine();
  assert.equal(
    resolveLinuxPasswordStore(darwin.commandLine, {
      platform: "darwin",
      env: { DBUS_SESSION_BUS_ADDRESS: "unix:path=/run/user/1000/bus" },
      argv: ["aiden-agent"],
      runProbe,
    }),
    null,
  );

  const kde = createCommandLine();
  assert.equal(
    resolveLinuxPasswordStore(kde.commandLine, {
      platform: "linux",
      env: { XDG_CURRENT_DESKTOP: "KDE", DBUS_SESSION_BUS_ADDRESS: "unix:path=/run/user/1000/bus" },
      argv: ["aiden-agent"],
      runProbe,
    }),
    null,
  );

  assert.equal(probeCalled, false);
});

test("fails closed without appending basic_text when D-Bus is unavailable or has no keyring", () => {
  const { commandLine, appended } = createCommandLine();
  const selected = applyLinuxPasswordStore(commandLine, {
    platform: "linux",
    env: {
      XDG_CURRENT_DESKTOP: "Hyprland",
      DBUS_SESSION_BUS_ADDRESS: "unix:path=/run/user/1000/bus",
    },
    argv: ["aiden-agent"],
    runProbe: () => ({ status: 1, stdout: "" }),
  });

  assert.equal(selected, null);
  assert.equal(appended.length, 0);
});
