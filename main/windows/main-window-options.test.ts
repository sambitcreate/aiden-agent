import assert from "node:assert/strict";
import test from "node:test";

import { createDefaultAppearanceConfig } from "../../renderer/shared/appearance.js";
import { windowChromeFromArgv, windowMenuFromArgv } from "../../renderer/shared/window-chrome.js";
import {
  mainWindowOptions,
  resolveMainWindowOpaqueBackground,
  resolveMainWindowTranslucentSidebar,
  resolveMainWindowVibrancy,
  syncMainWindowBackdrop,
} from "./main-window-options.js";

test("macOS keeps inset vibrancy on an opaque native NSWindow", () => {
  const options = mainWindowOptions("/tmp/preload.cjs", "darwin");
  assert.equal(options.titleBarStyle, "hiddenInset");
  assert.equal(options.transparent, false);
  assert.equal(options.backgroundColor, "#00000000");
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

test("macOS disables vibrancy and restores an opaque backing color when translucentSidebar is false", () => {
  const lightOptions = mainWindowOptions("/tmp/preload.cjs", "darwin", false, "mac", false);
  assert.equal(lightOptions.titleBarStyle, "hiddenInset");
  assert.equal(lightOptions.transparent, false);
  assert.equal(lightOptions.backgroundColor, "#f6f7f9");
  assert.equal(lightOptions.vibrancy, undefined);
  assert.equal(lightOptions.visualEffectState, undefined);

  const darkOptions = mainWindowOptions("/tmp/preload.cjs", "darwin", true, "mac", false);
  assert.equal(darkOptions.transparent, false);
  assert.equal(darkOptions.backgroundColor, "#181b21");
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

test("syncMainWindowBackdrop swaps vibrancy and fill in a flash-free order and skips no-ops", () => {
  const base = createDefaultAppearanceConfig();
  const darkSolid = {
    ...base,
    mode: "dark" as const,
    dark: { ...base.dark, translucentSidebar: false },
  };
  const customLightSolid = {
    ...base,
    mode: "light" as const,
    light: { ...base.light, translucentSidebar: false, background: "#f4efe6" },
  };
  const calls: string[] = [];
  const liveWindow = {
    isDestroyed: () => false,
    setVibrancy: (type: "sidebar" | null) => {
      calls.push(`vibrancy:${String(type)}`);
    },
    setBackgroundColor: (color: string) => {
      calls.push(`bg:${color}`);
    },
  };

  let applied = syncMainWindowBackdrop(liveWindow, base, false, "darwin");
  assert.deepEqual(applied, { vibrancy: "sidebar", backgroundColor: "#00000000" });
  assert.deepEqual(calls.splice(0), ["bg:#00000000", "vibrancy:sidebar"]);

  // Unchanged backdrop touches nothing.
  applied = syncMainWindowBackdrop(liveWindow, base, true, "darwin", applied);
  assert.deepEqual(calls.splice(0), []);

  // Vibrancy drops before opaque fill arrives so the desktop never shows unblurred.
  const darkExpectedBg = resolveMainWindowOpaqueBackground(darkSolid, false);
  applied = syncMainWindowBackdrop(liveWindow, darkSolid, false, "darwin", applied);
  assert.deepEqual(applied, { vibrancy: null, backgroundColor: darkExpectedBg });
  assert.deepEqual(calls.splice(0), ["vibrancy:null", `bg:${darkExpectedBg}`]);

  // A theme change without vibrancy updates only the custom opaque fill.
  applied = syncMainWindowBackdrop(liveWindow, customLightSolid, false, "darwin", applied);
  assert.deepEqual(applied, { vibrancy: null, backgroundColor: "#f4efe6" });
  assert.deepEqual(calls.splice(0), ["bg:#f4efe6"]);

  // Fill clears before vibrancy returns.
  applied = syncMainWindowBackdrop(liveWindow, base, false, "darwin", applied);
  assert.deepEqual(applied, { vibrancy: "sidebar", backgroundColor: "#00000000" });
  assert.deepEqual(calls.splice(0), ["bg:#00000000", "vibrancy:sidebar"]);

  assert.equal(syncMainWindowBackdrop(liveWindow, base, false, "linux", applied), undefined);
  assert.equal(
    syncMainWindowBackdrop({ ...liveWindow, isDestroyed: () => true }, base, false, "darwin"),
    undefined,
  );
  assert.equal(syncMainWindowBackdrop(null, base, false, "darwin", applied), undefined);
  assert.deepEqual(calls, []);
});
