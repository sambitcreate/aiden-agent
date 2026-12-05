// Least-privilege preload bridge for the Floating Chat Starter (Quick Chat)
// BrowserWindow. Never exposes terminal, remote, bot, accessibility, screen
// capture, or arbitrary native dialog APIs.

import { contextBridge, webUtils } from "electron";
import { ipcRendererTransport } from "./preload-ipc-transport.js";
import { createQuickChatPreloadApi } from "./quick-chat-preload-core.js";
import { isQuickChatCompactStageFromArgv } from "./shared/quick-chat.js";

const api = createQuickChatPreloadApi({
  ...ipcRendererTransport,
  getPathForFile: (file: File) => webUtils.getPathForFile(file),
  compactStage: isQuickChatCompactStageFromArgv(process.argv),
});

contextBridge.exposeInMainWorld("aidenAPI", api);
