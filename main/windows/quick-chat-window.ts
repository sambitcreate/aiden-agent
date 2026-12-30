// System-wide Floating Chat Starter (Quick Chat) BrowserWindow.
//
// Uses `type: "panel"` + `setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true, skipTransformProcessType: true })`
// on macOS so it floats cleanly over full-screen Spaces without hiding Aiden's Dock icon.
// Marked as an auxiliary window so it never keeps the process alive on Linux/Windows
// after the last main window closes, and is destroyed in both auxiliary release and quit.

import type { IpcMainInvokeEvent } from "electron";
import { shouldAllowAuxiliaryWindowClose } from "../application-lifecycle-core.js";
import { app, BrowserWindow, logger, registerBroadcastReceiver, screen } from "../platform.js";
import { isShutdownCommitted } from "../process-quit-fence.js";
import { QUICK_CHAT_NOTIFICATION_CHANNELS } from "../../renderer/quick-chat-preload-channels.js";
import type {
  QuickChatHandoffCompletePayload,
  QuickChatOpenSource,
  QuickChatWindowMode,
} from "../../renderer/shared/quick-chat.js";
import { configStore } from "../services/config-store.js";
import { captureAnalyticsReporter } from "../services/analytics/analytics-report.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { markAuxiliaryWindow, setAuxiliaryBackgroundThrottling } from "./auxiliary-windows.js";
import { getQuickChatPreloadPath, getWindowUrl } from "./window-paths.js";
import {
  applyQuickChatWaylandSize,
  computeQuickChatInitialBounds,
  computeQuickChatTransitionBounds,
  isWaylandQuickChat,
  quickChatStageSize,
  quickChatWindowOptions,
  resolveNextQuickChatMode,
  resolveQuickChatModeOnHide,
  shouldHideQuickChatOnBlur,
  shouldUseCompactQuickChatStage,
} from "./quick-chat-window-core.js";
import { isTrustedAuxSender } from "./aux-window-security.js";

const DEFAULT_BLUR_SUPPRESS_MS = 500;
const MAX_BLUR_SUPPRESS_MS = 10_000;

let quickChatWindow: BrowserWindow | null = null;
let loading: Promise<BrowserWindow> | null = null;
/** Track the window mid-load so destroyQuickChat() can tear it down safely. */
let loadingWindow: BrowserWindow | null = null;
let quickChatUrl = "";
let destroying = false;
let currentMode: QuickChatWindowMode = "starter";
let suppressBlurUntil = 0;
let cachedKeepOpenOnBlur = true;
/** Chat IDs explicitly created within this Quick Chat session (never unrelated chats). */
const authorizedQuickChatIds = new Set<string>();

export function authorizeQuickChatConversation(chatId: string): void {
  if (chatId) authorizedQuickChatIds.add(chatId);
}

export function revokeQuickChatConversation(chatId: string): void {
  authorizedQuickChatIds.delete(chatId);
}

export function assertQuickChatConversationAccess(event: IpcMainInvokeEvent, chatId: string): void {
  if (isCurrentQuickChatEvent(event) && !authorizedQuickChatIds.has(chatId)) {
    throw new Error("Unauthorized Quick Chat conversation access.");
  }
}

function cursorWorkArea() {
  const display = screen.getDisplayNearestPoint(screen.getCursorScreenPoint());
  return display.workArea;
}

function windowWorkArea(window: BrowserWindow) {
  const bounds = window.getBounds();
  const display = screen.getDisplayMatching(bounds);
  return display.workArea;
}

export function syncQuickChatSettings(settings: { quickChatKeepOpenOnBlur?: boolean }): void {
  cachedKeepOpenOnBlur = settings.quickChatKeepOpenOnBlur !== false;
}

async function refreshKeepOpenOnBlurSetting(): Promise<boolean> {
  try {
    const settings = await configStore.getSettings();
    syncQuickChatSettings(settings);
  } catch {
    // Keep prior cached preference on transient read failure.
  }
  return cachedKeepOpenOnBlur;
}

