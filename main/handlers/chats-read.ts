// Read-only chat IPC handlers for initial sidebar & chat-pane paint.

import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { ipcMain } from "../platform.js";
import { chatActivityRegistry } from "../services/chat-activity.js";
import { listRegularDesktopChats, readDesktopChatForRenderer } from "../services/chat-read-main.js";
import { chatReadMarkers } from "../services/chat-read-markers-main.js";
import { chatTriage } from "../services/chat-triage-main.js";
import { asString } from "../shared/guards.js";

const assertQuickChatConversationAccess = (event: Electron.IpcMainInvokeEvent, chatId: string) => {
  peekLoadedSubsystem("quickChatWindow")?.assertQuickChatConversationAccess(event, chatId);
};

export function registerChatReadHandlers(): void {
  ipcMain.handle("chats:activitySnapshot", () => chatActivityRegistry.snapshot());
  ipcMain.handle("chats:readMarkers", () => chatReadMarkers.snapshot());
  ipcMain.handle("chats:triage", () => chatTriage.snapshot());

  ipcMain.handle("chats:list", async (_event, workspaceId?: unknown) =>
    listRegularDesktopChats(
      typeof workspaceId === "string" && workspaceId ? workspaceId : undefined,
    ),
  );

  ipcMain.handle("chats:get", async (event, id: unknown) => {
    const chatId = asString(id, "id");
    assertQuickChatConversationAccess(event, chatId);
    return readDesktopChatForRenderer(chatId);
  });
}
