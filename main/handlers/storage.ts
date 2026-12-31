// Settings → Storage IPC: read the cached inventory, preview a cleanup, run it.

import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";
import { parseStorageCleanupRequest } from "../../renderer/shared/storage.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { storageUsageService } from "../services/storage-usage-main.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { STORAGE_IPC_GROUP } from "./core-lazy-groups.js";

function storageOwner(event: Electron.IpcMainInvokeEvent) {
  return rendererDocumentOwner(
    event,
    () => new Error("Storage settings require the active application window."),
  );
}

export function registerStorageHandlers(): void {
  bindTrustedIpcGroup(STORAGE_IPC_GROUP, createTrustedIpc(), {
    "storage:report": {
      decode: noArgs,
      handle: async (event) => {
        storageOwner(event);
        return storageUsageService.report();
      },
    },
    // Awaiting a fresh scan is an explicit action from the page, never the first
    // paint: the cached report plus the `storage:changed` broadcast cover that.
    "storage:refresh": {
      decode: noArgs,
      handle: async (event) => {
        storageOwner(event);
        return storageUsageService.refresh();
      },
    },
    "storage:preview": {
      decode: singleArg(parseStorageCleanupRequest),
      handle: async (event, request) => {
        storageOwner(event);
        return storageUsageService.preview(request);
      },
    },
    "storage:cleanup": {
      decode: singleArg(parseStorageCleanupRequest),
      handle: async (event, request) => {
        storageOwner(event);
        return storageUsageService.cleanup(request);
      },
    },
  });
}
