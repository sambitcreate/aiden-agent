import { ipcMain } from "../platform.js";
import { configStore } from "../services/config-store.js";

/** Read-only workspace list IPC handler so initial paint never loads git or follow-through. */
export function registerWorkspaceReadHandlers(): void {
  ipcMain.handle("workspaces:list", async () => configStore.listWorkspaces());
}
