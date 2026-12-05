import assert from "node:assert/strict";
import test from "node:test";

import { createDefaultAppearanceConfig } from "../../renderer/shared/appearance.js";
import { windowChromeFromArgv, windowMenuFromArgv } from "../../renderer/shared/window-chrome.js";
import {
  mainWindowOptions,
  resolveMainWindowTranslucentSidebar,
  resolveMainWindowVibrancy,
  syncMainWindowVibrancy,
  type MainWindowVibrancy,
} from "./main-window-options.js";

test("macOS keeps Aiden's inset transparent window treatment", () => {
  const options = mainWindowOptions("/tmp/preload.cjs", "darwin");
  assert.equal(options.titleBarStyle, "hiddenInset");
  assert.equal(options.transparent, true);
  assert.equal(options.vibrancy, "sidebar");
  assert.equal(options.visualEffectState, "followWindow");
  assert.deepEqual(options.trafficLightPosition, { x: 14, y: 20 });
  assert.equal(windowChromeFromArgv(options.webPreferences?.additionalArguments ?? []), "mac");
});

test("Linux with the system title bar uses compositor-owned opaque native chrome", () => {
  const options = mainWindowOptions("/tmp/preload.cjs", "linux", false, "system");
  assert.equal(options.titleBarStyle, "default");
  assert.equal(options.transparent, false);
  assert.equal(options.backgroundColor, "#f6f7f9");
  assert.equal(options.vibrancy, undefined);
  assert.equal(options.trafficLightPosition, undefined);
  assert.equal(options.webPreferences?.sandbox, true);
  assert.equal(options.autoHideMenuBar, undefined);
  assert.equal(windowChromeFromArgv(options.webPreferences?.additionalArguments ?? []), "system");
  assert.equal(windowMenuFromArgv(options.webPreferences?.additionalArguments ?? []), false);
  assert.equal(
    mainWindowOptions("/tmp/preload.cjs", "linux", true, "system").backgroundColor,
    "#181b21",
  );
});

test("Linux tiling WMs under system chrome auto-hide the GTK menu bar and enable the in-bar menu button", () => {
  for (const env of [
    { XDG_CURRENT_DESKTOP: "Hyprland" },
    { HYPRLAND_INSTANCE_SIGNATURE: "sig" },
    { XDG_CURRENT_DESKTOP: "sway" },
  ]) {
    const options = mainWindowOptions("/tmp/preload.cjs", "linux", true, "system", true, env);
    assert.equal(options.titleBarStyle, "default");
    assert.equal(options.autoHideMenuBar, true, JSON.stringify(env));
    assert.equal(windowChromeFromArgv(options.webPreferences?.additionalArguments ?? []), "system");
    assert.equal(windowMenuFromArgv(options.webPreferences?.additionalArguments ?? []), true);
  }
  const gnome = mainWindowOptions("/tmp/preload.cjs", "linux", true, "system", true, {
    XDG_CURRENT_DESKTOP: "ubuntu:GNOME",
  });
  assert.equal(gnome.autoHideMenuBar, undefined);
  assert.equal(windowMenuFromArgv(gnome.webPreferences?.additionalArguments ?? []), false);
});

test("Linux with Aiden's title bar hides the desktop frame and tells the renderer", () => {
  const options = mainWindowOptions("/tmp/preload.cjs", "linux", true, "aiden");
  assert.equal(options.titleBarStyle, "hidden");
  assert.equal(options.titleBarOverlay, undefined, "Aiden draws its own controls, not the overlay");
  assert.equal(options.transparent, false);
  assert.equal(options.backgroundColor, "#181b21");
  assert.equal(options.webPreferences?.sandbox, true);
  assert.equal(windowChromeFromArgv(options.webPreferences?.additionalArguments ?? []), "aiden");
  assert.equal(windowMenuFromArgv(options.webPreferences?.additionalArguments ?? []), true);
});

test("macOS disables vibrancy when translucentSidebar is false while keeping transparent window", () => {
  const options = mainWindowOptions("/tmp/preload.cjs", "darwin", false, "mac", false);
  assert.equal(options.titleBarStyle, "hiddenInset");
  assert.equal(options.transparent, true);
  assert.equal(options.backgroundColor, "#00000000");
  assert.equal(options.vibrancy, undefined);
  assert.equal(options.visualEffectState, undefined);
});

test("resolves sidebar vibrancy from appearance mode and system theme", () => {
  const base = createDefaultAppearanceConfig();
  const split = {
    ...base,
    mode: "system" as const,
    light: { ...base.light, translucentSidebar: true },
    dark: { ...base.dark, translucentSidebar: false },
  };

  assert.equal(resolveMainWindowTranslucentSidebar(split, false), true);
  assert.equal(resolveMainWindowTranslucentSidebar(split, true), false);
  assert.equal(resolveMainWindowVibrancy(split, false, "darwin"), "sidebar");
  assert.equal(resolveMainWindowVibrancy(split, true, "darwin"), null);
  assert.equal(resolveMainWindowVibrancy(split, false, "linux"), null);

  assert.equal(resolveMainWindowVibrancy({ ...split, mode: "light" }, true, "darwin"), "sidebar");
  assert.equal(resolveMainWindowVibrancy({ ...split, mode: "dark" }, false, "darwin"), null);
});

test("syncMainWindowVibrancy updates live macOS windows and skips destroyed or non-macOS windows", () => {
  const base = createDefaultAppearanceConfig();
  const darkSolid = {
    ...base,
    mode: "dark" as const,
    dark: { ...base.dark, translucentSidebar: false },
  };
  const calls: MainWindowVibrancy[] = [];
  const liveWindow = {
    isDestroyed: () => false,
    setVibrancy: (type: MainWindowVibrancy) => {
      calls.push(type);
    },
  };

  let applied = syncMainWindowVibrancy(liveWindow, base, false, "darwin");
  assert.equal(applied, "sidebar");
  // Same vibrancy ("sidebar") does not re-invoke setVibrancy.
  applied = syncMainWindowVibrancy(liveWindow, base, true, "darwin", applied);
  assert.equal(applied, "sidebar");
  // Actual transition ("sidebar" -> null -> "sidebar") updates once per change.
  applied = syncMainWindowVibrancy(liveWindow, darkSolid, false, "darwin", applied);
  assert.equal(applied, null);
  applied = syncMainWindowVibrancy(liveWindow, darkSolid, true, "darwin", applied);
  assert.equal(applied, null);
  applied = syncMainWindowVibrancy(liveWindow, base, false, "darwin", applied);
  assert.equal(applied, "sidebar");
  assert.deepEqual(calls, ["sidebar", null, "sidebar"]);

  assert.equal(syncMainWindowVibrancy(liveWindow, base, false, "linux", applied), undefined);
  assert.equal(
    syncMainWindowVibrancy(
      {
        isDestroyed: () => true,
        setVibrancy: (type) => {
          calls.push(type);
        },
      },
      base,
      false,
      "darwin",
    ),
    undefined,
  );
  assert.equal(syncMainWindowVibrancy(null, base, false, "darwin", applied), undefined);
  assert.deepEqual(calls, ["sidebar", null, "sidebar"]);
});
