import {
  BaseWindow,
  BrowserWindow,
  Notification,
  ShareMenu,
  app,
  autoUpdater,
  clipboard,
  dialog,
  globalShortcut,
  ipcMain as electronIpcMain,
  nativeImage,
  nativeTheme,
  powerMonitor,
  powerSaveBlocker,
  safeStorage,
  screen,
  shell,
  systemPreferences,
  webFrameMain,
  type IpcMain,
  type IpcMainInvokeEvent,
} from "electron";
import type { NotificationChannel } from "../renderer/preload-channels.js";
import {
  diagnosticJournalProfile,
  formatDiagnosticConsole,
  writeLegacyDiagnostic,
} from "./services/diagnostic-journal.js";
import { hostPlatformCapabilities } from "./services/host-platform-capabilities.js";
import {
  createBroadcastReceivers,
  parseMediaRequestType,
  parseMediaStatusType,
} from "./native-ipc-core.js";
import { rendererDocumentOwner } from "./services/renderer-document-owner.js";
import { createIpcCaptureScope } from "./handlers/lazy-ipc-core.js";
import {
  assertTrustedIpcSender,
  createTrustedIpcRegistrar,
  type TrustedIpcRegistrar,
  type TrustedIpcSenderGuards,
  type TrustedIpcSenderPolicy,
} from "./trusted-ipc-core.js";

type LogValue = unknown;

function writeLog(
  level: "debug" | "info" | "warn" | "error",
  scope: string,
  values: LogValue[],
): void {
  const method =
    level === "debug"
      ? console.debug
      : level === "info"
        ? console.info
        : level === "warn"
          ? console.warn
          : console.error;
  const event = writeLegacyDiagnostic(level, scope, values);
  if (diagnosticJournalProfile() === "production" && (level === "debug" || level === "info")) {
    return;
  }
  try {
    method(formatDiagnosticConsole(event));
  } catch {
    // Diagnostic sinks must never become an application failure source.
  }
}

export const logger = {
  debug: (scope: string, ...values: LogValue[]) => writeLog("debug", scope, values),
  info: (scope: string, ...values: LogValue[]) => writeLog("info", scope, values),
  warn: (scope: string, ...values: LogValue[]) => writeLog("warn", scope, values),
  error: (scope: string, ...values: LogValue[]) => writeLog("error", scope, values),
};

type BroadcastObserver = (channel: NotificationChannel, botId?: string) => void;
const broadcastObservers = new Set<BroadcastObserver>();

/**
 * Observe renderer notifications in the main process (the Remote host feed
 * uses this to learn that chats, workspaces or Bots changed). Payloads are
 * deliberately not forwarded; a `bots:*` notice passes only the id of the Bot
 * it names, so an observer can re-read that one Bot.
 */
export function onBroadcast(observer: BroadcastObserver): () => void {
  broadcastObservers.add(observer);
  return () => broadcastObservers.delete(observer);
}

const broadcastReceivers = createBroadcastReceivers<BrowserWindow>();

/**
 * Opt a window into renderer notifications. Only windows with an Aiden
 * preload register: the main window for every channel, the dictation pill for
 * the few it listens to. Registration ends when the window closes.
 */
export function registerBroadcastReceiver(
  window: BrowserWindow,
  channels: ReadonlySet<string> | null = null,
  filter?: (channel: NotificationChannel, payload: unknown) => boolean,
): void {
  broadcastReceivers.register(
    window,
    {
      isDestroyed: () => window.isDestroyed() || window.webContents.isDestroyed(),
      send: (channel, payload) => {
        if (filter && !filter(channel as NotificationChannel, payload)) return;
        window.webContents.send(channel, payload);
      },
    },
    channels,
  );
  window.once("closed", () => broadcastReceivers.unregister(window));
}

function broadcastBotId(channel: NotificationChannel, payload: unknown): string | undefined {
  if (!channel.startsWith("bots:") || typeof payload !== "object" || payload === null)
    return undefined;
  const botId = (payload as { botId?: unknown }).botId;
  return typeof botId === "string" ? botId : undefined;
}

