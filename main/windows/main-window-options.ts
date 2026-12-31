import type { BrowserWindowConstructorOptions } from "electron";
import type { AppearanceConfig } from "../../renderer/shared/appearance.js";
import {
  WINDOW_CHROME_ARGUMENT,
  WINDOW_MENU_ARGUMENT,
  isTilingWindowManager,
  type WindowChrome,
} from "../../renderer/shared/window-chrome.js";

export type MainWindowVibrancy = "sidebar" | null;

/** The macOS window fill and vibrancy behind the renderer's surface. */
export interface MainWindowBackdrop {
  vibrancy: MainWindowVibrancy;
  backgroundColor: string;
}

export interface MainWindowBackdropTarget {
  isDestroyed(): boolean;
  setVibrancy(type: MainWindowVibrancy): void;
  setBackgroundColor(backgroundColor: string): void;
}

const CLEAR_WINDOW_BACKGROUND = "#00000000";
const DEFAULT_DARK_BACKGROUND = "#181b21";
const DEFAULT_LIGHT_BACKGROUND = "#f6f7f9";

/** Resolve whether the active theme variant enables macOS sidebar vibrancy. */
export function resolveMainWindowTranslucentSidebar(
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
): boolean {
  const isDark = appearance.mode === "dark" || (appearance.mode === "system" && systemPrefersDark);
  return isDark ? appearance.dark.translucentSidebar : appearance.light.translucentSidebar;
}

/** Resolve the opaque backing color for the active theme variant. */
export function resolveMainWindowOpaqueBackground(
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
): string {
  const isDark = appearance.mode === "dark" || (appearance.mode === "system" && systemPrefersDark);
  const variant = isDark ? appearance.dark : appearance.light;
  const candidate = variant.background?.trim();
  if (candidate && /^#[0-9a-f]{6}$/i.test(candidate)) return candidate.toLowerCase();
  return isDark ? DEFAULT_DARK_BACKGROUND : DEFAULT_LIGHT_BACKGROUND;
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

/** Resolve the macOS window backdrop: clear over sidebar vibrancy, or the active opaque fill. */
export function resolveMainWindowBackdrop(
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
): MainWindowBackdrop {
  return resolveMainWindowTranslucentSidebar(appearance, systemPrefersDark)
    ? { vibrancy: "sidebar", backgroundColor: CLEAR_WINDOW_BACKGROUND }
    : {
        vibrancy: null,
        backgroundColor: resolveMainWindowOpaqueBackground(appearance, systemPrefersDark),
      };
}

/** Sync macOS sidebar vibrancy and backing opacity on a live main window in a flash-free order. */
export function syncMainWindowBackdrop(
  window: MainWindowBackdropTarget | null | undefined,
  appearance: Pick<AppearanceConfig, "mode" | "light" | "dark">,
  systemPrefersDark: boolean,
  platform: NodeJS.Platform = process.platform,
  previous?: MainWindowBackdrop,
): MainWindowBackdrop | undefined {
  if (platform !== "darwin" || !window || window.isDestroyed()) return undefined;
  const next = resolveMainWindowBackdrop(appearance, systemPrefersDark);
  // Clear the fill before vibrancy appears, and drop vibrancy before the fill turns opaque,
  // so no frame shows the desktop unblurred.
  if (next.vibrancy && next.backgroundColor !== previous?.backgroundColor) {
    window.setBackgroundColor(next.backgroundColor);
  }
  if (next.vibrancy !== previous?.vibrancy) {
    window.setVibrancy(next.vibrancy);
  }
  if (!next.vibrancy && next.backgroundColor !== previous?.backgroundColor) {
    window.setBackgroundColor(next.backgroundColor);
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
  opaqueBackgroundColor?: string,
): BrowserWindowConstructorOptions {
  const hideTilingMenuBar =
    platform === "linux" && chrome === "system" && isTilingWindowManager(env);
  const showWindowMenu = chrome === "aiden" || hideTilingMenuBar;
  const resolvedOpaqueBackground =
    opaqueBackgroundColor && /^#[0-9a-f]{6}$/i.test(opaqueBackgroundColor)
      ? opaqueBackgroundColor.toLowerCase()
      : dark
        ? DEFAULT_DARK_BACKGROUND
        : DEFAULT_LIGHT_BACKGROUND;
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
      backgroundColor: resolvedOpaqueBackground,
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
    backgroundColor: translucentSidebar ? "#00000000" : resolvedOpaqueBackground,
    // Keep the native NSWindow opaque on macOS: vibrancy ("sidebar") still
    // blends through semi-transparent sidebar CSS while WindowServer keeps
    // cached rectangular window shadows instead of per-frame alpha shadows.
    transparent: false,
    vibrancy: translucentSidebar ? "sidebar" : undefined,
    ...(translucentSidebar ? { visualEffectState: "followWindow" as const } : {}),
  };
}
