import path from "node:path";
import { app, BrowserWindow, clipboard, dialog, ipcMain, nativeImage, shell } from "../../platform.js";
import { AIDEN_IMAGES_ARCHIVE_EXTENSION } from "../../services/create-images/archive.js";
import { IMAGE_EXTENSIONS } from "../../services/create-images/image-export.js";
import { createImagesRuntime } from "../../services/create-images/main.js";
import { rendererDocumentOwner } from "../../services/renderer-document-owner.js";
import { createImagesEnabled } from "../../services/studio/feature-flags.js";
import { studioAssetGrants } from "../../services/studio-assets/main.js";
import { copyStudioImageBytes, dragIconForStudioFile } from "../../services/studio-assets/thumbnailer-core.js";
import { mainImageDecodeDeps } from "../../services/studio-assets/thumbnailer-main.js";
import { readPickedImage, readPickedWorkflowFile, registerCreateImagesHandlers } from "./register.js";

const WINDOW_REQUIRED = "Images can only be used from the active Aiden window.";

function parentWindow(event: Electron.IpcMainInvokeEvent): Electron.BrowserWindow | null {
  const parent = BrowserWindow.fromWebContents(event.sender);
  return parent && !parent.isDestroyed() ? parent : null;
}

export interface RegisterCreateImagesIpcOptions {
  /** Authorizes that the IPC sender belongs to the main application window. */
  isMainWindow?: (event: Electron.IpcMainInvokeEvent) => boolean;
}

export function registerCreateImagesIpc(options?: RegisterCreateImagesIpcOptions): void {
  registerCreateImagesHandlers<Electron.IpcMainInvokeEvent>({
    enabled: createImagesEnabled(),
    handle: (channel, listener) => ipcMain.handle(channel, (event, input: unknown) => listener(event, input)),
    owner: (event) => {
      const inactive = () => new Error(WINDOW_REQUIRED);
      if (options?.isMainWindow) {
        if (!options.isMainWindow(event)) throw inactive();
      } else if (!parentWindow(event)) {
        throw inactive();
      }
      const owner = rendererDocumentOwner(event, inactive);
      return { key: `${owner.id}:${owner.documentId}`, grants: owner };
    },
    services: () => createImagesRuntime.ready(),
    grants: studioAssetGrants,
    pickImage: async (event) => {
      const parent = parentWindow(event);
      const optionsDialog: Electron.OpenDialogOptions = {
        properties: ["openFile"],
        filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp"] }],
      };
      const result = parent ? await dialog.showOpenDialog(parent, optionsDialog) : await dialog.showOpenDialog(optionsDialog);
      const file = result.canceled ? undefined : result.filePaths[0];
      if (!file) return null;
      return readPickedImage(file);
    },
    files: {
      chooseSavePath: async (event, { defaultPath, mediaType }) => {
        const parent = parentWindow(event);
        const extension = IMAGE_EXTENSIONS[mediaType];
        const optionsDialog: Electron.SaveDialogOptions = {
          title: "Save image",
          defaultPath,
          filters: [{ name: extension.toUpperCase(), extensions: extension === "jpg" ? ["jpg", "jpeg"] : [extension] }],
          properties: ["createDirectory", "showOverwriteConfirmation"],
        };
        const result = parent ? await dialog.showSaveDialog(parent, optionsDialog) : await dialog.showSaveDialog(optionsDialog);
        return result.canceled || !result.filePath ? null : result.filePath;
      },
      chooseFolder: async (event, { defaultPath }) => {
        const parent = parentWindow(event);
        const optionsDialog: Electron.OpenDialogOptions = {
          title: "Save images to folder",
          defaultPath,
          buttonLabel: "Save",
          properties: ["openDirectory", "createDirectory"],
        };
        const result = parent ? await dialog.showOpenDialog(parent, optionsDialog) : await dialog.showOpenDialog(optionsDialog);
        return result.canceled ? null : (result.filePaths[0] ?? null);
      },
      copyImage: (bytes) =>
        copyStudioImageBytes(bytes, {
          createFromBuffer: (buf, opts) => nativeImage.createFromBuffer(buf, opts),
          writeImage: (img) => clipboard.writeImage(img),
          decode: mainImageDecodeDeps(),
        }),
      downloadsFolder: () => app.getPath("downloads"),
      showItemInFolder: (file) => shell.showItemInFolder(file),
      openFolder: async (folder) => {
        const failure = await shell.openPath(folder);
        if (failure) throw new Error(failure);
      },
      startDrag: async (event, file) => {
        const icon = await dragIconForStudioFile(file, {
          createFromPath: (p) => nativeImage.createFromPath(p),
          createFromBuffer: (buf, opts) => nativeImage.createFromBuffer(buf, opts),
          createFromDataURL: (url) => nativeImage.createFromDataURL(url),
          decode: mainImageDecodeDeps(),
        });
        event.sender.startDrag({ file, icon });
      },
      dragTempDirectory: () => path.join(app.getPath("userData"), "create-images", "drag-cache"),
      chooseArchiveSavePath: async (event, { defaultPath, format }) => {
        const parent = parentWindow(event);
        const isJson = format === "json";
        const optionsDialog: Electron.SaveDialogOptions = {
          title: isJson ? "Export workflow JSON" : "Export workflow archive",
          defaultPath,
          filters: isJson
            ? [{ name: "JSON Workflow", extensions: ["json"] }]
            : [{ name: "Aiden Image Workflow", extensions: [AIDEN_IMAGES_ARCHIVE_EXTENSION] }],
          properties: ["createDirectory", "showOverwriteConfirmation"],
        };
        const result = parent ? await dialog.showSaveDialog(parent, optionsDialog) : await dialog.showSaveDialog(optionsDialog);
        return result.canceled || !result.filePath ? null : result.filePath;
      },
      pickWorkflowFile: async (event) => {
        const parent = parentWindow(event);
        const optionsDialog: Electron.OpenDialogOptions = {
          title: "Import image workflow",
          properties: ["openFile"],
          filters: [
            { name: "Image Workflows", extensions: [AIDEN_IMAGES_ARCHIVE_EXTENSION, "json"] },
          ],
        };
        const result = parent ? await dialog.showOpenDialog(parent, optionsDialog) : await dialog.showOpenDialog(optionsDialog);
        const file = result.canceled ? undefined : result.filePaths[0];
        if (!file) return null;
        return readPickedWorkflowFile(file);
      },
    },
  });
}
