import type { IpcMainInvokeEvent } from "electron";
import { captureIpcHandlers, handleIpc } from "../platform.js";
import {
  closeLazyIpcGroups,
  createLazyIpcGroup,
  settleInFlightLazyIpcGroups,
  type AnyInvokeChannel,
  type LazyIpcGroup as CoreLazyIpcGroup,
} from "./lazy-ipc-core.js";

export { closeLazyIpcGroups, settleInFlightLazyIpcGroups, type AnyInvokeChannel };
export type LazyIpcGroup = CoreLazyIpcGroup<IpcMainInvokeEvent>;

/**
 * Registers all `channels` synchronously on `ipcMain` (before startup IPC
 * admission opens) while deferring module `import()` evaluation until the
 * first invoke of any channel in the group.
 */
export function registerLazyIpcGroup(
  name: string,
  channels: readonly AnyInvokeChannel[],
  loadRegistrar: () => Promise<() => void>,
): LazyIpcGroup {
  return createLazyIpcGroup<IpcMainInvokeEvent>(
    {
      handle: handleIpc,
      capture: captureIpcHandlers,
    },
    name,
    channels,
    loadRegistrar,
  );
}
