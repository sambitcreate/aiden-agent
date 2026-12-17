// Opens a Bot connection's setup on the desktop: a connect card, a paired phone's
// "Finish on your Mac" request, or any other Bot surface asks for it by plugin id.
// Only catalog plugins that have a setup entry are accepted. The request goes to
// one window (focused, else most recently focused), so only one dialog opens.

import { BrowserWindow, app } from "electron";
import { isAuxiliaryWindow } from "../windows/auxiliary-windows.js";
import { logger } from "../platform.js";
import { isShutdownCommitted } from "../process-quit-fence.js";
import { registerTeardownStep, TEARDOWN_ORDER } from "../teardown-registry.js";
import { connectionSuggestionFor } from "../../renderer/shared/bot-connections.js";
import {
  connectionSetupTarget,
  createConnectionSetupFocusTracker,
  createFocusHistory,
} from "./bot-connection-setup-core.js";

export const BOT_CONNECTION_SETUP_CHANNEL = "bots:connections:setup";

const focusHistory = createFocusHistory();
const focusTracker = createConnectionSetupFocusTracker(app, focusHistory, isShutdownCommitted);
let teardownRegistered = false;

/** Stop following window focus and remove the `browser-window-focus` listener. */
export function disposeConnectionSetupFocusTracking(): void {
  focusTracker.dispose();
}

/** Start following window focus. Called once the app is ready. Returns an idempotent disposer. */
export function trackConnectionSetupFocus(): () => void {
  const dispose = focusTracker.track();
  if (focusTracker.isTracking() && !teardownRegistered) {
    teardownRegistered = true;
    registerTeardownStep({
      order: TEARDOWN_ORDER.LISTENERS,
      scope: "bots",
      label: "Bot connection setup focus tracking",
      run: () => {
        disposeConnectionSetupFocusTracking();
      },
    });
  }
  return dispose;
}

/**
 * The main window a Bot's main-initiated work should use: the focused one,
 * else the most recently focused, else the newest. `undefined` with no window.
 */
export function currentMainWindow(): BrowserWindow | undefined {
  trackConnectionSetupFocus();
  const windows = BrowserWindow.getAllWindows().filter((window) => !isAuxiliaryWindow(window));
  const target = connectionSetupTarget({
    all: () =>
      windows.map((window) => ({
        id: window.id,
        isDestroyed: () => window.isDestroyed() || window.webContents.isDestroyed(),
        isFocused: () => window.isFocused(),
        send: () => undefined,
      })),
    focusHistory: () => focusHistory.list(),
  });
  return target ? windows.find((window) => window.id === target.id) : undefined;
}

/** Returns false, and sends nothing, for a plugin Aiden cannot set up. */
export function openConnectionSetup(pluginId: string): boolean {
  if (!connectionSuggestionFor(pluginId)) return false;
  trackConnectionSetupFocus();
  const target = connectionSetupTarget({
    all: () =>
      BrowserWindow.getAllWindows()
        .filter((window) => !isAuxiliaryWindow(window))
        .map((window) => ({
          id: window.id,
          isDestroyed: () => window.isDestroyed() || window.webContents.isDestroyed(),
          isFocused: () => window.isFocused(),
          send: (channel: string, payload: unknown) => window.webContents.send(channel, payload),
        })),
    focusHistory: () => focusHistory.list(),
  });
  try {
    target?.send(BOT_CONNECTION_SETUP_CHANNEL, { pluginId });
  } catch (error) {
    logger.warn("bots", "Could not open connection setup.", error);
  }
  return true;
}