function broadcast(channel: NotificationChannel, payload: unknown): void {
  const botId = broadcastBotId(channel, payload);
  for (const observer of [...broadcastObservers]) {
    try {
      observer(channel, botId);
    } catch (error) {
      logger.warn("ipc", `A ${channel} observer failed.`, error);
    }
  }
  broadcastReceivers.deliver(channel, payload, (error) => {
    logger.warn("ipc", `Could not deliver ${channel} notification.`, error);
  });
}

export type IpcInvokeListener = Parameters<IpcMain["handle"]>[1];

const handlerCaptureScope = createIpcCaptureScope<IpcInvokeListener>();

/**
 * Captures synchronous `ipcMain.handle(channel, listener)` registrations made
 * inside `register()` into a map without registering a duplicate channel on
 * Electron's `ipcMain`. Used by lazy IPC forwarders that already registered
 * channel placeholders before startup IPC admission opened.
 */
export function captureIpcHandlers(register: () => void): ReadonlyMap<string, IpcInvokeListener> {
  return handlerCaptureScope.capture(register);
}

export const ipcMain = {
  handle: ((channel: string, listener: IpcInvokeListener) => {
    handlerCaptureScope.handle(channel, listener, (targetChannel, targetListener) => {
      electronIpcMain.handle(targetChannel, targetListener);
    });
  }) as IpcMain["handle"],
  on: electronIpcMain.on.bind(electronIpcMain) as IpcMain["on"],
  removeHandler: electronIpcMain.removeHandler.bind(electronIpcMain) as IpcMain["removeHandler"],
  broadcast,
};

/** Registers an invoke handler; the shared `handle` registrar for register functions. */
export const handleIpc: IpcMain["handle"] = (channel, listener) =>
  ipcMain.handle(channel, listener);

const unconfiguredTrustedIpcGuards: TrustedIpcSenderGuards<IpcMainInvokeEvent> = {
  assertMainWindow: () => {
    throw new Error("Untrusted IPC sender.");
  },
};

let activeTrustedIpcGuards: TrustedIpcSenderGuards<IpcMainInvokeEvent> =
  unconfiguredTrustedIpcGuards;

/**
 * Installs the active main-window and bubble-overlay sender guards used by
 * `createTrustedIpc`. Before configuration, all trusted IPC calls fail closed.
 */
export function configureTrustedIpcGuards(
  guards: TrustedIpcSenderGuards<IpcMainInvokeEvent>,
): void {
  activeTrustedIpcGuards = guards;
}

function resolveTrustedIpcGuards(
  overrides?: Partial<TrustedIpcSenderGuards<IpcMainInvokeEvent>>,
): TrustedIpcSenderGuards<IpcMainInvokeEvent> {
  return {
    assertMainWindow: (event) =>
      (overrides?.assertMainWindow ?? activeTrustedIpcGuards.assertMainWindow)(event),
    bubbleOverlay: {
      isOverlayEvent: (event) =>
        (overrides?.bubbleOverlay ?? activeTrustedIpcGuards.bubbleOverlay)?.isOverlayEvent(event) ??
        false,
      isTrustedOverlayEvent: (event) =>
        (overrides?.bubbleOverlay ?? activeTrustedIpcGuards.bubbleOverlay)?.isTrustedOverlayEvent(
          event,
        ) ?? false,
      bubbledBotIds: (event) =>
        (overrides?.bubbleOverlay ?? activeTrustedIpcGuards.bubbleOverlay)?.bubbledBotIds(event) ??
        new Set(),
      approvalBotId: (waitId) =>
        (overrides?.bubbleOverlay ?? activeTrustedIpcGuards.bubbleOverlay)?.approvalBotId(waitId) ??
        null,
    },
  };
}

/**
 * Validates `event` against the active trusted IPC guards for `channel` and
 * `policy` before a lazy IPC group loads its handler module or starts services.
 */
export function assertTrustedIpcEvent(
  channel: string,
  policy: TrustedIpcSenderPolicy,
  event: IpcMainInvokeEvent,
  rawArgs: readonly unknown[],
): void {
  assertTrustedIpcSender(channel, policy, resolveTrustedIpcGuards(), event, rawArgs);
}

/**
 * Returns a centralized trusted IPC registrar wired through `ipcMain.handle`
 * (preserving `captureIpcHandlers` semantics) that enforces sender policy
 * before payload decoding and before handler execution.
 */
