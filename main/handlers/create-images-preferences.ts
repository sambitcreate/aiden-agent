import path from "node:path";
import { app, BrowserWindow, dialog, ipcMain, logger } from "../platform.js";
import { SAVE_FOLDER_SEGMENTS } from "../services/create-images/image-export.js";
import {
  CreateImagesPreferencesStore,
  registerCreateImagesPreferencesHandlersWithDeps,
} from "../services/create-images-preferences.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";

export interface RegisterCreateImagesPreferencesOptions {
  /** Restricts all channels to the main window when supplied by `registerHandlers`. */
  isMainWindow?: (event: Electron.IpcMainInvokeEvent) => boolean;
}

export const createImagesPreferencesStore = new CreateImagesPreferencesStore({
  userDataDir: () => app.getPath("userData"),
  defaultSaveFolder: () => path.join(app.getPath("pictures"), ...SAVE_FOLDER_SEGMENTS),
});

export function registerCreateImagesPreferencesHandlers(
  options?: RegisterCreateImagesPreferencesOptions,
): void {
  registerCreateImagesPreferencesHandlersWithDeps<Electron.IpcMainInvokeEvent>({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    requireSender: (event) => {
      const inactive = () =>
        new Error("Create Images preferences require the active application window.");
      if (options?.isMainWindow && !options.isMainWindow(event)) throw inactive();
      rendererDocumentOwner(event, inactive);
    },
    store: createImagesPreferencesStore,
    chooseFolder: async (event, defaultPath) => {
      const owner = BrowserWindow.fromWebContents(event.sender) ?? undefined;
      const dialogOptions: Electron.OpenDialogOptions = {
        title: "Choose Create Images save folder",
        defaultPath,
        properties: ["openDirectory", "createDirectory"],
      };
      const result = owner
        ? await dialog.showOpenDialog(owner, dialogOptions)
        : await dialog.showOpenDialog(dialogOptions);
      if (result.canceled || result.filePaths.length === 0) return null;
      return result.filePaths[0] ?? null;
    },
    onUnexpected: (action, error) =>
      logger.warn("create-images", `Create Images preferences ${action} failed.`, {
        errorType: error instanceof Error ? error.name : typeof error,
      }),
  });
}
