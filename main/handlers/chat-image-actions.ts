// Wires the chat image actions (save to Downloads, copy, reveal) to Electron.
// The behaviour lives in ../services/chat-image-actions.ts.

import { app, clipboard, createTrustedIpc, nativeImage } from "../platform.js";
import { singleArg } from "../trusted-ipc-core.js";
import { chatStore } from "../services/chat-store.js";
import { createChatImageActions } from "../services/chat-image-actions.js";
import { showItemInFolderWithFallback } from "../services/reveal-in-folder.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { CHAT_IMAGE_ACTION_IPC_GROUP } from "./core-lazy-groups.js";

const identity = (value: unknown) => value;

export function registerChatImageActionHandlers(): void {
  const actions = createChatImageActions({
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

  bindTrustedIpcGroup(CHAT_IMAGE_ACTION_IPC_GROUP, createTrustedIpc(), {
    "chats:saveImageToDownloads": {
      decode: singleArg(identity),
      handle: (_event, input) => actions.saveToDownloads(input),
    },
    "chats:copyImage": {
      decode: singleArg(identity),
      handle: (_event, input) => actions.copy(input),
    },
    "chats:showSavedImage": {
      decode: singleArg(identity),
      handle: (_event, filePath) => actions.showSaved(filePath),
    },
    "chats:imageData": {
      decode: singleArg(identity),
      handle: (_event, input) => actions.data(input),
    },
  });
}
