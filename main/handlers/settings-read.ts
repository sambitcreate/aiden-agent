import { normalizeAppearanceConfig } from "../../renderer/shared/appearance.js";
import { ipcMain } from "../platform.js";
import { appearancePreview } from "../services/appearance-events-main.js";
import { configStore } from "../services/config-store.js";
import { pendingLastWorkspace } from "../services/pending-last-workspace.js";

/**
 * Read-only settings and appearance IPC handlers so initial paint never loads
 * provider catalogs, secrets, or Quick Chat window code.
 */
export function registerSettingsReadHandlers(): void {
  ipcMain.handle("settings:get", async () =>
    pendingLastWorkspace.overlay(await configStore.getSettings()),
  );
  ipcMain.handle("settings:getAppearance", async () => {
    const settings = await configStore.getSettings();
    return appearancePreview.effective(normalizeAppearanceConfig(settings.appearance));
  });
  ipcMain.handle("settings:getAppearanceState", async () => {
    const settings = await configStore.getSettings();
    return appearancePreview.snapshot(normalizeAppearanceConfig(settings.appearance));
  });
}
