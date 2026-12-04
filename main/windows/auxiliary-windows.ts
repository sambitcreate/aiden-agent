/**
 * Helper windows (the hidden visual snapshot renderer, the dictation pill,
 * Quick Chat, and the Bot bubble overlays) that must never be treated as an
 * application window: not focused for the user, not chosen as a target for
 * app UI, and never the reason the app stays open after its last real window
 * closes.
 */
const auxiliary = new WeakSet<object>();

export function markAuxiliaryWindow(window: object): void {
  auxiliary.add(window);
}

export function isAuxiliaryWindow(window: object): boolean {
  return auxiliary.has(window);
}

export interface ThrottlingWindow {
  isDestroyed(): boolean;
  readonly webContents: {
    isDestroyed(): boolean;
    setBackgroundThrottling(allowed: boolean): void;
  };
}

/**
 * Enable or disable Chromium background throttling on an auxiliary window
 * without touching a destroyed BrowserWindow or WebContents.
 */
export function setAuxiliaryBackgroundThrottling(
  window: ThrottlingWindow | null | undefined,
  allowed: boolean,
): boolean {
  if (!window || window.isDestroyed() || window.webContents.isDestroyed()) return false;
  window.webContents.setBackgroundThrottling(allowed);
  return true;
}