async function createQuickChatWindow(): Promise<BrowserWindow> {
  if (isShutdownCommitted()) {
    throw new Error("Quick Chat window creation refused after application shutdown committed.");
  }
  const window = new BrowserWindow(
    quickChatWindowOptions({
      preload: getQuickChatPreloadPath(),
      platform: process.platform,
      env: process.env,
      commandLine: app.commandLine,
    }),
  );

  // Never count as an app window: must not keep Linux/Windows running after main closes.
  markAuxiliaryWindow(window);
  // Only receive notifications explicitly allowed for Quick Chat.
  registerBroadcastReceiver(window, QUICK_CHAT_NOTIFICATION_CHANNELS, (channel, payload) => {
    if (channel !== "chats:metadata-updated") return true;
    const chatId =
      typeof payload === "object" && payload !== null && "chatId" in payload
        ? (payload as { chatId?: unknown }).chatId
        : undefined;
    return typeof chatId === "string" && authorizedQuickChatIds.has(chatId);
  });

  // CRITICAL on macOS: `skipTransformProcessType: true` prevents Electron from
  // hiding Aiden's Dock icon when showing over full-screen Spaces.
  window.setVisibleOnAllWorkspaces(true, {
    visibleOnFullScreen: true,
    ...(process.platform === "darwin" ? { skipTransformProcessType: true } : {}),
  });
  window.setAlwaysOnTop(true, process.platform === "darwin" ? "floating" : "normal");

  loadingWindow = window;
  window.on("hide", () => {
    setAuxiliaryBackgroundThrottling(window, true);
  });
  window.on("close", (event) => {
    if (
      !shouldAllowAuxiliaryWindowClose({ destroying, shutdownCommitted: isShutdownCommitted() })
    ) {
      event.preventDefault();
      hideQuickChat();
    }
  });
  window.on("blur", () => {
    if (quickChatWindow !== window || window.isDestroyed() || !window.isVisible()) return;
    if (
      shouldHideQuickChatOnBlur({
        mode: currentMode,
        keepOpenOnBlur: cachedKeepOpenOnBlur,
        now: Date.now(),
        suppressBlurUntil,
      })
    ) {
      hideQuickChat();
    }
  });
  window.on("closed", () => {
    if (quickChatWindow === window) quickChatWindow = null;
    if (loadingWindow === window) loadingWindow = null;
    currentMode = "starter";
    authorizedQuickChatIds.clear();
  });

  const loaded = new Promise<BrowserWindow>((resolve, reject) => {
    window.webContents.once("did-finish-load", () => resolve(window));
    window.once("closed", () => reject(new Error("Quick Chat window closed before it loaded")));
    window.webContents.once(
      "did-fail-load",
      (_event, code, description, _validatedUrl, isMainFrame) => {
        if (!isMainFrame) return;
        if (!window.isDestroyed()) window.destroy();
        reject(new Error(`Quick Chat window failed to load (${code}): ${description}`));
      },
    );
  });

  const url = getWindowUrl("quick-chat.html");
  quickChatUrl = url;
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event) => {
    if (event.url !== quickChatUrl) event.preventDefault();
  });
  logger.info("quick-chat", "Loading floating chat starter window", { url });
  void window.loadURL(url);
  return loaded;
}

async function ensureQuickChat(): Promise<{ window: BrowserWindow; created: boolean }> {
  if (quickChatWindow && !quickChatWindow.isDestroyed()) {
    return { window: quickChatWindow, created: false };
  }
  if (!loading) {
    loading = createQuickChatWindow().finally(() => {
      loading = null;
      loadingWindow = null;
    });
  }
  quickChatWindow = await loading;
  return { window: quickChatWindow, created: true };
}

export function isQuickChatVisible(): boolean {
  return Boolean(quickChatWindow && !quickChatWindow.isDestroyed() && quickChatWindow.isVisible());
}

export function suppressQuickChatBlurHide(durationMs = DEFAULT_BLUR_SUPPRESS_MS): void {
  const clamped = Math.max(0, Math.min(Math.round(durationMs), MAX_BLUR_SUPPRESS_MS));
  suppressBlurUntil = Math.max(suppressBlurUntil, Date.now() + clamped);
}

export function resetQuickChatBlurSuppression(): void {
  suppressBlurUntil = 0;
}

export function notifyQuickChatOpened(source: QuickChatOpenSource): void {
  if (!quickChatWindow || quickChatWindow.isDestroyed()) return;
  quickChatWindow.webContents.send("quickChat:opened", { source });
}

export function notifyQuickChatHidden(): void {
  if (!quickChatWindow || quickChatWindow.isDestroyed()) return;
  quickChatWindow.webContents.send("quickChat:hidden");
}

export function notifyQuickChatHandoffComplete(payload: QuickChatHandoffCompletePayload): void {
  if (payload.kind === "chat") {
    authorizedQuickChatIds.delete(payload.chatId);
  }
  if (!quickChatWindow || quickChatWindow.isDestroyed()) return;
  quickChatWindow.webContents.send("quickChat:handoff-complete", payload);
}

/**
 * Show and focus the floating window on the display containing the mouse cursor.
 * If already hidden, places it cleanly for its current mode (`starter` or `modal`).
 */
