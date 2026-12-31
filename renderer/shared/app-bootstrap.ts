import type { AppearanceConfig } from "./appearance.js";
import type { ChatActivitySnapshot } from "./chat-activity.js";
import type { Chat, ChatMeta } from "./ipc-chat-schedule-contracts.js";
import type { Provider } from "./ipc-provider-contracts.js";
import type { AppSettings } from "./ipc-settings-usage-contracts.js";
import type { Workspace } from "./ipc-workspace-git-contracts.js";

export interface AppBootstrapRequest {
  legacyOnboardingComplete: boolean;
  preferredWorkspaceId?: string | null;
}

export interface AppBootstrapNativeTheme {
  themeSource: "system" | "light" | "dark";
  shouldUseDarkColors: boolean;
  shouldUseHighContrastColors?: boolean;
  shouldUseInvertedColorScheme?: boolean;
}

export interface AppBootstrapInfo {
  name: string;
  version: string;
  environment: string;
  capabilities: Record<string, unknown>;
}

export interface AppBootstrapChatRead {
  chat: Chat | null;
  imageArtifactRecoveryPending: boolean;
  imageArtifactRecoveryUnavailable: boolean;
  reconciliation: {
    chatId: string;
    workspaceId: string;
  } | null;
}

/** Single-roundtrip initial payload eliminating the serial renderer boot waterfall. */
export interface AppBootstrapPayload {
  info: AppBootstrapInfo;
  settings: AppSettings;
  appearance: AppearanceConfig;
  nativeTheme: AppBootstrapNativeTheme;
  onboardingNeeded: boolean;
  initialWorkspaceId: string | undefined;
  providers: Provider[];
  workspaces: Workspace[];
  regularChats: ChatMeta[];
  initialChat: AppBootstrapChatRead | null;
  activitySnapshot: ChatActivitySnapshot;
}
