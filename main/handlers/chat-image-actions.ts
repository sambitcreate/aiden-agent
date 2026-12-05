// Wires the chat image actions (save to Downloads, copy, reveal) to Electron.
// The behaviour lives in ../services/chat-image-actions.ts.

import { app, clipboard, ipcMain, nativeImage } from "../platform.js";
import { chatStore } from "../services/chat-store.js";
import { registerChatImageActionHandlers as register } from "../services/chat-image-actions.js";
import { showItemInFolderWithFallback } from "../services/reveal-in-folder.js";

export function registerChatImageActionHandlers(): void {
  register(ipcMain as never, {
    // One image's file, not the whole chat with every image's bytes.
    getChat: (chatId) => chatStore.getWithImageReferences(chatId),
    readImage: (sha256, size) => chatStore.readImage(sha256, size),
    downloadsDir: () => app.getPath("downloads"),
    writeClipboardImage: (bytes) => {
      const image = nativeImage.createFromBuffer(bytes);
      if (image.isEmpty()) throw new Error("Unreadable image.");
      clipboard.writeImage(image);
    },
    showItemInFolder: (filePath) => {
      void showItemInFolderWithFallback(filePath).catch(() => undefined);
    },
  });
}
