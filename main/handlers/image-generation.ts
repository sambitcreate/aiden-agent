import { ipcMain, logger } from "../platform.js";
import { imageGeneration } from "../services/image-generation/runtime-main.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { registerImageGenerationHandlersWithDeps } from "./image-generation-core.js";

export interface RegisterImageGenerationHandlersOptions {
  /** When supplied by `registerHandlers`, also restricts all channels to the main window. */
  isMainWindow?: (event: Electron.IpcMainInvokeEvent) => boolean;
}

export function registerImageGenerationHandlers(options?: RegisterImageGenerationHandlersOptions): void {
  registerImageGenerationHandlersWithDeps<Electron.IpcMainInvokeEvent>({
    handle: (channel, handler) => ipcMain.handle(channel, handler),
    requireSender: (event) => {
      const inactive = () => new Error("Image Generation settings require the active application window.");
      if (options?.isMainWindow && !options.isMainWindow(event)) throw inactive();
      rendererDocumentOwner(event, inactive);
    },
    runtime: imageGeneration,
    onUnexpected: (action, error) =>
      logger.warn("image-generation", `Image Generation ${action} failed.`, {
        errorType: error instanceof Error ? error.name : typeof error,
      }),
  });
}
