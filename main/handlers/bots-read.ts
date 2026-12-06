import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { app, handleIpc } from "../platform.js";
import { hasPersistedBotState } from "../services/bot-startup-core.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import {
  guardBotBubbleOverlayHandlers,
  type BotBubbleOverlayAccess,
} from "../windows/bot-bubbles-overlay-access.js";

/**
 * Registers the read-only `bots:list` handler without eagerly evaluating
 * `main/handlers/bots.ts` or `bot-application-service-main.ts` (+15.5 MB).
 * When no Bot state exists on disk, returns `[]` directly while preserving
 * platform capability and bubble overlay access invariants.
 */
export function registerBotReadHandlers(): void {
  const overlayAccess: BotBubbleOverlayAccess<Electron.IpcMainInvokeEvent> = {
    isOverlayEvent: (event) =>
      peekLoadedSubsystem("botBubblesWindow")?.botBubbleOverlayAccess().isOverlayEvent(event) ??
      false,
    isTrustedOverlayEvent: (event) =>
      peekLoadedSubsystem("botBubblesWindow")
        ?.botBubbleOverlayAccess()
        .isTrustedOverlayEvent(event) ?? false,
    bubbledBotIds: (event) =>
      peekLoadedSubsystem("botBubblesWindow")?.botBubbleOverlayAccess().bubbledBotIds(event) ??
      new Set(),
    approvalBotId: () => null,
  };
  const handle = guardBotBubbleOverlayHandlers<Electron.IpcMainInvokeEvent>(
    handleIpc,
    overlayAccess,
  );

  // Bots are deleted, never archived; a legacy include-archived flag is ignored.
  handle("bots:list", async () => {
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
  });
}
