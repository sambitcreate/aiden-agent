import { app, createTrustedIpc } from "../platform.js";
import { hasPersistedBotState } from "../services/bot-startup-core.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { BOT_READ_IPC_GROUP } from "./bot-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

/**
 * Registers the read-only `bots:list` handler without eagerly evaluating
 * `main/handlers/bots.ts`, `bot-application-service-main.ts` (+15.5 MB), or
 * `bot-bubbles-window.ts`.
 * When no Bot state exists on disk, returns `[]` directly while preserving
 * platform capability and bubble overlay access invariants through the
 * centralized trusted IPC registrar.
 */
export function registerBotReadHandlers(): void {
  const registrar = createTrustedIpc();

  // Bots are deleted, never archived; a legacy include-archived flag is ignored.
  bindTrustedIpcGroup(BOT_READ_IPC_GROUP, registrar, {
    "bots:list": {
      handle: async () => {
        if (!hostPlatformCapabilities().bots) return [];
        if (!(await hasPersistedBotState(app.getPath("userData")))) {
          return [];
        }
        const [{ botApplicationService, ensureBotApplicationStarted }, { botLoadRendererError }] =
          await Promise.all([
            import("../services/bot-application-service-main.js"),
            import("./bot-renderer-errors.js"),
          ]);
        await ensureBotApplicationStarted();
        try {
          return await botApplicationService.list();
        } catch (error) {
          throw botLoadRendererError(error);
        }
      },
    },
  });
}
