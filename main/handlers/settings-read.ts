import { normalizeAppearanceConfig } from "../../renderer/shared/appearance.js";
import { createTrustedIpc } from "../platform.js";
import { noArgs } from "../trusted-ipc-core.js";
import { appearancePreview } from "../services/appearance-events-main.js";
import { configStore } from "../services/config-store.js";
import { pendingLastWorkspace } from "../services/pending-last-workspace.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { SETTINGS_READ_IPC_GROUP } from "./core-lazy-groups.js";

/**
 * Read-only settings and appearance IPC handlers so initial paint never loads
 * provider catalogs, secrets, or Quick Chat window code.
 */
export function registerSettingsReadHandlers(): void {
  bindTrustedIpcGroup(SETTINGS_READ_IPC_GROUP, createTrustedIpc(), {
    "settings:get": {
      decode: noArgs,
      handle: async () => pendingLastWorkspace.overlay(await configStore.getSettings()),
    },
    "settings:getAppearance": {
      decode: noArgs,
      handle: async () => {
        const settings = await configStore.getSettings();
        return appearancePreview.effective(normalizeAppearanceConfig(settings.appearance));
      },
    },
    "settings:getAppearanceState": {
      decode: noArgs,
      handle: async () => {
        const settings = await configStore.getSettings();
        return appearancePreview.snapshot(normalizeAppearanceConfig(settings.appearance));
      },
    },
  });
}