export async function showQuickChat(source: QuickChatOpenSource = "hotkey"): Promise<void> {
  if (isShutdownCommitted()) return;
  const report = captureAnalyticsReporter();
  const [{ window }] = await Promise.all([ensureQuickChat(), refreshKeepOpenOnBlurSetting()]);
  if (isShutdownCommitted()) {
    destroyQuickChat();
    return;
  }
  if (window.isDestroyed()) return;
  suppressQuickChatBlurHide(DEFAULT_BLUR_SUPPRESS_MS);
  currentMode = resolveQuickChatModeOnHide(currentMode);
  const wayland = isWaylandQuickChat(process.platform, process.env, app.commandLine);
  if (!wayland) {
    const workArea = cursorWorkArea();
    const bounds = computeQuickChatInitialBounds(workArea, currentMode);
    window.setBounds(bounds, false);
  } else {
    const compactStage = shouldUseCompactQuickChatStage(
      process.platform,
      process.env,
      app.commandLine,
    );
    applyQuickChatWaylandSize(window, quickChatStageSize(currentMode, compactStage));
  }
  setAuxiliaryBackgroundThrottling(window, false);
  window.show();
  window.focus();
  notifyQuickChatOpened(source);
  report("floating_chat_opened", { source });
}

export function hideQuickChat(): void {
  suppressBlurUntil = 0;
  const previousMode = currentMode;
  currentMode = resolveQuickChatModeOnHide(currentMode);
  const wasVisible = Boolean(
    quickChatWindow && !quickChatWindow.isDestroyed() && quickChatWindow.isVisible(),
  );
  if (wasVisible && quickChatWindow) {
    quickChatWindow.hide();
  }
  setAuxiliaryBackgroundThrottling(quickChatWindow, true);
  if (wasVisible || previousMode !== currentMode) {
    notifyQuickChatHidden();
  }
}

export async function toggleQuickChat(source: QuickChatOpenSource = "hotkey"): Promise<boolean> {
  if (isShutdownCommitted()) return false;
  if (isQuickChatVisible()) {
    hideQuickChat();
    return false;
  }
  await showQuickChat(source);
  return !isShutdownCommitted();
}

/**
 * Atomically resize & reposition the floating stage (`starter` <-> `starter-popover` <-> `modal`)
 * anchored to the bottom edge so the composer bar does not jump.
 */
export function setQuickChatMode(mode: QuickChatWindowMode): void {
  const resolution = resolveNextQuickChatMode({
    currentMode,
    requestedMode: mode,
    isVisible: isQuickChatVisible(),
  });
  currentMode = resolution.mode;
  void refreshKeepOpenOnBlurSetting();
  if (!resolution.applyResize || !quickChatWindow || quickChatWindow.isDestroyed()) return;
  suppressQuickChatBlurHide(DEFAULT_BLUR_SUPPRESS_MS);
  const wayland = isWaylandQuickChat(process.platform, process.env, app.commandLine);
  if (wayland) {
    const compactStage = shouldUseCompactQuickChatStage(
      process.platform,
      process.env,
      app.commandLine,
    );
    applyQuickChatWaylandSize(quickChatWindow, quickChatStageSize(currentMode, compactStage));
    return;
  }
  const currentBounds = quickChatWindow.getBounds();
  const workArea = windowWorkArea(quickChatWindow);
  const nextBounds = computeQuickChatTransitionBounds(currentBounds, workArea, currentMode);
  quickChatWindow.setBounds(nextBounds, false);
}

export function destroyQuickChat(): void {
  destroying = true;
  suppressBlurUntil = 0;
  authorizedQuickChatIds.clear();
  try {
    if (quickChatWindow && !quickChatWindow.isDestroyed()) quickChatWindow.destroy();
    quickChatWindow = null;
    if (loadingWindow && !loadingWindow.isDestroyed()) loadingWindow.destroy();
    loadingWindow = null;
    currentMode = "starter";
  } finally {
    destroying = false;
  }
}

export function isCurrentQuickChatEvent(event: IpcMainInvokeEvent): boolean {
  const activeWindow =
    quickChatWindow && !quickChatWindow.isDestroyed()
      ? quickChatWindow
      : loadingWindow && !loadingWindow.isDestroyed()
        ? loadingWindow
        : null;
  if (!activeWindow || !quickChatUrl) return false;
  try {
    // Reuses full frame/process/detachment verification from rendererDocumentOwner.
    rendererDocumentOwner(event, () => new Error("Invalid Quick Chat sender."));
    const frame = event.senderFrame;
    if (!frame || frame.isDestroyed()) return false;
    return isTrustedAuxSender(activeWindow.webContents.id, quickChatUrl, {
      webContentsId: event.sender.id,
      frameUrl: frame.url,
      isMainFrame: frame === event.sender.mainFrame,
    });
  } catch {
    return false;
  }
}

import * as loadedSubsystems from "../loaded-subsystems.js";
loadedSubsystems.registerLoadedSubsystem?.("quickChatWindow", {
  destroyQuickChat,
  assertQuickChatConversationAccess,
  authorizeQuickChatConversation,
  isCurrentQuickChatEvent,
  revokeQuickChatConversation,
  syncQuickChatSettings,
});
