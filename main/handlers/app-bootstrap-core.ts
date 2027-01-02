import type { AppearanceConfig } from "../../renderer/shared/appearance.js";
import {
  APP_BOOTSTRAP_CHAT_WINDOW_REQUEST,
  type AppBootstrapNativeTheme,
  type AppBootstrapPayload,
} from "../../renderer/shared/app-bootstrap.js";
import type { ChatActivitySnapshot } from "../../renderer/shared/chat-activity.js";
import type {
  ChatMeta,
  ChatWindowRequest,
} from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type { Provider } from "../../renderer/shared/ipc-provider-contracts.js";
import type { AppSettings } from "../../renderer/shared/ipc-settings-usage-contracts.js";
import type { Workspace } from "../../renderer/shared/ipc-workspace-git-contracts.js";
import { shouldOpenOnboarding, type OnboardingSnapshot } from "../../renderer/shared/onboarding.js";
import { isRecord } from "../shared/guards.js";
import { singleArg } from "../trusted-ipc-core.js";
import type { GroupHandlers } from "./define-ipc-group.js";
import type { AppBootstrapEndpoints } from "./core-lazy-groups.js";

export interface AppBootstrapHandlerDependencies<Event> {
  owner(event: Event): { isDestroyed(): boolean };
  getInfo(): Promise<AppBootstrapPayload["info"]>;
  getSettings(): Promise<AppSettings>;
  listProviders(): Promise<Provider[]>;
  listWorkspaces(): Promise<Workspace[]>;
  listRegularChats(): Promise<ChatMeta[]>;
  getOnboardingSnapshot(
    legacyComplete: boolean,
    isCurrent: () => boolean,
    preloaded: { providers: Provider[]; settings: AppSettings },
  ): Promise<OnboardingSnapshot>;
  overlayLastWorkspace(settings: AppSettings): AppSettings;
  effectiveAppearance(config: AppearanceConfig): AppearanceConfig;
  normalizeAppearance(value: AppSettings["appearance"]): AppearanceConfig;
  getNativeTheme(): AppBootstrapNativeTheme;
  assertChatAccess?(event: Event, chatId: string): void;
  readChat(chatId: string, request: ChatWindowRequest): Promise<AppBootstrapPayload["initialChat"]>;
  getActivitySnapshot(): ChatActivitySnapshot;
}

export interface AppBootstrapDependencies<Event> extends AppBootstrapHandlerDependencies<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
}

export function parseAppBootstrapRequest(input: unknown): {
  legacyOnboardingComplete: boolean;
  preferredWorkspaceId: string | undefined;
} {
  if (!isRecord(input)) {
    return { legacyOnboardingComplete: false, preferredWorkspaceId: undefined };
  }
  const preferred =
    typeof input.preferredWorkspaceId === "string" &&
    input.preferredWorkspaceId.length > 0 &&
    input.preferredWorkspaceId.length <= 128
      ? input.preferredWorkspaceId
      : undefined;
  return {
    legacyOnboardingComplete: input.legacyOnboardingComplete === true,
    preferredWorkspaceId: preferred,
  };
}

export function createAppBootstrapHandlers<Event>(
  deps: AppBootstrapHandlerDependencies<Event>,
): GroupHandlers<AppBootstrapEndpoints, Event> {
  return {
    "app:bootstrap": {
      decode: singleArg(parseAppBootstrapRequest),
      handle: async (event, request): Promise<AppBootstrapPayload> => {
        const documentOwner = deps.owner(event);
        const [info, rawSettings, providers, workspaces, regularChats] = await Promise.all([
          deps.getInfo(),
          deps.getSettings(),
          deps.listProviders(),
          deps.listWorkspaces(),
          deps.listRegularChats(),
        ]);
        const onboardingSnapshot = await deps.getOnboardingSnapshot(
          request.legacyOnboardingComplete,
          () => !documentOwner.isDestroyed(),
          { providers, settings: rawSettings },
        );
        const settingsUnchanged =
          rawSettings.onboarding?.outcome === onboardingSnapshot.outcome &&
          rawSettings.onboarding?.lastSatisfiedStep === onboardingSnapshot.lastSatisfiedStep &&
          rawSettings.onboarding?.selectedProviderId === onboardingSnapshot.selectedProviderId;
        const settings = deps.overlayLastWorkspace(
          settingsUnchanged ? rawSettings : await deps.getSettings(),
        );
        const appearance = deps.effectiveAppearance(deps.normalizeAppearance(settings.appearance));
        const currentNativeTheme = deps.getNativeTheme();
        const onboardingNeeded = shouldOpenOnboarding(onboardingSnapshot.outcome);

        const workspaceIds = new Set(workspaces.map((workspace) => workspace.id));
        const initialWorkspaceId =
          (request.preferredWorkspaceId && workspaceIds.has(request.preferredWorkspaceId)
            ? request.preferredWorkspaceId
            : undefined) ??
          (settings.lastWorkspaceId && workspaceIds.has(settings.lastWorkspaceId)
            ? settings.lastWorkspaceId
            : undefined) ??
          workspaces[0]?.id;

        const latestChat =
          !onboardingNeeded && initialWorkspaceId
            ? regularChats.find((chat) => chat.workspaceId === initialWorkspaceId)
            : undefined;
        let initialChat: AppBootstrapPayload["initialChat"] = null;
        if (latestChat) {
          deps.assertChatAccess?.(event, latestChat.id);
          initialChat = await deps.readChat(latestChat.id, APP_BOOTSTRAP_CHAT_WINDOW_REQUEST);
        }

        return {
          info,
          settings,
          appearance,
          nativeTheme: currentNativeTheme,
          onboardingNeeded,
          initialWorkspaceId,
          providers,
          workspaces,
          regularChats,
          initialChat,
          activitySnapshot: deps.getActivitySnapshot(),
        };
      },
    },
  };
}

/**
 * Consolidated `app:bootstrap` handler: resolves initial workbench metadata,
 * onboarding readiness (sharing one provider query), workspaces, regular chats,
 * latest active chat (when onboarding is finished), and live activity snapshot.
 */
export function registerAppBootstrapHandlers<Event>(deps: AppBootstrapDependencies<Event>): void {
  const entry = createAppBootstrapHandlers(deps)["app:bootstrap"];
  deps.handle("app:bootstrap", async (event, ...rawArgs) => {
    const args = entry.decode(...rawArgs);
    return entry.handle(event, ...args);
  });
}
