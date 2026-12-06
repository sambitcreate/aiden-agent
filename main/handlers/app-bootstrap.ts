import type { IpcMainInvokeEvent } from "electron";
import { normalizeAppearanceConfig } from "../../renderer/shared/appearance.js";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { nativeTheme } from "../platform.js";
import { appearancePreview } from "../services/appearance-events-main.js";
import { chatActivityRegistry } from "../services/chat-activity.js";
import { listRegularDesktopChats, readDesktopChatForRenderer } from "../services/chat-read-main.js";
import { configStore } from "../services/config-store.js";
import { getOnboardingSnapshot } from "../services/onboarding-state.js";
import { pendingLastWorkspace } from "../services/pending-last-workspace.js";
import { listConfiguredProviders } from "../services/provider-list-main.js";
import { appHandlers } from "./app.js";
import { registerAppBootstrapHandlers as registerCore } from "./app-bootstrap-core.js";

/** Wires `app:bootstrap` to the desktop main-process stores and active-window owner check. */
export function registerAppBootstrapHandlers(dependencies: {
  handle(
    channel: string,
    handler: (event: IpcMainInvokeEvent, ...args: unknown[]) => unknown,
  ): void;
  owner(event: IpcMainInvokeEvent): { isDestroyed(): boolean };
}): void {
  registerCore({
    handle: dependencies.handle,
    owner: dependencies.owner,
    getInfo: () => appHandlers.getInfo(),
    getSettings: () => configStore.getSettings(),
    listProviders: () => listConfiguredProviders(),
    listWorkspaces: () => configStore.listWorkspaces(),
    listRegularChats: () => listRegularDesktopChats(),
    getOnboardingSnapshot: (legacyComplete, isCurrent, preloaded) =>
      getOnboardingSnapshot(legacyComplete, isCurrent, preloaded),
    overlayLastWorkspace: (settings) => pendingLastWorkspace.overlay(settings),
    effectiveAppearance: (config) => appearancePreview.effective(config),
    normalizeAppearance: (value) => normalizeAppearanceConfig(value),
    getNativeTheme: () => ({
      themeSource: nativeTheme.themeSource,
      shouldUseDarkColors: nativeTheme.shouldUseDarkColors,
      shouldUseHighContrastColors: nativeTheme.shouldUseHighContrastColors,
      shouldUseInvertedColorScheme: nativeTheme.shouldUseInvertedColorScheme,
    }),
    assertChatAccess: (event, chatId) =>
      peekLoadedSubsystem("quickChatWindow")?.assertQuickChatConversationAccess(event, chatId),
    readChat: (chatId) => readDesktopChatForRenderer(chatId),
    getActivitySnapshot: () => chatActivityRegistry.snapshot(),
  });
}
