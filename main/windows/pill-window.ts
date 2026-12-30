// Floating transcribe pill: a small frameless, transparent, always-on-top
// window that lives for the app's lifetime and surfaces over whichever app is
// focused while global dictation runs. Recording capture happens in this
// window's renderer, so dictation works even when the main window is closed.

import { app, BrowserWindow, logger, registerBroadcastReceiver, screen } from "../platform.js";
import { isShutdownCommitted } from "../process-quit-fence.js";
import { PILL_NOTIFICATION_CHANNELS } from "../../renderer/pill-preload-channels.js";
import type { IpcMainInvokeEvent } from "electron";
import { getPillPreloadPath, getWindowUrl } from "./window-paths.js";
import { isTrustedAuxSender } from "./aux-window-security.js";
import { canPositionFloatingWindowFor } from "./pill-window-platform.js";
import { markAuxiliaryWindow, setAuxiliaryBackgroundThrottling } from "./auxiliary-windows.js";

const PILL_WIDTH = 280;
const PILL_HEIGHT = 56;
/** Gap between the pill and the bottom of the usable work area (Dock-aware). */
const PILL_BOTTOM_OFFSET = 15;

let pillWindow: BrowserWindow | null = null;
let loading: Promise<BrowserWindow> | null = null;
/** The pill being created, so destroyPill() can reach it before it loads. */
let loadingWindow: BrowserWindow | null = null;
let pillUrl = "";

function positionPill(window: BrowserWindow): void {
  if (!canPositionFloatingWindowFor(app.commandLine)) return;
  const display = screen.getDisplayNearestPoint(screen.getCursorScreenPoint());
  const { workArea } = display;
  window.setBounds({
    x: Math.round(workArea.x + (workArea.width - PILL_WIDTH) / 2),
    y: Math.round(workArea.y + workArea.height - PILL_HEIGHT - PILL_BOTTOM_OFFSET),
    width: PILL_WIDTH,
    height: PILL_HEIGHT,
  });
}

async function createPillWindow(): Promise<BrowserWindow> {
  if (isShutdownCommitted()) {
    throw new Error("Pill window creation refused after application shutdown committed.");
  }
  const window = new BrowserWindow({
    title: "Aiden Dictation",
    width: PILL_WIDTH,
    height: PILL_HEIGHT,
    frame: false,
    transparent: true,
    hasShadow: false,
    alwaysOnTop: true,
    focusable: false,
    skipTaskbar: true,
    resizable: false,
    minimizable: false,
    maximizable: false,
    closable: false,
    show: false,
    webPreferences: {
      preload: getPillPreloadPath(),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      // Throttle while hidden/pre-warmed; disabled dynamically while shown for recording.
      backgroundThrottling: true,
    },
  });

  // The pill is never an app window: it must not keep Linux or Windows
  // running after the last real window closes, and app UI never targets it.
  markAuxiliaryWindow(window);
  // The pill hears only the notifications its preload forwards.
  registerBroadcastReceiver(window, PILL_NOTIFICATION_CHANNELS);

  // Float above other apps (including fullscreen spaces) without stealing focus.
  window.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true });
  window.setAlwaysOnTop(true, process.platform === "darwin" ? "status" : "normal");

  loadingWindow = window;
  window.on("hide", () => {
    setAuxiliaryBackgroundThrottling(window, true);
  });
  window.on("closed", () => {
    if (pillWindow === window) pillWindow = null;
    if (loadingWindow === window) loadingWindow = null;
  });

  const loaded = new Promise<BrowserWindow>((resolve, reject) => {
    window.webContents.once("did-finish-load", () => resolve(window));
    // A pill destroyed mid-load never finishes; settle its waiters instead.
    window.once("closed", () => reject(new Error("Pill window closed before it loaded")));
    window.webContents.once("did-fail-load", (_event, code, description) =>
      reject(new Error(`Pill window failed to load (${code}): ${description}`)),
    );
  });

  const url = getWindowUrl("pill.html");
  pillUrl = url;
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event) => {
    if (event.url !== pillUrl) event.preventDefault();
  });
  logger.info("pill", "Loading dictation pill", { url });
  void window.loadURL(url);
  return loaded;
}

async function ensurePill(): Promise<{ window: BrowserWindow; created: boolean }> {
  if (pillWindow && !pillWindow.isDestroyed()) return { window: pillWindow, created: false };
  if (!loading) {
    loading = createPillWindow().finally(() => {
      loading = null;
      loadingWindow = null;
    });
  }
  pillWindow = await loading;
  return { window: pillWindow, created: true };
}

/**
 * Load the pill hidden, so the first dictation press skips the window load.
 * Resolves true when this created a new renderer document.
 */
export async function preparePill(): Promise<boolean> {
  if (isShutdownCommitted()) return false;
  const { created } = await ensurePill();
  if (isShutdownCommitted()) {
    destroyPill();
    return false;
  }
  return created;
}

/**
 * Show the pill over the display containing the mouse cursor, resolving once
 * its renderer is ready to receive dictation state broadcasts.
 */
export async function showPill(): Promise<boolean> {
  if (isShutdownCommitted()) return false;
  const { window, created } = await ensurePill();
  if (isShutdownCommitted()) {
    destroyPill();
    return false;
  }
  if (window.isDestroyed()) return false;
  positionPill(window);
  setAuxiliaryBackgroundThrottling(window, false);
  window.showInactive();
  return created;
}

export function hidePill(): void {
  if (pillWindow && !pillWindow.isDestroyed()) {
    pillWindow.hide();
    setAuxiliaryBackgroundThrottling(pillWindow, true);
  }
}

export function destroyPill(): void {
  if (pillWindow && !pillWindow.isDestroyed()) pillWindow.destroy();
  pillWindow = null;
  if (loadingWindow && !loadingWindow.isDestroyed()) loadingWindow.destroy();
  loadingWindow = null;
}

export function isCurrentPillEvent(event: IpcMainInvokeEvent): boolean {
  const current = pillWindow && !pillWindow.isDestroyed() ? pillWindow.webContents.id : null;
  const frame = event.senderFrame;
  if (!frame) return false;
  return isTrustedAuxSender(current, pillUrl, {
    webContentsId: event.sender.id,
    frameUrl: frame.url,
    isMainFrame: frame === event.sender.mainFrame,
  });
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("pillWindow", { destroyPill, isCurrentPillEvent });
