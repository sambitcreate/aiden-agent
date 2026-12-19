import { isWindowActive } from "./window-activity";
import type { UsageDateRange } from "./types";

/** A refetch interval that is switched off while the window is hidden or blurred. */
export function pollWhileWindowActive(intervalMs: number) {
  return () => (isWindowActive() ? intervalMs : false);
}

export const queryKeys = {
  providers: ["providers"] as const,
  chats: ["chats"] as const,
  /**
   * Not under `chats`: chat-list updaters (`setQueriesData({ queryKey: chats })`)
   * would otherwise rewrite it as a chat list. Its key carries the chat list's
   * `dataUpdatedAt`, so a chat-list refetch still rereads it.
   */
  pendingAttention: ["chatPendingAttention"] as const,
  bots: ["bots"] as const,
  bot: (id: string | undefined) => ["bot", id ?? "none"] as const,
  botChats: (id: string | undefined) => ["bot-chats", id ?? "none"] as const,
  /** Every Bot's live summary (the sidebar rows); `botLiveSummary(id)` is one Bot's. */
  botLiveSummaries: ["bot-live-summary"] as const,
  botLiveSummary: (id: string) => ["bot-live-summary", id] as const,
  /** One Bot's routines (the Routines panel); `["bot-routines"]` matches every Bot's. */
  botRoutines: (id: string) => ["bot-routines", id] as const,
  botCapabilityCatalog: ["bot-capability-catalog"] as const,
  botAccess: (id: string | undefined) => ["bot-access", id ?? "none"] as const,
  chatsIn: (workspaceId: string | undefined) => ["chats", workspaceId ?? "all"] as const,
  chat: (id: string) => ["chat", id] as const,
  workspaceFolderPresence: (workspaceId: string) =>
    ["workspace-folder-presence", workspaceId] as const,
  settings: ["settings"] as const,
  shortcuts: ["shortcuts"] as const,
  scheduledTasks: ["scheduledTasks"] as const,
  scheduledSettings: ["scheduledSettings"] as const,
  keepAwakeStatus: ["keepAwakeStatus"] as const,
  computerUseStatus: ["computerUseStatus"] as const,
  formFillStatus: ["formFillStatus"] as const,
  modelCatalogStatus: ["modelCatalogStatus"] as const,
  codexProviderStatus: ["codexProviderStatus", "openai-codex"] as const,
  profile: ["profile"] as const,
  usage: (range: UsageDateRange) => ["usage", range] as const,
  foundationModelsConnection: ["foundationModelsConnection"] as const,
  skills: ["skills"] as const,
  mcpServers: ["mcpServers"] as const,
  mcpPresets: ["mcpPresets"] as const,
  mcpLiveStatus: ["mcpLiveStatus"] as const,
  mcpDependents: (serverId: string) => ["mcpDependents", serverId] as const,
  mcpLaunchApprovals: ["mcpLaunchApprovals"] as const,
  mcpMacAppStatus: (presetId: string) => ["mcpMacAppStatus", presetId] as const,
  mcpToolList: (serverId: string, toolsRevision: string | undefined) =>
    ["mcpToolList", serverId, toolsRevision ?? null] as const,
  webSearch: ["webSearch"] as const,
  webFetch: ["webFetch"] as const,
  aidenRemote: ["aidenRemote"] as const,
  aidenRemotePairingRequests: ["aidenRemotePairingRequests"] as const,
  aidenRemoteRuntimeLoaded: ["aidenRemoteRuntimeLoaded"] as const,
  engineStatus: ["engineStatus"] as const,
  localModels: ["localModels"] as const,
  voiceResolution: ["voiceResolution"] as const,
  workspaces: ["workspaces"] as const,
  workspaceMemoryFacts: (workspaceId: string) => ["workspace-memory-facts", workspaceId] as const,
  git: (workspaceId: string | undefined) => ["git", workspaceId ?? "none"] as const,
  gitPullRequestStatus: (workspaceId: string | undefined) =>
    ["git-pull-request-status", workspaceId ?? "none"] as const,
  gitReview: (workspaceId: string | undefined) => ["git-review", workspaceId ?? "none"] as const,
  gitPushCapability: (workspaceId: string | undefined) =>
    ["git-push-capability", workspaceId ?? "none"] as const,
  gitComparisons: (workspaceId: string | undefined) =>
    ["git-comparison", workspaceId ?? "none"] as const,
  gitComparison: (workspaceId: string | undefined, targetRef: string | undefined) =>
    ["git-comparison", workspaceId ?? "none", targetRef ?? "none"] as const,
  gitTurnCheckpoints: (workspaceId: string | undefined, chatId: string | undefined) =>
    ["git-turn-checkpoints", workspaceId ?? "none", chatId ?? "none"] as const,
  gitTurnDiff: (
    workspaceId: string | undefined,
    chatId: string | undefined,
    turnId: string | undefined,
    path?: string | null,
  ) =>
    [
      "git-turn-diff",
      workspaceId ?? "none",
      chatId ?? "none",
      turnId ?? "none",
      path ?? "all",
    ] as const,
  gitBranches: (workspaceId: string | undefined) => ["gitBranches", workspaceId ?? "none"] as const,
  workspaceRepositoryIdentity: (workspaceId: string | undefined) =>
    ["workspace-repository-identity", workspaceId ?? "none"] as const,
  chatPullRequests: (chatId: string | undefined) =>
    ["chat-pull-requests", chatId ?? "none"] as const,
  startedChats: (leadChatId: string | undefined) => ["started-chats", leadChatId ?? ""] as const,
  chatFollowThrough: (chatId: string | undefined) =>
    ["chat-follow-through", chatId ?? "none"] as const,
  chatCurrentPullRequest: (chatId: string | undefined) =>
    ["chat-current-pull-request", chatId ?? "none"] as const,
  chatGoal: (chatId: string | undefined) => ["chat-goal", chatId ?? "none"] as const,
  chatGoalProposal: (chatId: string | undefined) =>
    ["chat-goal-proposal", chatId ?? "none"] as const,
  chatPullRequestsSidebar: (chatIds: readonly string[]) =>
    ["chat-pull-requests-sidebar", ...chatIds] as const,
  chatPullRequestCandidates: (chatId: string | undefined) =>
    ["chat-pull-request-candidates", chatId ?? "none"] as const,
  chatPullRequestPending: (chatId: string | undefined) =>
    ["chat-pull-request-pending", chatId ?? "none"] as const,
  gitWorktrees: (workspaceId: string | undefined) =>
    ["gitWorktrees", workspaceId ?? "none"] as const,
  skillCatalog: (workspaceId: string | undefined) =>
    ["skillCatalog", workspaceId ?? "none"] as const,
  workspaceSkillChoices: (workspaceId: string | undefined) =>
    ["workspaceSkillChoices", workspaceId ?? "none"] as const,
  workspaceFileIndex: (workspaceId: string | undefined) =>
    ["workspaceFileIndex", workspaceId ?? "none"] as const,
  modelInfo: (providerId: string | undefined) => ["modelInfo", providerId ?? "none"] as const,
};
