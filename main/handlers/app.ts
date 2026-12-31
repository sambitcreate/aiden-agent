/**
 * App Handlers - Application-level IPC methods
 *
 * This is where you add your app-specific backend logic
 *
 * Register handlers using the ipcMain API:
 *
 * @example
 * ```typescript
 * import { ipcMain } from '../platform.js';
 *
 * ipcMain.handle('app:myMethod', async (event, arg1, arg2) => {
 *   // Your logic here
 *   return { result: 'success' };
 * });
 * ```
 */

import { appUpdateInstallNeedsPassword, supportsAppUpdates } from "../services/app-updater.js";
import { app, logger } from "../platform.js";
import { currentRuntimeProfile } from "../runtime-profile.js";
import {
  activeLinuxDictationHoldShortcut,
  linuxDictationHoldSetupAvailable,
  linuxDictationHoldTriggerDescription,
} from "../services/shortcut.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { subagentsEnabled } from "../services/subagents/feature-flag.js";
import { geminiLiveEnabled } from "../services/gemini-live/feature-flag.js";
import { devicesEnabled } from "../services/devices/feature-flag.js";
import { studioCapabilities } from "../services/studio/feature-flags.js";

// App handlers - these are the methods your app provides to the frontend
export const appHandlers = {
  // Example: Get app information
  getInfo: async () => {
    logger.info("app", "App info requested");
    const host = hostPlatformCapabilities();
    return {
      name: app.getName(),
      version: app.getVersion(),
      environment: currentRuntimeProfile().id,
      capabilities: {
        platform: host.platform,
        subagents: subagentsEnabled(),
        geminiLive: geminiLiveEnabled(),
        bots: host.bots,
        appUpdates: supportsAppUpdates(),
        appUpdateNeedsPassword: appUpdateInstallNeedsPassword(),
        computerUse: host.computerUse,
        botComputers: host.botComputers,
        hooks: host.hooks,
        mcpServer: host.mcpServer,
        childChats: host.childChats,
        dockIcon: host.dockIcon,
        badgeCount: host.badgeCount,
        accessibilityPaste: host.accessibilityPaste,
        dictationHoldToTalk: host.dictationHoldToTalk || activeLinuxDictationHoldShortcut(),
        dictationHoldSetup: linuxDictationHoldSetupAvailable(),
        linuxPaste: host.linuxPaste,
        dictationHoldTrigger: linuxDictationHoldTriggerDescription(),
        nativeShare: host.nativeShare,
        macAppConnectors: host.macAppConnectors,
        appleFoundationModels: host.appleFoundationModels,
        devices: devicesEnabled(),
        ...studioCapabilities(),
      },
    };
  },

  // TODO: Add your app handlers here
  // Example:
  // myMethod: async (params: { arg1: string }) => {
  //   return { result: 'success' };
  // }
};
