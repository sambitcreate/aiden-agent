import { contextBridge, ipcRenderer, webUtils } from "electron";
import {
  INVOKE_PREFIXES,
  NATIVE_INVOKE_CHANNELS,
  NOTIFICATION_CHANNELS,
} from "./preload-channels.js";
import { createAttachmentPreloadBridge } from "./preload-attachments.js";
import { ipcRendererTransport } from "./preload-ipc-transport.js";
import {
  windowChromeFromArgv,
  windowMenuFromArgv,
  type WindowChrome,
} from "./shared/window-chrome.js";

// Re-exported so the contract test can assert coverage without importing this
// Electron-bound module.
export { INVOKE_PREFIXES, NATIVE_INVOKE_CHANNELS, NOTIFICATION_CHANNELS };

export interface NativeThemeInfo {
  themeSource: "system" | "light" | "dark";
  shouldUseDarkColors: boolean;
  shouldUseHighContrastColors?: boolean;
  shouldUseInvertedColorScheme?: boolean;
}

type NotificationHandler = (payload: unknown) => void;

const INVOKE_PREFIX_SET = new Set<string>(INVOKE_PREFIXES);

function assertInvokeChannel(channel: string): void {
  const colonIndex = channel.indexOf(":");
  if (colonIndex === -1 || !INVOKE_PREFIX_SET.has(channel.slice(0, colonIndex + 1))) {
    throw new Error(`IPC channel is not available to the renderer: ${channel}`);
  }
}

function subscribe(channel: string, callback: NotificationHandler): () => void {
  if (!NOTIFICATION_CHANNELS.has(channel)) {
    throw new Error(`Notification channel is not available to the renderer: ${channel}`);
  }
  return ipcRendererTransport.onNotification(channel, callback);
}

const windowChrome: WindowChrome =
  windowChromeFromArgv(process.argv) ?? (process.platform === "darwin" ? "mac" : "system");
const windowMenuButton: boolean = windowMenuFromArgv(process.argv) ?? windowChrome === "aiden";

const aidenAPI = {
  /** Which window controls this window has, fixed for its lifetime. */
  window: { chrome: windowChrome, menuButton: windowMenuButton },
  ipc: {
    invoke: <T = unknown>(channel: string, ...args: unknown[]): Promise<T> => {
      assertInvokeChannel(channel);
      return ipcRendererTransport.invoke<T>(channel, ...args);
    },
    onNotification: subscribe,
  },
  attachments: createAttachmentPreloadBridge({
    invoke: ipcRendererTransport.invoke,
    getPathForFile: (file: File) => webUtils.getPathForFile(file),
  }),
  nativeTheme: {
    getInfo: (): Promise<NativeThemeInfo> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.themeGet) as Promise<NativeThemeInfo>,
    setThemeSource: (source: "system" | "light" | "dark"): Promise<boolean> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.themeSet, source) as Promise<boolean>,
    onChanged: (callback: (info: NativeThemeInfo) => void): (() => void) =>
      subscribe("aiden:theme:changed", (payload) => callback(payload as NativeThemeInfo)),
  },
  systemPreferences: {
    getMediaAccessStatus: (mediaType: "microphone" | "camera" | "screen"): Promise<string> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.mediaStatus, mediaType) as Promise<string>,
    askForMediaAccess: (mediaType: "microphone" | "camera"): Promise<boolean> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.mediaRequest, mediaType) as Promise<boolean>,
  },
  accessibility: {
    isTrusted: (): Promise<boolean> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.accessibilityStatus) as Promise<boolean>,
    request: (): Promise<boolean> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.accessibilityRequest) as Promise<boolean>,
    openSettings: (): Promise<boolean> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.accessibilityOpenSettings) as Promise<boolean>,
  },
  storage: {
    flush: (): Promise<void> =>
      ipcRenderer.invoke(NATIVE_INVOKE_CHANNELS.storageFlush) as Promise<void>,
  },
};

contextBridge.exposeInMainWorld("aidenAPI", aidenAPI);

export type AidenAPI = typeof aidenAPI;
