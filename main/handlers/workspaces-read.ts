import { createTrustedIpc } from "../platform.js";
import { configStore } from "../services/config-store.js";
import { WORKSPACE_READ_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

/** Read-only workspace list IPC handler so initial paint never loads git or follow-through. */
export function registerWorkspaceReadHandlers(): void {
  bindTrustedIpcGroup(WORKSPACE_READ_IPC_GROUP, createTrustedIpc(), {
    "workspaces:list": {
      handle: async () => configStore.listWorkspaces(),
    },
  });
}
