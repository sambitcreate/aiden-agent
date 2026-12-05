import type { BrowserWindowConstructorOptions } from "electron";
import type { AppearanceConfig } from "../../renderer/shared/appearance.js";
import {
  WINDOW_CHROME_ARGUMENT,
  WINDOW_MENU_ARGUMENT,
  isTilingWindowManager,
  type WindowChrome,
} from "../../renderer/shared/window-chrome.js";

export type MainWindowVibrancy = "sidebar" | null;

export interface MainWindowVibrancyTarget {
  isDestroyed(): boolean;
  setVibrancy(type: MainWindowVibrancy): void;
}

/** Resolve whether the active theme variant enables macOS sidebar vibrancy. */
export function resolveMainWindowTranslucentSidebar(
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
): boolean {
  const isDark =
    appearance.mode === "dark" ||
    (appearance.mode === "system" && systemPrefersDark);
  return isDark ? appearance.dark.translucentSidebar : appearance.light.translucentSidebar;
}

/** Resolve the Electron BrowserWindow vibrancy setting for the active appearance. */
export function resolveMainWindowVibrancy(
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
  platform: NodeJS.Platform = process.platform,
): MainWindowVibrancy {
  if (platform !== "darwin") return null;
  return resolveMainWindowTranslucentSidebar(appearance, systemPrefersDark) ? "sidebar" : null;
}

/** Sync macOS sidebar vibrancy on a live main window when vibrancy actually changes. */
export function syncMainWindowVibrancy(
  window: MainWindowVibrancyTarget | null | undefined,
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
  platform: NodeJS.Platform = process.platform,
  previousVibrancy?: MainWindowVibrancy,
): MainWindowVibrancy | undefined {
  if (platform !== "darwin" || !window || window.isDestroyed()) return undefined;
  const next = resolveMainWindowVibrancy(appearance, systemPrefersDark, platform);
  if (next !== previousVibrancy) {
    window.setVibrancy(next);
  }
  return next;
}

export function mainWindowOptions(
  preload: string,
  platform: NodeJS.Platform = process.platform,
  dark = false,
  chrome: WindowChrome = platform === "darwin" ? "mac" : "system",
  translucentSidebar = true,
  env: Readonly<Record<string, string | undefined>> = {},
): BrowserWindowConstructorOptions {
  const hideTilingMenuBar =
    platform === "linux" && chrome === "system" && isTilingWindowManager(env);
  const showWindowMenu = chrome === "aiden" || hideTilingMenuBar;
  const shared: BrowserWindowConstructorOptions = {
    width: 1000,
    height: 700,
    minWidth: 390,
    minHeight: 456,
    show: false,
    webPreferences: {
      preload,
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      // The preload reads these synchronously so the first paint already lays
      // the top bar out for the right window controls and menu button.
      additionalArguments: [
        `${WINDOW_CHROME_ARGUMENT}${chrome}`,
        `${WINDOW_MENU_ARGUMENT}${showWindowMenu ? "1" : "0"}`,
      ],
    },
  };
  if (platform !== "darwin") {
    return {
      ...shared,
      // An opaque semantic surface avoids transparency artifacts under Wayland.
      backgroundColor: dark ? "#181b21" : "#f6f7f9",
      // "aiden": no desktop title bar or menu bar; the renderer draws the
      // window controls inside its own 52px top bar. "system": the
      // compositor owns the title bar and window shadow. On tiling WMs, auto-
      // hide the unthemed GTK menu strip and surface the menu via the in-bar
      // menu button so compositors like Hyprland/hyprbars don't get double
      // titlebars or an unthemed menu bar.
      titleBarStyle: chrome === "aiden" ? "hidden" : "default",
      ...(hideTilingMenuBar ? { autoHideMenuBar: true } : {}),
      transparent: false,
    };
  }
  return {
    ...shared,
    titleBarStyle: "hiddenInset",
    // Center the 12px macOS window controls in the renderer's 52px top bar.
    trafficLightPosition: { x: 14, y: 20 },
    backgroundColor: "#00000000",
    transparent: true,
    vibrancy: translucentSidebar ? "sidebar" : undefined,
    ...(translucentSidebar ? { visualEffectState: "followWindow" as const } : {}),
  };
}
