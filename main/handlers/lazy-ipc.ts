import type { IpcMainInvokeEvent } from "electron";
import { captureIpcHandlers, handleIpc } from "../platform.js";
import {
  closeLazyIpcGroups,
  createLazyIpcGroup,
  settleInFlightLazyIpcGroups,
  type AnyInvokeChannel,
  type LazyIpcGroup as CoreLazyIpcGroup,
  type LazyIpcGroupArgs,
  type LazyIpcGroupDescriptor,
} from "./lazy-ipc-core.js";

export {
  closeLazyIpcGroups,
  settleInFlightLazyIpcGroups,
  type AnyInvokeChannel,
  type LazyIpcGroupArgs,
  type LazyIpcGroupDescriptor,
};
export type LazyIpcGroup = CoreLazyIpcGroup<IpcMainInvokeEvent>;

/**
 * Registers all `channels` synchronously on `ipcMain` (before startup IPC
 * admission opens) while deferring module `import()` evaluation until the
 * first invoke of any channel in the group.
 */
export function registerLazyIpcGroup(...args: LazyIpcGroupArgs): LazyIpcGroup {
  const ports = {
    handle: handleIpc,
    capture: captureIpcHandlers,
  };
  return createLazyIpcGroup<IpcMainInvokeEvent>(ports, ...args);
}
