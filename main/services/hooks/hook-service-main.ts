import * as path from "node:path";
import { app } from "electron";
import { ipcMain } from "../../platform.js";
import { HOOKS_CHANGED_CHANNEL } from "../../../renderer/shared/hooks-settings.js";
import { createHookService, type HookService } from "./hook-service.js";
import { setHookDispatcher } from "./index.js";
import { addProtectedAgentConfigRoots } from "../protected-agent-config-paths.js";
import { hostPlatformCapabilities } from "../host-platform-capabilities.js";

let service: HookService | undefined;

/** The app's hook service, once startup installed it. */
export function getHookService(): HookService | undefined {
  return service;
}

/**
 * Install the real dispatcher and load hook state from `<userData>/hooks/`.
 * Until this runs, `getHookDispatcher()` runs no hooks. If the store can't be
 * read, the dispatcher is still installed and this rejects: tool calls are
 * then denied and each event tries loading again, so a fixed store takes
 * effect without a restart. On a host that can't run hooks (not macOS or
 * Linux) nothing is installed, so no hook ever runs there.
 */
export async function initializeHookService(
  supported: boolean = hostPlatformCapabilities().hooks,
): Promise<HookService | undefined> {
  if (!supported) return undefined;
  const root = path.join(app.getPath("userData"), "hooks");
  // Agent file tools never write the hook store, whatever the workspace.
  addProtectedAgentConfigRoots([root]);
  const created = createHookService({
    root: () => root,
    homeDir: () => app.getPath("home"),
  });
  service = created;
  setHookDispatcher(created.dispatcher);
  // Subscribe eagerly at startup so hook proposals/disables from chat broadcast
  // live even before Settings → Hooks has been opened in this launch. Coalesce
  // rapid `run` notifications during tool bursts to avoid flooding renderer IPC.
  let runTimer: ReturnType<typeof setTimeout> | undefined;
  let pendingRunHookId: string | undefined;
  created.onChange((change) => {
    if (change.reason === "run") {
      pendingRunHookId = change.hookId;
      if (runTimer !== undefined) return;
      runTimer = setTimeout(() => {
        runTimer = undefined;
        const hookId = pendingRunHookId;
        pendingRunHookId = undefined;
        ipcMain.broadcast(HOOKS_CHANGED_CHANNEL, {
          reason: "run",
          ...(hookId ? { hookId } : {}),
        });
      }, 200);
      runTimer.unref?.();
      return;
    }
    ipcMain.broadcast(HOOKS_CHANGED_CHANNEL, {
      reason: change.reason,
      ...(change.hookId ? { hookId: change.hookId } : {}),
    });
  });
  // Background (`async`) hooks don't outlive the app.
  app.once("before-quit", () => {
    if (runTimer !== undefined) {
      clearTimeout(runTimer);
      runTimer = undefined;
    }
    created.dispatcher.stopBackgroundHooks();
  });
  await created.load();
  return created;
}
