import type { IpcMainInvokeEvent } from "electron";
import { normalizeAppearanceConfig } from "../../renderer/shared/appearance.js";
import { peekLoadedSubsystem } from "../loaded-subsystems.js";
import { createTrustedIpc, nativeTheme } from "../platform.js";
import { appearancePreview } from "../services/appearance-events-main.js";
import { chatActivityRegistry } from "../services/chat-activity.js";
import {
  listRegularDesktopChats,
  readDesktopChatWindowForRenderer,
} from "../services/chat-read-main.js";
import { configStore } from "../services/config-store.js";
import { getOnboardingSnapshot } from "../services/onboarding-state.js";
import { pendingLastWorkspace } from "../services/pending-last-workspace.js";
import { listConfiguredProviders } from "../services/provider-list-main.js";
import { appHandlers } from "./app.js";
import { createAppBootstrapHandlers } from "./app-bootstrap-core.js";
import { APP_BOOTSTRAP_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

/** Wires `app:bootstrap` to the desktop main-process stores and active-window owner check. */
export function registerAppBootstrapHandlers(dependencies: {
  owner(event: IpcMainInvokeEvent): { isDestroyed(): boolean };
}): void {
  bindTrustedIpcGroup(
    APP_BOOTSTRAP_IPC_GROUP,
    createTrustedIpc(),
    createAppBootstrapHandlers({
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
      readChat: (chatId, request) => readDesktopChatWindowForRenderer(chatId, request),
      getActivitySnapshot: () => chatActivityRegistry.snapshot(),
    }),
  );
}