export function createTrustedIpc(
  overrides?: Partial<TrustedIpcSenderGuards<IpcMainInvokeEvent>>,
): TrustedIpcRegistrar<IpcMainInvokeEvent> {
  return createTrustedIpcRegistrar<IpcMainInvokeEvent>(
    (channel, listener) => ipcMain.handle(channel, listener),
    resolveTrustedIpcGuards(overrides),
  );
}

let nativeHandlersRegistered = false;
const ACCESSIBILITY_SETTINGS_URL =
  "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

async function waitForAccessibilityTrust(): Promise<boolean> {
  if (!hostPlatformCapabilities().accessibilityPaste) return false;
  for (let attempt = 0; attempt < 10; attempt += 1) {
    if (systemPreferences.isTrustedAccessibilityClient(false)) return true;
    await new Promise<void>((resolve) => setTimeout(resolve, 200));
  }
  return systemPreferences.isTrustedAccessibilityClient(false);
}

/** Native requests come only from the active main frame of an Aiden window. */
function requireNativeSender(event: IpcMainInvokeEvent): void {
  rendererDocumentOwner(event, () => new Error("Native request came from an inactive renderer."));
}

export function registerNativeHandlers(): void {
  if (nativeHandlersRegistered) return;
  nativeHandlersRegistered = true;

  electronIpcMain.handle("aiden:theme:get", () => ({
    themeSource: nativeTheme.themeSource,
    shouldUseDarkColors: nativeTheme.shouldUseDarkColors,
    shouldUseHighContrastColors: nativeTheme.shouldUseHighContrastColors,
    shouldUseInvertedColorScheme: nativeTheme.shouldUseInvertedColorScheme,
  }));
  electronIpcMain.handle("aiden:theme:set", (_event, source: unknown) => {
    if (source !== "system" && source !== "light" && source !== "dark") {
      throw new Error("Invalid native theme source.");
    }
    nativeTheme.themeSource = source;
    return true;
  });
  electronIpcMain.handle("aiden:media:status", (event, input: unknown) => {
    requireNativeSender(event);
    const mediaType = parseMediaStatusType(input);
    return process.platform === "darwin"
      ? systemPreferences.getMediaAccessStatus(mediaType)
      : "unknown";
  });
  electronIpcMain.handle("aiden:media:request", (event, input: unknown) => {
    requireNativeSender(event);
    const mediaType = parseMediaRequestType(input);
    return process.platform === "darwin" ? systemPreferences.askForMediaAccess(mediaType) : true;
  });
  electronIpcMain.handle("aiden:accessibility:status", () =>
    hostPlatformCapabilities().accessibilityPaste
      ? systemPreferences.isTrustedAccessibilityClient(false)
      : false,
  );
  electronIpcMain.handle("aiden:accessibility:request", async (event) => {
    if (!hostPlatformCapabilities().accessibilityPaste) return false;
    const parent = BrowserWindow.fromWebContents(event.sender);
    parent?.show();
    parent?.focus();
    app.focus({ steal: true });
    if (systemPreferences.isTrustedAccessibilityClient(false)) return true;
    systemPreferences.isTrustedAccessibilityClient(true);
    return waitForAccessibilityTrust();
  });
  electronIpcMain.handle("aiden:accessibility:open-settings", async () => {
    if (!hostPlatformCapabilities().accessibilityPaste) return false;
    await shell.openExternal(ACCESSIBILITY_SETTINGS_URL);
    return true;
  });

  nativeTheme.on("updated", () => {
    broadcast("aiden:theme:changed", {
      themeSource: nativeTheme.themeSource,
      shouldUseDarkColors: nativeTheme.shouldUseDarkColors,
      shouldUseHighContrastColors: nativeTheme.shouldUseHighContrastColors,
      shouldUseInvertedColorScheme: nativeTheme.shouldUseInvertedColorScheme,
    });
  });
}

export {
  app,
  autoUpdater,
  BaseWindow,
  BrowserWindow,
  Notification,
  ShareMenu,
  clipboard,
  dialog,
  globalShortcut,
  nativeImage,
  nativeTheme,
  powerMonitor,
  powerSaveBlocker,
  safeStorage,
  screen,
  shell,
  systemPreferences,
  webFrameMain,
};
