import type { AppearanceConfig } from "./appearance.js";
import type { ChatActivitySnapshot } from "./chat-activity.js";
import type { Chat, ChatMeta, ChatWindowRequest } from "./ipc-chat-schedule-contracts.js";
import type { Provider } from "./ipc-provider-contracts.js";
import type { AppSettings } from "./ipc-settings-usage-contracts.js";
import type { Workspace } from "./ipc-workspace-git-contracts.js";

/** Default page size for `app:bootstrap` initial chat hydration (matches `LOCAL_CHAT_WINDOW_PAGE_SIZE`). */
export const APP_BOOTSTRAP_CHAT_WINDOW_LIMIT = 50;

/** Canonical newest-edge window request used by `app:bootstrap` when preloading the active chat. */
export const APP_BOOTSTRAP_CHAT_WINDOW_REQUEST: Readonly<
  Required<Pick<ChatWindowRequest, "edge" | "limit">>
> = {
  edge: "newest",
  limit: APP_BOOTSTRAP_CHAT_WINDOW_LIMIT,
};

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

/** Windowed chat read envelope returned by `app:bootstrap` (matches `ChatWindowReadResponse`). */
export interface AppBootstrapChatRead {
  chat: Chat | null;
  hasOlder: boolean;
  hasNewer: boolean;
  totalMessageCount: number;
  windowStartIndex: number;
  revision: string;
  cursorFound?: boolean;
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
