import {
  DESIGN_APP_SAVE_WATCH_OFF_CHANNEL,
  DESIGN_APP_SAVED_CHANNEL,
  parseDesignAppSaved,
  parseDesignAppSaveWatchOff,
  type DesignAppSaved,
  type DesignAppSaveWatchOff,
} from "../shared/design-canvas/app-saved";
import { parseStartedChatViews, type StartedChatView } from "../shared/child-chats";
import { parseBotRoutineModelDirectory } from "../shared/bot-routine-model-directory";
import type { ChatInputSourceV1 } from "../shared/chat-input-source";
import type {
  AttachFileAction,
  AttachToWorkspaceResult,
  InspectAttachFilesResult,
} from "../shared/chat-attach-workspace";
import type {
  ClaimedDesktopHandoff,
  ClaimHandoffRequest,
} from "../shared/chat-handoff";
import type {
  QuickChatExpandRequest,
  QuickChatExpandResult,
  QuickChatWindowMode,
} from "../shared/quick-chat";
import type { SettingsSection } from "../shared/settings-section";
import { DESIGN_APP_LOG_LINES, lastLogLines } from "../shared/design-app";
import type {
  DesignAppConsentAnswer,
  DesignAppConsentClosed,
  DesignAppConsentRequest,
  DesignAppLogs,
  DesignAppRunningScan,
  DesignAppScaffoldResult,
  DesignAppsSnapshot,
  DesignAppStatus,
  DesignBoardSnapshot,
  DesignBoardStatus,
  DesignComponentDiscovery,
} from "../shared/design-app";
import type {
  BufferedGenerationNotification,
  GenerationStreamBuffer,
  GenerationStreamProjection,
} from "./generation-stream";
import { createBotPeerApi } from "./bot-peers-api";
import { parseBotExecutionResumeStatus } from "../shared/bot-execution-resume";
import { parseBotRoutineModelSettings, parseBotRoutineModelCatalog, parseBotRoutineModelResult, parseBotRoutineModelRuns, type BotRoutineModelSave, type BotRoutineThinkingLevel } from "../shared/bot-routine-models";
import type { PeerProjectSource } from "../shared/peer-project-clone";
import { BOT_CONNECTOR_WATCH_CHANNELS as watchChannels } from "../shared/bot-connector-watches";
import type * as ConnectorWatch from "../shared/bot-connector-watches";
import { BOT_OPEN_WORK_CHANNELS as openWorkChannels, parseBotOpenWorkSnapshot, parseBotOpenWorkResult, parseBotOpenWorkEvidence, type BotOpenWorkMutation } from "../shared/bot-open-work";
import { BOT_PLAN_CHANNELS, type BotPlanDecision } from "../shared/bot-plans.js";
import type { AppControlSnapshot, AppControlOperation, AppControlReceipt } from "../shared/app-controls";
import type { InterruptedWaitV1 } from "../shared/interrupted-reply";
import type { ChatPendingAttention } from "../shared/chat-pending-attention";
import {
  parseSubagentHistoryDetailWithTranscript,
  type SubagentHistoryDetailWithTranscriptV1,
  type SubagentTranscriptUpdateV1,
} from "../shared/subagent-transcript";
import type { SavedChatIntent } from "../shared/chat-intent";
import type { CompactionEngine } from "../shared/compaction";
import type { WorkspaceFolderPresenceResult } from "../shared/workspace-folder-presence";
import { KEEP_AWAKE_CHANGED_CHANNEL, parseKeepAwakeStatus, type KeepAwakeStatus } from "../shared/keep-awake";
import { parseWindowControlsState, type WindowControlsState } from "../shared/window-chrome";
import {
  parseUsageLimitWaits,
  USAGE_LIMITS_CHANGED_CHANNEL,
  type UsageLimitWaitView,
  type UsageLimitsChangedEvent,
} from "../shared/usage-limits";
import {
  parseSpendingLimitUsd,
  parseSpendingStatusView,
  SPENDING_CHANGED_CHANNEL,
  type SpendingChangedEvent,
  type SpendingStatusView,
} from "../shared/spending";
import type { AnalyticsNoticeChoice, AnalyticsRegistryView, AnalyticsStatusView } from "../shared/analytics";
import {
  HOOKS_CHANGED_CHANNEL,
  isHooksOverview,
  type HookListing,
  type HookRunRecord,
  type HookSaveRequest,
  type HooksChangedEvent,
  type HooksOverview,
  type HookTestResult,
} from "../shared/hooks-settings";
import type {
  WorkspaceClonePreview,
  WorkspaceCloneProgress,
  WorkspaceCloneResult,
  WorkspaceOpenPathResult,
  WorkspacePathInspection,
} from "../shared/workspace-intake";
import type {
  FirstMessageWorktreeProgress,
  FirstMessageWorktreeRequest,
  FirstMessageWorktreeResult,
} from "../shared/worktree-on-send";
import { ACP_HARNESS_STATUS_CHANNEL, parseAcpHarnessStatus, type AcpHarnessStatus } from "../shared/acp-harness.js";
import {
  BOT_COMPUTER_CHANNELS,
  BOT_COMPUTERS_CHANGED_CHANNEL,
  parseBotComputerPointer,
  parseBotComputerStatus,
  parseBotComputersStatus,
  parseBotComputerViewerGrant,
  type BotComputerPointer,
  type BotComputersSettings,
  type BotComputersStatus,
  type BotComputerStatus,
  type BotComputerViewerGrant,
} from "../shared/bot-computers.js";
import type { AgentsInstructionNotice } from "../shared/agents-instructions-notice";
import type { ChatForkPosition } from "../shared/chat-copy-contract";
import type {
  TtsJobSnapshot,
  TtsSafeError,
  TtsServiceEvent,
  TtsSettingsV1,
  TtsSourceRef,
} from "../shared/tts";

type TtsSettings = TtsSettingsV1;// Thin, typed wrappers over Aiden Agent's Electron IPC bridge plus the chat streaming helper.

import type {
  ApprovalDecision,
  Attachment,
  Chat,
  ChatMeta,
  ChatMessage,
  ChatReadResponse,
  ChatTitleRenameResult,
  ChatStartParams,
  ComputerUseStatus,
  FormFillArtifactStatus,
  FormFillSettingsView,
  EngineStatus,
  ExternalEditor,
  GitBranches,
  GitCommitInput,
  GitCommitResult,
  GitComparison,
  GitComparisonDiffInput,
  GitDiffInput,
  GitFileDiff,
  GitHubPullRequestStatus,
  GitInfo,
  GitPushCapability,
  GitPushInput,
  GitPushResult,
  GitReview,
  GitWorktree,
  LocalVoiceModel,
  McpServer,
  McpLiveStatus,
  McpPresetState,
  McpServerDependents,
  McpStatus,
  McpToolSummary,
  McpPendingLaunchApproval,
  McpMacAppStatus,
  ModelInfo,
  FoundationModelsConnectionStatus,
  Profile,
  Provider,
  ProviderCatalogRefreshResult,
  ProviderCatalogUpdateResult,
  ModelsDevCatalogStatus,
  OnboardingProviderValidationResult,
  ProviderModelMetadata,
  CodexProviderSnapshot,
  CodexProviderStatusChanged,
  ProviderAuthDone,
  ProviderAuthError,
  ProviderAuthEvent,
  ProviderAuthPrompt,
  Skill,
  ScheduledRun,
  ScheduledTask,
  ScheduledTaskInput,
  ScheduledTaskSettings,
  UsageDateRange,
  UsageSummary,
  Workspace,
  WorkspaceFileDocument,
  WorkspaceFileIndex,
  WorkspaceFileWriteResult,
  WorkspacePermission,
  BoundedNonSecretProviderConfig,
  WebSearchProviderId,
  WebSearchRendererSnapshot,
  WebSearchRouteEntry,
  WebSearchSelection,
  WebSearchExistingAuthConsentRequest,
  WebSearchExistingAuthRendererSnapshot,
} from "./types";
import type { OnboardingOutcome, OnboardingSnapshot } from "../shared/onboarding";
import type { SkillInvocationV1 } from "../shared/slash-commands";
import type { WebFetchRendererSnapshot } from "../shared/web-fetch-settings";
import type { TranscriptImage } from "../shared/transcript-images";
import type {
  WebKeyPoolId,
  WebSearchKeyPoolRendererState,
  WebSearchKeyPoolStrategy,
} from "../shared/web-search-key-pool";
import {
  type AskUserQuestionAnswerStatus,
  type AskUserQuestionPromptV1,
  type AskUserQuestionResponseV1,
} from "../shared/ask-user-question";
import type {
  DiagnosticSupportStatusView,
  RendererDiagnosticPolicy,
  RendererDiagnosticReport,
} from "../shared/diagnostics";
import type {
  StorageCleanupPreview,
  StorageCleanupRequest,
  StorageCleanupResult,
  StorageReport,
} from "../shared/storage";
import type { BotSessionState } from "../../main/services/bot-runtime/bot-session-service";
import type {
  BotCreateInput,
  BotDefinition,
  BotRendererCanonicalPhoto,
  BotUpdateInput,
} from "../shared/bots";
import type {
  BotAccessUpdate,
  BotAccessView,
  BotCapabilityCatalog,
  BotNoticeAcknowledgement,
  BotNoticeStatus,
} from "../shared/bot-capabilities";

/** Bot access plus its current model selection, mirrored from the bot detail. */
export interface BotAccessState {
  access: BotAccessView;
  modelSelection?: { providerId: string; modelId: string };
  visionModelSelection?: { providerId: string; modelId: string };
  /** Full Access Web Search grant; always false for Custom access. */
  webSearchEnabled?: boolean;
}
import type { GenerationTimeline } from "../shared/generation-timeline";
import type {
  ChatRunInputAdmissionResult,
  ChatRunInputMode,
} from "../shared/chat-run-input";
import type { ToolApprovalDetails } from "../shared/assistant";
import type { ToolApprovalRuleView, ToolApprovalScope } from "../shared/tool-approval-scope";
import type { ToolApprovalPreview } from "../shared/tool-approval-preview";
import type { CommandReading } from "../shared/command-reading";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import {
  parseSubagentManagementResultV2,
  type SubagentManagementRequestV2,
  type SubagentManagementResultV2,
} from "../shared/subagent-management-v2";
import type { KeybindingMutation, KeybindingSnapshot } from "../shared/keybindings";
import {
  parseAppUpdateSnapshot,
  type AppUpdateCheckResult,
  type AppUpdateRestartResult,
  type AppUpdateSnapshot,
} from "../shared/app-update";
import type {
  AssistantLiveRendererEvent,
  AssistantLiveSnapshot,
  AssistantLiveStartIntent,
  LiveDisplaySources,
} from "../shared/assistant-live";
import {
  fallbackDetachedLifecycleStream,
  parseChatReadResponse,
  rememberChatReadReconciliation,
  rememberDetachedLifecycleStream,
  rememberOwnGenerationStream,
} from "./chat-terminal-sync";
import type { AppCapabilities } from "./app-capabilities";
import { parseSkillCatalog, type SkillCatalogEntry } from "../shared/slash-commands";
import { rememberAppendReconciliationFailure } from "./append-reconciliation";
import type {
  AidenRemoteConnectionMode,
  AidenRemoteBeginPairingResult,
  AidenRemoteSettingsSnapshot,
} from "../shared/aiden-remote";
import {
  parseAidenMcpApps,
  parseAidenMcpChatProvenance,
  parseAidenMcpIssuedApp,
  parseAidenMcpServerStatus,
  type AidenMcpAccess,
} from "../shared/aiden-mcp";
import type { ChatArtifactEventV1 } from "../shared/chat-artifacts";
import type { ModelCallRetryView } from "../shared/model-call-retry";
import type {
  ImageGenerationActionResult,
  ImageGenerationAddCustomModelRequest,
  ImageGenerationProviderId,
  ImageGenerationState,
  ImageModelRef,
  ImageGenerationSetModelEnabledRequest,
} from "../shared/image-generation/types";
import { createGenerationStreamBuffer, subscribeGenerationStream } from "./generation-stream";
import { parseTodoSnapshotView, type TodoSnapshotViewV1 } from "../shared/todo";
import type {
  ChatPullRequestCandidatesResult,
  ChatPullRequestCreateResult,
  ChatPullRequestDetectResult,
  ChatPullRequestLinkResult,
  ChatPullRequestListResult,
  ChatPullRequestPendingCreate,
  ChatPullRequestRef,
  ChatPullRequestView,
  ChatSidebarPullRequests,
} from "../shared/chat-pull-requests";
import { parseBtwEvent, type BtwEventV1, type BtwStartReceiptV1 } from "../shared/btw";
import { parseChatFollowThrough, type ChatFollowThroughV1 } from "../shared/follow-through";
import { parseGoalProposal, parseGoalView, type GoalProposalView, type GoalView } from "../shared/goal";
import type { BackgroundJobOutput } from "../shared/background-jobs";
import {
  parseDeviceHostCheck,
  type DeviceHostCheck,
  type SshDeviceHostConfig,
} from "../shared/device-ssh-hosts";
import {
  parseChatContextPressure,
  parseChatContextPressureNotification,
  type ChatContextPressureV1,
} from "../shared/context-pressure";
import {
  parseDeviceServiceState,
  parseDeviceSettings,
  parseDeviceStreamGrant,
  parseDeviceToolchainState,
  type DeviceActionInput,
  type DeviceConsentKind,
  type DeviceServiceState,
  type DeviceSession,
  type DeviceSettings,
  type DeviceStreamGrant,
  type DeviceToolchainState,
} from "../shared/devices";
import {
  parseDeviceRecordingInfo,
  parseDeviceRecordingList,
  parseDeviceSaveResult,
  type DeviceFeatureTarget,
  type DeviceRecordingInfo,
  type DeviceSaveResult,
} from "../shared/device-features";
import type {
  PeerDiscoveryState,
  PeerHostFeedMessage,
  PeerHostFeedSnapshot,
  PeerHostStatus,
  PeerHostView,
  PeerOperationOutcome,
  PeerPairingProgress,
  PeerPairingResult,
  PeerRepositoryIdentity,
  PeerRunFrameMessage,
  PeerRunSubscription,
  PeerRunTarget,
} from "../shared/peer-host";
import type { ChatTriagePatch, ChatTriageResult } from "../shared/chat-triage";
import type { PeerOperation } from "../shared/peer-operation";
import type { PeerBotSessionMessage, PeerBotSessionSubscription } from "../shared/peer-bot-session";
import type { LocalRunCursor, LocalRunFrameMessage } from "../shared/local-run-frames";
import type {
  WorkspaceArtifactsChangedEvent,
  WorkspaceArtifactImportPreview,
  WorkspaceArtifactV1,
  WorkspaceArtifactRevisionSummary,
  WorkspaceArtifactSourceResultV1,
  WorkspaceArtifactView,
} from "../shared/workspace-artifacts";
import type { DesignCanvas, DesignViewport } from "../shared/design-canvas/schema";
import {
  DESIGN_APP_FRAME_CHANNEL,
  DESIGN_APP_FRAME_MOUNT_CHANNEL,
  parseDesignAppFrameEvent,
  parseDesignAppFrameMountResult,
  type DesignAppFrameEvent,
  type DesignAppFrameMountResult,
} from "../shared/design-canvas/app-frame-events";
import type { DesignChatView } from "../shared/design-canvas/view";
import type { AppRouteList } from "../shared/design-canvas/app-routes";
import type { AppFrameErrorReport } from "../shared/design-canvas/app-frame-errors";
import type { AppDevice } from "../shared/design-canvas/app-devices";
import type { DesignMdTokenWire } from "../shared/design-canvas/design-tokens";

/** 3c (S95): why a page can't be copied or trashed (main's `AppPageRefusal`). */
export type DesignAppPageRefusal =
  | "config-router"
  | "dynamic"
  | "layout"
  | "no-file"
  | "several-files"
  | "special-files"
  | "relative-imports"
  | "route-literal"
  | "too-many"
  | "too-large"
  | "not-regular"
  | "truncated"
  | "read-only";

/** 3c (S97): a page-file ledger outcome (main's `PageFileOutcome`). */
export type DesignPageFileOutcome =
  | { chatId: string; file: string; n?: number; done: "trash" | "restore" | "adopt-undo" | "adopt-redo" }
  | {
      chatId: string;
      file: string;
      n?: number;
      failed: "trash" | "restore" | "adopt-undo" | "adopt-redo";
      reason: "changed" | "exists" | "io";
      /** 5c (S248): an adopt undo's files already put back. */
      left?: string[];
      /** 5c round 2 (S377): that undo's direction files still in the Trash. */
      inTrash?: string[];
      /** 5c (S248, S340): files an adopt redo's rollback couldn't put back. */
      unrestored?: string[];
    };

/** 5c (S249, S347): why Adopt can't change these files itself. */
export type DesignAdoptRefusal =
  | DesignAppPageRefusal
  | "unavailable"
  | "not-found"
  | "not-direction"
  | "locked"
  | "convention"
  | "changed"
  | "io";

/** 5c (S331): main's Adopt file plan; the renderer only shows and compares it. */
export type DesignAdoptPlan = {
  n: number;
  original: { frameId: string; route: string; file: string };
  direction: { frameId: string; route: string; file: string };
  /** Every direction file of the set, the adopted one first, then by n. */
  trashed: { route: string; file: string }[];
  /** Direction frames that leave the canvas, on every page. */
  frames: number;
  /** Other frames of the original's route that stay, not counting the original. */
  views: number;
};

/**
 * 5c round 1 (UI m5): where a refusal is, when main knows. `route` is the page
 * path whose files refused (the original's or a direction's, such as
 * `/pricing-v3`); `file` is the workspace-relative file a read refused.
 * Both are display-only, from main's own walk.
 */
export type DesignAdoptRefusalAt = { route?: string; file?: string };

export type DesignAdoptPlanResult = { plan: DesignAdoptPlan } | ({ error: DesignAdoptRefusal } & DesignAdoptRefusalAt);

export type DesignAdoptResult =
  | { adopted: { original: string; trashed: string[] }; originalFrameId: string; removed: string[]; revision: number; n: number }
  | ({ error: DesignAdoptRefusal | "moved"; plan?: DesignAdoptPlan; unrestored?: string[] } & DesignAdoptRefusalAt);
import { invoke, onNotification } from "./ipc-bridge";
import {
  APPROVAL_RULE_CHANNELS,
  type ApprovalRule,
  type ApprovalRuleAddInput,
  type ApprovalRuleChangeInput,
  type ApprovalRulePickerOption,
  type ApprovalRuleRowRef,
  type ApprovalRulesView,
} from "../shared/approval-rules";

export { invoke, onNotification } from "./ipc-bridge";
export { dictationApi, settingsApi, voiceApi } from "./ipc-voice";

export interface AppInfo {
  name: string;
  version: string;
  environment: string;
  capabilities: AppCapabilities;
}


/**
 * Runs this Mac hosts but this window did not start (a paired phone's turn,
 * another window's). Frames arrive batched, only for this window's own
 * observations.
 */
export const localRunsApi = {
  observe: (chatId: string, cursor?: LocalRunCursor) =>
    invoke<PeerRunSubscription>("runs:observeLocal", chatId, cursor ?? null),
  unobserve: (subscriptionId: string) => invoke<boolean>("runs:unobserveLocal", subscriptionId),
  onFrame: (handler: (message: LocalRunFrameMessage) => void) =>
    onNotification<LocalRunFrameMessage>("runs:local-frame", handler),
  /** Host-authority Stop for a run this window observes; false when it already finished. */
  stop: (runId: string) => invoke<boolean>("runs:stopLocal", runId),
  /** The given runs that have finished for good on this Mac. */
  settled: (runIds: readonly string[]) => invoke<string[]>("runs:settledLocal", [...runIds]),
};

export const peerHostsApi = {
  removeRoute: (hostId: string, routeId: string) => invoke<void>("remote:peerRouteRemove", hostId, routeId),
  restoreRoutes: (hostId: string) => invoke<void>("remote:peerRoutesRestore", hostId),
  pendingIntents: (hostId: string, chatId: string) => invoke<SavedChatIntent[]>("remote:peerIntentsList", hostId, chatId),
  saveIntent: (intent: SavedChatIntent) => invoke<void>("remote:peerIntentsPut", intent),
  removeIntent: (hostId: string, chatId: string, key: string) => invoke<void>("remote:peerIntentsRemove", hostId, chatId, key),
  list: () => invoke<PeerHostView[]>("remote:peersList"),
  pair: (payload: string) => invoke<PeerHostView>("remote:peersPair", payload),
  setEnabled: (id: string, enabled: boolean) => invoke<void>("remote:peersSetEnabled", id, enabled),
  remove: (id: string) => invoke<void>("remote:peersRemove", id),
  /**
   * Retries a host now: one backing off, or one blocked by a version
   * mismatch. A connected host is left alone; an auth or identity block
   * clears only by re-pairing.
   */
  reconnect: (id: string) => invoke<void>("remote:peerReconnect", id),
  operation: (hostId: string, operation: PeerOperation) =>
    invoke<unknown>("remote:peerOperation", hostId, operation),
  onChanged: (handler: () => void) => onNotification("remote:peers-changed", handler),
  /** Like `operation`, but failures come back as typed outcomes instead of throwing. */
  call: (hostId: string, operation: PeerOperation, admission?: { savedIntent: boolean }) =>
    invoke<PeerOperationOutcome>("remote:peerCall", hostId, operation, admission),
  statuses: () => invoke<PeerHostStatus[]>("remote:peerHostStatuses"),
  /** Last-known rows; null when the host is disabled or unknown. */
  feed: (hostId: string) => invoke<PeerHostFeedSnapshot | null>("remote:peerHostFeed", hostId),
  runSubscribe: (hostId: string, target: PeerRunTarget, afterSequence = 0) =>
    invoke<PeerRunSubscription>("remote:peerRunSubscribe", hostId, target, afterSequence),
  runUnsubscribe: (subscriptionId: string) =>
    invoke<boolean>("remote:peerRunUnsubscribe", subscriptionId),
  /** Follow a host Bot's durable conversation; frames arrive on `onBotSession`. */
  botSessionSubscribe: (hostId: string, botId: string) =>
    invoke<PeerBotSessionSubscription>("remote:peerBotSessionSubscribe", hostId, botId),
  botSessionUnsubscribe: (subscriptionId: string) =>
    invoke<boolean>("remote:peerBotSessionUnsubscribe", subscriptionId),
  onBotSession: (handler: (message: PeerBotSessionMessage) => void) =>
    onNotification<PeerBotSessionMessage>("remote:peer-bot-session", handler),
  onHostFeed: (handler: (message: PeerHostFeedMessage) => void) =>
    onNotification<PeerHostFeedMessage>("remote:host-feed", handler),
  onRunFrame: (handler: (message: PeerRunFrameMessage) => void) =>
    onNotification<PeerRunFrameMessage>("remote:peer-run-frame", handler),
  onHostState: (handler: (status: PeerHostStatus) => void) =>
    onNotification<PeerHostStatus>("remote:peer-host-state", handler),
  rename: (id: string, name: string) => invoke<PeerHostView>("remote:peersRename", id, name),
  /** Search for other desktops while the Add device sheet is open. */
  discoveryStart: () => invoke<PeerDiscoveryState>("remote:peerDiscoveryStart"),
  discoveryRefresh: () => invoke<PeerDiscoveryState>("remote:peerDiscoveryRefresh"),
  discoveryStop: () => invoke<void>("remote:peerDiscoveryStop"),
  onDiscovery: (handler: (state: PeerDiscoveryState) => void) =>
    onNotification<PeerDiscoveryState>("remote:peer-discovery", handler),
  pairRequest: (attemptId: string, deviceId: string, replaceHostId?: string) =>
    invoke<PeerPairingResult>("remote:peerPairRequest", attemptId, deviceId, replaceHostId),
  pairSetupCode: (
    attemptId: string,
    input: { deviceId: string; code: string } | { address: string; code: string },
    replaceHostId?: string,
  ) => invoke<PeerPairingResult>("remote:peerPairSetupCode", attemptId, input, replaceHostId),
  pairLink: (attemptId: string, link: string, replaceHostId?: string) =>
    invoke<PeerPairingResult>("remote:peerPairLink", attemptId, link, replaceHostId),
  pairCancel: (attemptId: string) => invoke<boolean>("remote:peerPairCancel", attemptId),
  onPairingProgress: (handler: (progress: PeerPairingProgress) => void) =>
    onNotification<PeerPairingProgress>("remote:peer-pairing-progress", handler),
};

export const appApi = {
  getInfo: () => invoke<AppInfo>("app:getInfo"),
  resetOnboarding: () => invoke<boolean>("app:resetOnboarding"),
  getOnboardingState: (legacyComplete: boolean) =>
    invoke<OnboardingSnapshot>("app:getOnboardingState", legacyComplete),
  setOnboardingOutcome: (outcome: OnboardingOutcome, selectedProviderId?: string) =>
    invoke<OnboardingSnapshot>("app:setOnboardingOutcome", outcome, selectedProviderId),
  setOnboardingProgress: (step: "profile" | "provider" | "bots", selectedProviderId?: string) =>
    invoke<OnboardingSnapshot>("app:setOnboardingProgress", step, selectedProviderId),
  rendererReady: () => invoke<boolean>("app:renderer-ready"),
  /** Widen this window for design mode; `widened` is false when the display is too narrow. */
  widenForDesign: () => invoke<{ widened: boolean }>("app:widenForDesign"),
  /** Whether widening could work: not full screen or maximized, on a display at least 1280 px wide. */
  designWindowCanWiden: () => invoke<{ canWiden: boolean }>("app:designWindowCanWiden"),
  /** The commands that can run now, so the menu bar greys out the rest. */
  setMenuCommands: (commandIds: readonly string[]) =>
    invoke<boolean>("app:setMenuCommands", [...commandIds]),
  setCloseGuard: (guard: { dirty: boolean; gitBusy: boolean; path?: string; saving: boolean }) =>
    invoke<boolean>("app:setCloseGuard", guard),
  setDockIcon: (preference: "aiden" | "monochrome") =>
    invoke<boolean>("app:setDockIcon", preference),
  /** Whether the app icon shows the Inbox's Needs you count; main does the counting. */
  setInboxDockBadge: (enabled: boolean) => invoke<void>("app:setInboxDockBadge", enabled),
};

/** The window controls Aiden draws in its own top bar on Linux. */
export const windowControlsApi = {
  state: async (): Promise<WindowControlsState | null> =>
    parseWindowControlsState(await invoke<unknown>("app:window:getState")),
  minimize: () => invoke<boolean>("app:window:minimize"),
  toggleMaximize: async (): Promise<WindowControlsState | null> =>
    parseWindowControlsState(await invoke<unknown>("app:window:toggleMaximize")),
  close: () => invoke<boolean>("app:window:close"),
  /** Opens the app menu (File, Edit, View…) at a point in the window, in CSS pixels. */
  showMenu: (point: { x: number; y: number }) => invoke<boolean>("app:window:showMenu", point),
  onStateChanged: (handler: (state: WindowControlsState) => void) =>
    onNotification<unknown>("app:window-state", (payload) => {
      const state = parseWindowControlsState(payload);
      if (state) handler(state);
    }),
};

export const appUpdatesApi = {
  state: async (): Promise<AppUpdateSnapshot> =>
    parseAppUpdateSnapshot(await invoke<unknown>("app:getUpdateState")),
  check: () => invoke<AppUpdateCheckResult>("app:checkForUpdates"),
  restart: () => invoke<AppUpdateRestartResult>("app:restartToUpdate"),
  onStateChanged: (handler: (snapshot: AppUpdateSnapshot) => void) =>
    onNotification<unknown>("app:update-state", (payload) =>
      handler(parseAppUpdateSnapshot(payload)),
    ),
};

// ── Providers & settings ──────────────────────────────────────────────
export const providersApi = {
  list: () => invoke<Provider[]>("providers:list"),
  save: (provider: Omit<Provider, "hasKey">, keyOverride?: string) =>
    invoke<Provider>("providers:save", provider, keyOverride),
  normalizeArtwork: (input: { name: string; dataBase64: string }) =>
    invoke<NonNullable<Provider["artwork"]>>("providers:normalizeArtwork", input),
  remove: (id: string) => invoke<void>("providers:remove", id),
  refresh: (providerId?: string) =>
    invoke<ProviderCatalogRefreshResult>("providers:refresh", providerId),
  refreshIfStale: () => invoke<ProviderCatalogRefreshResult>("providers:refreshIfStale"),
  catalogStatus: () => invoke<ModelsDevCatalogStatus>("providers:catalogStatus"),
  updateCatalogs: () => invoke<ProviderCatalogUpdateResult>("providers:updateCatalogs"),
  validateOnboardingApiKey: (providerId: "openai" | "anthropic", key: string) =>
    invoke<OnboardingProviderValidationResult>(
      "providers:validateOnboardingApiKey",
      providerId,
      key,
    ),
  test: (provider: Omit<Provider, "hasKey">, keyOverride?: string) =>
    invoke<{
      ok: true;
      modelCount: number;
      models: string[];
      modelMetadata: Record<string, ProviderModelMetadata>;
      recommendedModel?: string;
    }>("providers:test", provider, keyOverride),
  listModels: (provider: Omit<Provider, "hasKey">, keyOverride?: string) =>
    invoke<string[]>("providers:listModels", provider, keyOverride),
  authStatus: (providerId: "openai-codex") =>
    invoke<CodexProviderSnapshot>("providers:auth:status", providerId),
  authStart: (request: { flowId: string; providerId: string; authType?: "api_key" | "oauth" }) =>
    invoke<{ started: true }>("providers:auth:start", request),
  authRespond: (request: { flowId: string; providerId: string; promptId: string; value: string }) =>
    invoke<{ accepted: true }>("providers:auth:respond", request),
  authCancel: (request: { flowId: string; providerId: string }) =>
    invoke<{ cancelled: true } | { cancelled: false; reason: "finishing" }>(
      "providers:auth:cancel",
      request,
    ),
  logout: (providerId: string) => invoke<unknown>("providers:logout", providerId),
  /** Settings → Providers: let custom connectors use this provider's saved API key. */
  setConnectorKeySharing: (providerId: string, allowed: boolean) =>
    invoke<{ connectorKeySharing: boolean }>("providers:setConnectorKeySharing", providerId, allowed),
  onAuthPrompt: (handler: (prompt: ProviderAuthPrompt) => void) =>
    onNotification("providers:auth:prompt", handler),
  onAuthEvent: (handler: (event: ProviderAuthEvent) => void) =>
    onNotification("providers:auth:event", handler),
  onAuthDone: (handler: (event: ProviderAuthDone) => void) =>
    onNotification("providers:auth:done", handler),
  onAuthError: (handler: (event: ProviderAuthError) => void) =>
    onNotification("providers:auth:error", handler),
  onAuthStatusChanged: (handler: (event: CodexProviderStatusChanged) => void) =>
    onNotification("providers:auth:status-changed", handler),
};

export const appControlsApi = {
  acknowledgeNavigation: (requestId: string, status: "opened" | "blocked") => invoke<boolean>("settings:controls:navigation-ack", requestId, status),
  get: (chatId: string, panelId: string) => invoke<AppControlSnapshot>("settings:controls:get", chatId, panelId),
  apply: (chatId: string, panelId: string, operation: AppControlOperation) => invoke<AppControlReceipt>("settings:controls:apply", chatId, panelId, operation),
  onChanged: (handler: () => void) => onNotification("settings:controls-changed", handler),
};

async function harnessStatus(channel: string, providerId: string): Promise<AcpHarnessStatus> {
  const status = parseAcpHarnessStatus(await invoke<unknown>(channel, providerId));
  if (!status) throw new Error("Aiden returned an invalid runtime status.");
  return status;
}

/** Managed runtimes for agent-backed providers such as Google Antigravity. */
export const harnessApi = {
  status: (providerId: string) => harnessStatus("providers:harness:status", providerId),
  install: (providerId: string) => harnessStatus("providers:harness:install", providerId),
  cancelInstall: (providerId: string) => invoke<void>("providers:harness:cancel", providerId),
  remove: (providerId: string) => harnessStatus("providers:harness:remove", providerId),
  onChanged: (handler: (status: AcpHarnessStatus) => void) =>
    onNotification<unknown>(ACP_HARNESS_STATUS_CHANNEL, (payload) => {
      const status = parseAcpHarnessStatus(payload);
      if (status) handler(status);
    }),
};


export const assistantLiveApi = {
  status: () => invoke<AssistantLiveSnapshot>("assistant-live:status"),
  authorizeComputerUse: () => invoke<string | null>("assistant-live:authorize-computer-use", {}),
  start: (intent: AssistantLiveStartIntent) =>
    invoke<AssistantLiveSnapshot>("assistant-live:start", intent),
  stop: () => invoke<AssistantLiveSnapshot>("assistant-live:stop", {}),
  sendAudio: (sessionId: string, pcm: Uint8Array) =>
    invoke<boolean>("assistant-live:audio", { sessionId, pcm }),
  displaySources: () => invoke<LiveDisplaySources>("assistant-live:display-sources", {}),
  bindDisplay: (sourceId?: string) =>
    invoke<string | null>("assistant-live:display-bind", sourceId ? { sourceId } : {}),
  releaseDisplay: (bindingId: string) =>
    invoke<boolean>("assistant-live:display-release", { bindingId }),
  sendFrame: (sessionId: string, frame: Uint8Array) =>
    invoke<boolean>("assistant-live:frame", { sessionId, frame }),
  toolResult: (sessionId: string, requestId: string, response: Record<string, unknown>) =>
    invoke<boolean>("assistant-live:tool-result", { sessionId, requestId, response }),
  note: (sessionId: string, text: string, options?: { awaitDelivery?: boolean }) =>
    invoke<boolean>(
      "assistant-live:note",
      options?.awaitDelivery ? { sessionId, text, awaitDelivery: true } : { sessionId, text },
    ),
  onEvent: (handler: (event: AssistantLiveRendererEvent) => void) =>
    onNotification<AssistantLiveRendererEvent>("assistant-live:event", handler),
};

/** Settings → Image Generation. Keys go in only; state is redacted. */
export const imageGenerationApi = {
  state: () => invoke<ImageGenerationState>("imageGeneration:state"),
  setKey: (provider: ImageGenerationProviderId, key: string) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setKey", { provider, key }),
  removeKey: (provider: ImageGenerationProviderId) =>
    invoke<ImageGenerationActionResult>("imageGeneration:removeKey", { provider }),
  setModelEnabled: (provider: ImageGenerationProviderId, id: string, enabled: boolean) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setModelEnabled", { provider, id, enabled }),
  /** One write for many enable choices (Settings' bulk actions). */
  setModelsEnabled: (changes: ImageGenerationSetModelEnabledRequest[]) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setModelsEnabled", { changes }),
  setDefaultModel: (model: ImageModelRef | null) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setDefaultModel", model),
  addCustomModel: (request: ImageGenerationAddCustomModelRequest) =>
    invoke<ImageGenerationActionResult>("imageGeneration:addCustomModel", request),
  removeCustomModel: (model: ImageModelRef) =>
    invoke<ImageGenerationActionResult>("imageGeneration:removeCustomModel", model),
  /** User-initiated only: the one network path on this page. */
  fetchModels: (provider: ImageGenerationProviderId) =>
    invoke<ImageGenerationActionResult>("imageGeneration:fetchModels", { provider }),
};

/** Replies waiting for a provider usage limit to clear, on this Mac. */
export const usageLimitsApi = {
  list: async () => parseUsageLimitWaits(await invoke<unknown>("usageLimits:list")),
  /** Send the waiting reply's test request now; false when it was tried in the last 30 seconds. */
  retryNow: (ownerKind: UsageLimitWaitView["ownerKind"], ownerId: string) =>
    invoke<boolean>("usageLimits:retryNow", ownerKind, ownerId),
  onChanged: (handler: (waits: UsageLimitWaitView[]) => void) =>
    onNotification<UsageLimitsChangedEvent>(USAGE_LIMITS_CHANGED_CHANNEL, (event) => handler(parseUsageLimitWaits(event?.waits))),
};

export type BotSpendingLimitChoice = { kind: "default" } | { kind: "none" } | { kind: "amount"; usd: number };

function parseBotSpendingLimitChoice(value: unknown): BotSpendingLimitChoice {
  const choice = value as { kind?: unknown; usd?: unknown } | null;
  if (choice?.kind === "none") return { kind: "none" };
  const usd = choice?.kind === "amount" ? parseSpendingLimitUsd(choice.usd) : undefined;
  return usd === undefined ? { kind: "default" } : { kind: "amount", usd };
}

function parseAnalyticsStatus(value: unknown): AnalyticsStatusView {
  const status = value as Partial<Record<keyof AnalyticsStatusView, unknown>> | null;
  return {
    enabled: status?.enabled === true,
    envDisabled: status?.envDisabled === true,
    hasKey: status?.hasKey === true,
    noticePending: status?.noticePending === true,
  };
}

/** Usage-data consent (Settings → About, onboarding and the one-time notice). */
export const analyticsApi = {
  status: async () => parseAnalyticsStatus(await invoke<unknown>("analytics:status")),
  setEnabled: async (enabled: boolean) => parseAnalyticsStatus(await invoke<unknown>("analytics:setEnabled", enabled)),
  markNoticeShown: async (choice: AnalyticsNoticeChoice) =>
    parseAnalyticsStatus(await invoke<unknown>("analytics:markNoticeShown", choice)),
  registry: () => invoke<AnalyticsRegistryView>("analytics:registry"),
};

export const spendingApi = {
  status: async (ownerKind: SpendingStatusView["ownerKind"], ownerId: string) =>
    parseSpendingStatusView(await invoke<unknown>("spending:status", ownerKind, ownerId)),
  /** Raise the chat's limit, or the Bot's month, by the limit once more. */
  allowMore: async (notice: SpendingStatusView) =>
    parseSpendingStatusView(await invoke<unknown>("spending:allowMore", notice.ownerKind, notice.ownerId, notice)),
  botLimit: async (botId: string) => parseBotSpendingLimitChoice(await invoke<unknown>("spending:botLimit", botId)),
  /** "default" follows Settings, null is no limit, a number is the Bot's own. */
  setBotLimit: async (botId: string, choice: "default" | null | number) =>
    parseBotSpendingLimitChoice(await invoke<unknown>("spending:setBotLimit", botId, choice)),
  /** `ownerId` "*" means every chat or every Bot (the limits in Settings changed). */
  onChanged: (handler: (event: SpendingChangedEvent) => void) =>
    onNotification<SpendingChangedEvent>(SPENDING_CHANGED_CHANNEL, (event) => {
      if ((event?.ownerKind === "chat" || event?.ownerKind === "bot") && typeof event.ownerId === "string") handler(event);
    }),
};

type HookIpcResult<T> = { ok: true; value: T } | { ok: false; reason: string };

function unwrapHookResult<T>(result: HookIpcResult<T>): T {
  if (!result.ok) throw new Error(result.reason);
  return result.value;
}

export const hooksApi = {
  list: async (): Promise<HooksOverview> => {
    const overview = await invoke<unknown>("hooks:list");
    if (!isHooksOverview(overview)) throw new Error("Aiden could not read your hooks.");
    return overview;
  },
  approveProposal: async (proposalId: string) =>
    unwrapHookResult(await invoke<HookIpcResult<HookListing | undefined>>("hooks:approveProposal", proposalId)),
  rejectProposal: (proposalId: string) => invoke<boolean>("hooks:rejectProposal", proposalId),
  save: async (request: HookSaveRequest) =>
    unwrapHookResult(await invoke<HookIpcResult<HookListing | undefined>>("hooks:save", request)),
  /** Approve exactly the digest the owner saw; a hook that changed since is refused. */
  approveDigest: async (hookId: string, digest: string) =>
    unwrapHookResult(await invoke<HookIpcResult<HookListing>>("hooks:approveDigest", hookId, digest)),
  setEnabled: (hookId: string, enabled: boolean) => invoke<boolean>("hooks:setEnabled", hookId, enabled),
  delete: async (hookId: string) => unwrapHookResult(await invoke<HookIpcResult<void>>("hooks:delete", hookId)),
  setPaused: (paused: boolean) => invoke<boolean>("hooks:setPaused", paused),
  /**
   * Runs the hook's command against a sample payload. Only from an explicit Test press,
   * and only the version with `digest` (the one on screen); a hook that changed since is refused.
   */
  test: async (hookId: string, digest: string) =>
    unwrapHookResult(await invoke<HookIpcResult<HookTestResult>>("hooks:test", hookId, digest)),
  runLog: (hookId: string) => invoke<HookRunRecord[]>("hooks:runLog", hookId),
  onChanged: (handler: (event: HooksChangedEvent) => void) =>
    onNotification<HooksChangedEvent>(HOOKS_CHANGED_CHANNEL, (event) => {
      if (event && typeof event.reason === "string") handler(event);
    }),
};

/** Settings → Approvals, the rules page. */
export const approvalRulesApi = {
  list: () => invoke<ApprovalRulesView>(APPROVAL_RULE_CHANNELS.list),
  picker: () => invoke<ApprovalRulePickerOption[]>(APPROVAL_RULE_CHANNELS.picker),
  add: (input: ApprovalRuleAddInput) => invoke<ApprovalRule>(APPROVAL_RULE_CHANNELS.add, input),
  change: (input: ApprovalRuleChangeInput) => invoke<{ changed: boolean }>(APPROVAL_RULE_CHANNELS.change, input),
  remove: (ref: ApprovalRuleRowRef) => invoke<{ removed: boolean }>(APPROVAL_RULE_CHANNELS.remove, { ref }),
  refresh: () => invoke<ApprovalRulesView>(APPROVAL_RULE_CHANNELS.refresh),
  setAside: () => invoke<ApprovalRulesView>(APPROVAL_RULE_CHANNELS.setAside),
  onChanged: (handler: () => void) => onNotification(APPROVAL_RULE_CHANNELS.changed, () => handler()),
};

export const computerUseApi = {
  status: (force = false) => invoke<ComputerUseStatus>("computerUse:status", force),
  setEnabled: (enabled: boolean) => invoke<ComputerUseStatus>("computerUse:setEnabled", enabled),
  requestPermissions: () => invoke<ComputerUseStatus>("computerUse:requestPermissions"),
  /** Clear every chat's Computer Use grant and turn off Always allow. */
  resetChatGrants: () => invoke<{ cleared: number }>("computerUse:resetChatGrants"),
};

export const formFillApi = {
  status: () => invoke<FormFillSettingsView>("formFill:status"),
  setEnabled: (enabled: boolean) => invoke<FormFillSettingsView>("formFill:setEnabled", enabled),
  download: () => invoke<FormFillArtifactStatus>("formFill:download"),
  cancel: () => invoke<FormFillArtifactStatus>("formFill:cancel"),
  remove: () => invoke<FormFillArtifactStatus>("formFill:remove"),
  onProgress: (handler: (status: FormFillArtifactStatus) => void) =>
    onNotification<FormFillArtifactStatus>("formFill:progress", handler),
};

export const titleProvidersApi = {
  status: () => invoke<FoundationModelsConnectionStatus | null>("titleProviders:status"),
  refresh: () => invoke<FoundationModelsConnectionStatus | null>("titleProviders:refresh"),
};

export const usageApi = {
  summary: (range: UsageDateRange = "1y") => invoke<UsageSummary>("usage:summary", range),
};

export const scheduleApi = {
  list: () => invoke<ScheduledTask[]>("schedule:list"),
  save: (task: ScheduledTaskInput, expectedUpdatedAt?: number) =>
    invoke<ScheduledTask>("schedule:save", task, expectedUpdatedAt),
  remove: (id: string, expectedUpdatedAt: number) =>
    invoke<void>("schedule:remove", id, expectedUpdatedAt),
  pause: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledTask>("schedule:pause", id, expectedUpdatedAt),
  resume: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledTask>("schedule:resume", id, expectedUpdatedAt),
  runNow: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledRun>("schedule:runNow", id, expectedUpdatedAt),
  /** Later runs post into the task's own chat instead of the chat that made it. */
  useOwnChat: (id: string, expectedUpdatedAt: number) =>
    invoke<ScheduledTask>("schedule:use-own-chat", id, expectedUpdatedAt),
  /** A new link for a link task (the old one stops working), shown once. */
  rotateTriggerLink: (id: string) =>
    invoke<{ url: string; secret?: string }>("schedule:trigger-link:rotate", id),
  /** Whether the task has a link and its recent calls; never the link itself. */
  triggerLinkState: (id: string) =>
    invoke<{ hasLink: boolean; needsNewLink?: boolean; listenerOn: boolean; log: Array<{ at: number; outcome: string; preview: string; repeats?: number }> }>("schedule:trigger-link:state", id),
  /** Find sources for a task that runs when a connected app has news: opaque choices, valid for 15 minutes. */
  findTriggerConnectorSources: () =>
    invoke<ConnectorWatch.BotConnectorWatchSourceList>("schedule:trigger-connector:find-sources"),
  preview: (cron: string, timezone: string, count = 3) =>
    invoke<number[]>("schedule:preview", cron, timezone, count),
  scripts: (workspaceId?: string) => invoke<string[]>("schedule:scripts", workspaceId),
  settings: (patch?: Partial<ScheduledTaskSettings>) =>
    invoke<ScheduledTaskSettings>("schedule:settings", patch),
  /** What keeps this computer awake right now (Settings → Scheduled tasks → While you're away). */
  keepAwakeStatus: async () => parseKeepAwakeStatus(await invoke<unknown>("schedule:keepAwakeStatus")),
  onKeepAwakeChanged: (handler: (status: KeepAwakeStatus) => void) =>
    onNotification<unknown>(KEEP_AWAKE_CHANGED_CHANNEL, (status) => handler(parseKeepAwakeStatus(status))),
};

export const profileApi = {
  get: () => invoke<Profile>("profile:get"),
  setName: (name: string) => invoke<Profile>("profile:setName", name),
  shareImage: (dataUrl: string) => invoke<boolean>("profile:shareImage", dataUrl),
};

// ── Skills ────────────────────────────────────────────────────────────
export const skillsApi = {
  list: () => invoke<Skill[]>("skills:list"),
  save: (skill: Skill) => invoke<Skill>("skills:save", skill),
  remove: (id: string) => invoke<void>("skills:remove", id),
  catalog: async (workspaceId: string): Promise<SkillCatalogEntry[]> =>
    parseSkillCatalog(await invoke<unknown>("skills:catalog", workspaceId)),
  /** @deprecated Compatibility alias for the renderer-safe catalog. */
  /** Every skill a workspace could switch off, with whether it is off there. */
  workspaceChoices: (workspaceId: string) =>
    invoke<import("../../main/services/skill-registry").WorkspaceSkillChoice[]>(
      "skills:workspaceChoices",
      workspaceId,
    ),
  discovered: async (workspaceId: string): Promise<SkillCatalogEntry[]> =>
    parseSkillCatalog(await invoke<unknown>("skills:discovered", workspaceId)),
};

// ── MCP servers ───────────────────────────────────────────────────────
export const mcpApi = {
  /** Explicit Settings metadata check; never changes a Bot's grants. */
  inspectComposioWatch: () => invoke<import("../../main/services/bot-routine-events/connector-watch-composio-probe").ComposioWatchProbePublicResult>("mcp:composioWatch:inspect"),
  /** Explicit foreground Calendar read acceptance, separate from metadata inspection. */
  checkComposioCalendarReads: () => invoke<{ message: string }>("mcp:composioWatch:inspect", { calendarRead: true }),
  list: () => invoke<McpServer[]>("mcp:list"),
  /** Built-in provider catalog plus per-preset connection state. */
  presets: () => invoke<McpPresetState[]>("mcp:presets"),
  /** Save (or clear, with an empty string) a preset's API key. Keys never come back. */
  setPresetKey: (serverId: string, key: string) =>
    invoke<{ hasKey: boolean }>("mcp:setPresetKey", serverId, key),
  /** Resolves to the stored record (env/header values replaced by markers). `approveLaunch`: the editor, which shows the command, approves a local server to run. `fromEditor`: an editor save (sign-in and provider consent included), so kept values may follow an address it changed. */
  save: (server: McpServer, options?: { approveLaunch?: boolean; fromEditor?: boolean }) => invoke<McpServer>("mcp:save", server, options),
  /** Local servers not approved to run on this device (added or changed outside Aiden). */
  launchApprovals: () => invoke<McpPendingLaunchApproval[]>("mcp:launchApprovals"),
  approveLaunch: (id: string, fingerprint: string) => invoke<{ approved: true }>("mcp:approveLaunch", id, fingerprint),
  remove: (id: string) => invoke<void>("mcp:remove", id),
  status: (server: McpServer) => invoke<McpStatus>("mcp:status", server),
  /** Browser OAuth sign-in for a remote server. Resolves once tokens are stored. */
  /** `connectionError`: signed in and stored, but the follow-up connection failed for another reason. */
  authorize: (server: McpServer) => invoke<{ authorized: boolean; connectionError?: string }>("mcp:authorize", server),
  /** Stop a sign-in waiting in the browser; frees the loopback port at once. */
  cancelAuthorize: (id: string) => invoke<{ cancelled: boolean }>("mcp:cancelAuthorize", id),
  /** Forget this server's OAuth session and disconnect it. */
  signOut: (id: string) => invoke<{ authorized: false }>("mcp:signOut", id),
  /** Connect to an unsaved draft without persisting it. `apiKey` is a pasted, unsaved preset key. */
  testDraft: (server: McpServer, apiKey?: string) => invoke<McpStatus>("mcp:testDraft", server, apiKey),
  /** Schedules and Bots that rely on this server. */
  dependents: (id: string) => invoke<McpServerDependents>("mcp:dependents", id),
  /** Current per-server live status; changes arrive on `mcp:statusChanged`. */
  liveStatus: () => invoke<McpLiveStatus[]>("mcp:liveStatus"),
  /** The server's tools from its last discovery (never connects); null when none yet. */
  toolList: (id: string) => invoke<McpToolSummary[] | null>("mcp:toolList", id),
  /** Whether a Mac app connector's app (iMCP) is installed and open. Read-only. */
  macAppStatus: (presetId: string) => invoke<McpMacAppStatus>("mcp:macAppStatus", presetId),
  /** Open a Mac app connector's installed app. Only when the person chooses Open. */
  openMacApp: (presetId: string) => invoke<{ opened: true }>("mcp:openMacApp", presetId),
  onStatusChanged: (handler: (status: McpLiveStatus) => void) =>
    onNotification<McpLiveStatus>("mcp:statusChanged", handler),
  oauthStatus: (id: string) =>
    invoke<{ authorized: boolean; needsSignIn?: boolean; hasSession?: boolean; providerAuthorized?: boolean }>("mcp:oauthStatus", id),
  providerAuth: (server: McpServer, allowed: boolean) => invoke<{ authorized: boolean }>("mcp:providerAuth", server, allowed),
  /** Drop cached connections so the next message reconnects with current config. */
  reconnect: () => invoke<void>("mcp:reconnect"),
};

// ── Local diagnostics (main-owned policy and support actions) ─────────
export const diagnosticsApi = {
  policy: () => invoke<RendererDiagnosticPolicy>("diagnostics:policy"),
  reportRendererEvent: (report: RendererDiagnosticReport) =>
    invoke<{ accepted: boolean; referenceId: string }>("diagnostics:renderer-event", report),
  status: () => invoke<DiagnosticSupportStatusView>("diagnostics:status"),
  reveal: () => invoke<boolean>("diagnostics:reveal"),
  export: (includeCrashDumps: boolean) =>
    invoke<{ exported: boolean; manifest?: unknown }>("diagnostics:export", includeCrashDumps),
  delete: () => invoke<boolean>("diagnostics:delete"),
  enableMode: () =>
    invoke<{ enabled: boolean; expiresAt: null; disablesOnRestart: true }>(
      "diagnostics:mode-enable",
    ),
};

// ── Settings → Storage (disk usage and cleanup) ───────────────────────
export const storageApi = {
  /** The cached inventory; a stale one refreshes in the background. */
  report: () => invoke<StorageReport>("storage:report"),
  /** Wait for a fresh scan (the page's Refresh button). */
  refresh: () => invoke<StorageReport>("storage:refresh"),
  preview: (request: StorageCleanupRequest) =>
    invoke<StorageCleanupPreview>("storage:preview", request),
  cleanup: (request: StorageCleanupRequest) =>
    invoke<StorageCleanupResult>("storage:cleanup", request),
  onChange: (handler: (event: { kind: "scan-started" | "scan-finished" }) => void) =>
    onNotification<{ kind: "scan-started" | "scan-finished" }>("storage:changed", handler),
};

// ── Web Search provider registry ─────────────────────────────────────
export const webSearchApi = {
  get: () => invoke<WebSearchRendererSnapshot>("webSearch:get"),
  getExistingAuth: () =>
    invoke<WebSearchExistingAuthRendererSnapshot>("webSearch:existingAuth:get"),
  consentExistingAuth: (request: WebSearchExistingAuthConsentRequest) =>
    invoke<WebSearchRendererSnapshot>("webSearch:existingAuth:consent", request),
  revokeExistingAuth: () => invoke<WebSearchRendererSnapshot>("webSearch:existingAuth:revoke"),
  setEnabled: (enabled: boolean) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setEnabled", enabled),
  setSelection: (selection: WebSearchSelection) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setSelection", selection),
  setAutomaticRoute: (route: WebSearchRouteEntry[]) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setAutomaticRoute", route),
  setProviderConfig: (
    providerId: WebSearchProviderId,
    providerConfig: BoundedNonSecretProviderConfig | null,
  ) => invoke<WebSearchRendererSnapshot>("webSearch:setProviderConfig", providerId, providerConfig),
  setCredential: (providerId: WebSearchProviderId, key: string) =>
    invoke<WebSearchRendererSnapshot>("webSearch:setCredential", providerId, key),
  removeCredential: (providerId: WebSearchProviderId) =>
    invoke<WebSearchRendererSnapshot>("webSearch:removeCredential", providerId),
  keyPool: {
    get: (providerId: WebKeyPoolId) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:get", providerId),
    add: (providerId: WebKeyPoolId, key: string, label?: string) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:add", providerId, key, label),
    remove: (providerId: WebKeyPoolId, entryId: string) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:remove", providerId, entryId),
    reorder: (providerId: WebKeyPoolId, entryIds: string[]) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:reorder", providerId, entryIds),
    setStrategy: (providerId: WebKeyPoolId, strategy: WebSearchKeyPoolStrategy) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:setStrategy", providerId, strategy),
    resetCooldown: (providerId: WebKeyPoolId, entryId: string) =>
      invoke<WebSearchKeyPoolRendererState>("webSearch:keyPool:resetCooldown", providerId, entryId),
  },
};

// ── Web pages (web_fetch) and extract mode ───────────────────────────
export const webFetchApi = {
  get: () => invoke<WebFetchRendererSnapshot>("webSearch:pages:get"),
  setEnabled: (enabled: boolean) =>
    invoke<WebFetchRendererSnapshot>("webSearch:pages:setEnabled", enabled),
  setExtractEnabled: (enabled: boolean) =>
    invoke<WebFetchRendererSnapshot>("webSearch:pages:setExtractEnabled", enabled),
  setExtractAccountId: (accountId: string | null) =>
    invoke<WebFetchRendererSnapshot>("webSearch:pages:setExtractAccountId", accountId),
};

export const transcriptImagesApi = {
  load: (url: string) => invoke<TranscriptImage>("chat:loadTranscriptImage", url),
};

// ── Telegram remote control ──────────────────────────────────────────
export interface TelegramStatus {
  enabled: boolean;
  hasToken: boolean;
  allowedUserId?: number;
  providerId?: string;
  model?: string;
  workspaceId?: string;
  polling: boolean;
  botUsername?: string;
  queuedCount: number;
  thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel;
  draftPreviews: boolean;
  activity: "quiet" | "thinking" | "tools" | "verbose";
  lastError?: string;
  rendering: "rich" | "html";
  voiceMode: "hidden" | "mirror" | "always";
  threadedMode: boolean;
  activeProfile: string;
  profiles: Array<{
    name: string;
    hasToken: boolean;
    settings: { enabled?: boolean; allowedUserId?: number };
    status: { status: string; queuedCount: number; lastError?: string };
  }>;
  recentDiagnostics: Array<{
    at: number;
    level: "info" | "warning" | "error" | "recovery";
    message: string;
  }>;
}
export const telegramApi = {
  get: () => invoke<TelegramStatus>("telegram:get"),
  setKey: (key: string) => invoke<{ hasKey: boolean }>("telegram:setKey", key),
  setEnabled: (enabled: boolean) => invoke<boolean>("telegram:setEnabled", enabled),
  resetPairing: () => invoke<{ reset: boolean }>("telegram:resetPairing"),
  setProvider: (providerId: string, model: string) =>
    invoke<{ providerId: string; model: string }>("telegram:setProvider", providerId, model),
  setWorkspace: (workspaceId?: string) =>
    invoke<{ workspaceId?: string }>("telegram:setWorkspace", workspaceId),
  setExperience: (input: {
    thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel;
    draftPreviews: boolean;
    activity: "quiet" | "thinking" | "tools" | "verbose";
    rendering: "rich" | "html";
    voiceMode: "hidden" | "mirror" | "always";
    threadedMode: boolean;
  }) => invoke("telegram:setExperience", input),
  selectProfile: (profile: string) =>
    invoke<{ profile: string }>("telegram:selectProfile", profile),
  createProfile: (profile: string) =>
    invoke<{ profile: string }>("telegram:createProfile", profile),
  deleteProfile: (profile: string) =>
    invoke<{ deleted: boolean }>("telegram:deleteProfile", profile),
  onModelSelectionChanged: (handler: (selection: { providerId: string; model: string }) => void) =>
    onNotification("telegram:model-selection-changed", handler),
};

/**
 * Settings → Connections → Apps using Aiden. `issueApp` is the only call that
 * returns a credential; callers keep it in component state only.
 */
export const aidenMcpApi = {
  status: async () => parseAidenMcpServerStatus(await invoke<unknown>("remote:mcpStatus")),
  setEnabled: async (enabled: boolean) =>
    parseAidenMcpServerStatus(await invoke<unknown>("remote:mcpSetEnabled", enabled)),
  issueApp: async (input: { name: string; access: AidenMcpAccess }) =>
    parseAidenMcpIssuedApp(await invoke<unknown>("remote:mcpIssueApp", input)),
  listApps: async () => parseAidenMcpApps(await invoke<unknown>("remote:mcpListApps")),
  revokeApp: async (appId: string) => {
    const result = await invoke<{ revoked?: unknown } | undefined>("remote:mcpRevokeApp", appId);
    return result?.revoked === true;
  },
  chatProvenance: async (chatId: string) =>
    parseAidenMcpChatProvenance(await invoke<unknown>("remote:mcpChatProvenance", chatId)),
};

export const aidenRemoteApi = {
  setupPairing: (
    transport: "lan" | "tailscale",
    expected: {
      instanceId: string;
      enabled: boolean;
      connectionMode: AidenRemoteConnectionMode;
    },
  ) => invoke<AidenRemoteBeginPairingResult>("remote:setupPairing", transport, expected),
  get: () => invoke<AidenRemoteSettingsSnapshot>("remote:get"),
  setEnabled: (enabled: boolean) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setEnabled", enabled),
  setConnectionMode: (mode: AidenRemoteConnectionMode) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setConnectionMode", mode),
  setDisplayName: (displayName: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setDisplayName", displayName),
  moveToAvailablePort: () => invoke<AidenRemoteSettingsSnapshot>("remote:moveToAvailablePort"),
  connectTailscale: () => invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleConnect"),
  disconnectTailscale: () => invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleDisconnect"),
  reconcileTailscale: () => invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleReconcile"),
  reviewTailscaleTakeover: () =>
    invoke<import("../shared/aiden-remote").AidenRemoteTailscaleTakeoverReviewView>(
      "remote:tailscaleReviewTakeover",
    ),
  takeOverTailscale: (token: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:tailscaleTakeOver", token),
  beginPairing: (transport: "lan" | "tailscale") =>
    invoke<AidenRemoteBeginPairingResult>("remote:beginPairing", transport),
  closePairing: (pairingSessionId: string) =>
    invoke<{ closed: boolean }>("remote:closePairing", pairingSessionId),
  revokeDevice: (deviceId: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:revokeDevice", deviceId),
  addApprovedRoot: () => invoke<AidenRemoteSettingsSnapshot>("remote:addApprovedRoot"),
  removeApprovedRoot: (rootId: string) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:removeApprovedRoot", rootId),
  pendingApproval: (chatId: string) =>
    invoke<RemoteApprovalPrompt | null>("remote:getPendingApproval", chatId),
  pendingQuestion: (chatId: string) =>
    invoke<(AskUserQuestionPromptV1 & { source: "remote" }) | null>("remote:getPendingQuestion", chatId),
  respondQuestion: (chatId: string, promptId: string, response: AskUserQuestionResponseV1) =>
    invoke<{ status: "answered" | "elsewhere" }>("remote:respondQuestionFromHost", chatId, promptId, response),
  respondApproval: (
    chatId: string,
    approvalId: string,
    decision: "allow" | "deny",
    scope?: ToolApprovalScope,
  ) =>
    scope && scope !== "once"
      ? invoke<{ resolved: true }>("remote:respondApprovalFromHost", chatId, approvalId, decision, scope)
      : invoke<{ resolved: true }>("remote:respondApprovalFromHost", chatId, approvalId, decision),
  onChanged: (handler: () => void) => onNotification("remote:changed", handler),
  onApprovalChanged: (handler: (payload: { chatId: string }) => void) =>
    onNotification("remote:approval-changed", handler),
  setAcceptPairingRequests: (accept: boolean) =>
    invoke<AidenRemoteSettingsSnapshot>("remote:setAcceptPairingRequests", accept),
  listPairingRequests: () =>
    invoke<import("../shared/aiden-remote").AidenRemotePairingRequestPrompt[]>(
      "remote:listPairingRequests",
    ),
  respondPairingRequest: (requestId: string, decision: "allow" | "deny") =>
    invoke<import("../shared/aiden-remote").AidenRemotePairingRequestDecisionView>(
      "remote:respondPairingRequest",
      requestId,
      decision,
    ),
  onPairingRequestsChanged: (handler: () => void) =>
    onNotification("remote:pairing-requests-changed", handler),
};

// ── Voice + shortcut ──────────────────────────────────────────────────

/** On-device (sherpa-onnx / Parakeet) engine + model management. */
export const localVoiceApi = {
  status: () => invoke<EngineStatus>("localVoice:status"),
  /** Preload the on-device model so the first transcription starts faster. */
  warm: (modelId: string) => invoke<void>("localVoice:warm", modelId),
  listModels: () => invoke<LocalVoiceModel[]>("localModels:list"),
  downloadModel: (id: string) => invoke<void>("localModels:download", id),
  cancelDownload: (id: string) => invoke<boolean>("localModels:cancel", id),
  deleteModel: (id: string) => invoke<void>("localModels:delete", id),
};

export interface ModelDownloadProgress {
  id: string;
  downloaded: number;
  total: number;
  percentage: number;
  phase: "download" | "verify" | "extract";
}

export const shortcutApi = {
  get: () => invoke<KeybindingSnapshot>("shortcut:get"),
  setRecording: (recording: boolean) =>
    invoke<KeybindingSnapshot>("shortcut:set-recording", recording),
  set: (mutation: KeybindingMutation) => invoke<KeybindingSnapshot>("shortcut:set", mutation),
  onChanged: (handler: (snapshot: KeybindingSnapshot) => void) =>
    onNotification("shortcut:changed", handler),
};


// ── Attachments & model catalog ───────────────────────────────────────
export const attachmentsApi = {
  pickAndRead: (remainingSlots: number, includeImages: boolean, remainingInlineBytes: number) =>
    invoke<{ attachments: Attachment[]; skipped: number }>(
      "attachments:pickAndRead",
      remainingSlots,
      includeImages,
      remainingInlineBytes,
    ),
  readDroppedFiles: (
    files: readonly File[],
    remainingSlots: number,
    includeImages: boolean,
    remainingInlineBytes: number,
  ) =>
    window.aidenAPI.attachments.readDroppedFiles(
      files,
      remainingSlots,
      includeImages,
      remainingInlineBytes,
    ),
  readClipboardImages: (
    images: Array<{ mimeType: string; bytes: Uint8Array }>,
    remainingSlots: number,
    remainingInlineBytes: number,
  ) =>
    window.aidenAPI.attachments.readClipboardImages(images, remainingSlots, remainingInlineBytes),
};

export const modelsApi = {
  info: (providerId: string, modelIds: string[]) =>
    invoke<Record<string, ModelInfo>>("models:info", providerId, modelIds),
};

// ── Workspaces ────────────────────────────────────────────────────────
export const workspacesApi = {
  peerClonePreview: (workspaceId: string) => invoke<PeerProjectSource>("workspaces:peerClonePreview", workspaceId),
  peerClone: (input: { cloneId: string; hostId: string; workspaceId: string; selection: string; files: string[] }) => invoke<PeerOperationOutcome>("workspaces:peerClone", input),
  cancelPeerClone: (cloneId: string) => invoke<boolean>("workspaces:peerCloneCancel", cloneId),
  list: () => invoke<Workspace[]>("workspaces:list"),
  memoryFacts: (workspaceId: string) =>
    invoke<import("../../main/services/workspace-memory-facts").WorkspaceMemoryFactView[]>(
      "workspaces:memoryFacts",
      workspaceId,
    ),
  deleteMemoryFact: (workspaceId: string, factId: string) =>
    invoke<boolean>("workspaces:deleteMemoryFact", workspaceId, factId),
  get: (id: string) => invoke<Workspace | null>("workspaces:get", id),
  create: (input: { name?: string; permission?: WorkspacePermission }) =>
    invoke<Workspace>("workspaces:create", input),
  createFromFolder: () => invoke<Workspace | null>("workspaces:createFromFolder"),
  createScratch: () => invoke<Workspace>("workspaces:createScratch"),
  /** A hidden workspace for one No workspace chat: its own managed folder, global settings. */
  createNoWorkspace: () => invoke<Workspace>("workspaces:createNoWorkspace"),
  /**
   * Read-only check of a typed path (`/…`, `~/…`, or `./…` relative to the
   * given workspace's folder). Never creates anything.
   */
  inspectPath: (input: string, relativeToWorkspaceId?: string) =>
    invoke<WorkspacePathInspection>("workspaces:inspectPath", input, relativeToWorkspaceId),
  /**
   * Register a typed path as a workspace, or return the one already there.
   * With `create`, makes the final folder first when only its parent exists.
   */
  openPath: (input: string, options: { create: boolean; relativeToWorkspaceId?: string }) =>
    invoke<WorkspaceOpenPathResult<Workspace>>("workspaces:openPath", input, options),
  /** Validate a clone URL and suggest `<clone base>/<repo>` as the destination. */
  clonePreview: (url: string) => invoke<WorkspaceClonePreview>("workspaces:clonePreview", url),
  /**
   * Clone a repository (a deliberate network action) and register it.
   * `cloneId` (8–64 of `[A-Za-z0-9_-]`) routes progress and cancellation.
   */
  clone: (input: { cloneId: string; url: string; destination?: string }) =>
    invoke<WorkspaceCloneResult<Workspace>>("workspaces:clone", input),
  cancelClone: (cloneId: string) => invoke<boolean>("workspaces:cloneCancel", cloneId),
  onCloneProgress: (handler: (progress: WorkspaceCloneProgress) => void) =>
    onNotification<WorkspaceCloneProgress>("workspaces:clone-progress", handler),
  update: (
    id: string,
    patch: {
      name?: string;
      permission?: WorkspacePermission;
      memoryEnabled?: boolean;
      disabledSkills?: string[];
      disabledMcpServerIds?: string[];
      /** A mode of its own, or `null` to follow Settings → Approvals. */
      approvalMode?: import("../shared/approval-mode").ApprovalMode | null;
      /** Remove one "Allowed in this workspace" Mac grant. */
      revokeMacGrant?: import("../shared/approval-mode").MacGrantClass;
    },
  ) => invoke<Workspace>("workspaces:update", id, patch),
  remove: (id: string) => invoke<void>("workspaces:remove", id),
  gitInfo: (workspaceId: string) => invoke<GitInfo>("workspaces:gitInfo", workspaceId),
  /** Credential-free repository identity, or null outside a repository with a network remote. */
  repositoryIdentity: (workspaceId: string) =>
    invoke<PeerRepositoryIdentity | null>("workspaces:repositoryIdentity", workspaceId),
  /** Whether the workspace's folder is still on disk. */
  folderPresence: (workspaceId: string) =>
    invoke<WorkspaceFolderPresenceResult>("workspaces:folderPresence", workspaceId),
  /** Put back an Aiden-managed worktree whose folder was deleted, on its branch as it stands now. */
  restoreDeletedWorktree: (workspaceId: string) =>
    invoke<Workspace>("workspaces:restoreDeletedWorktree", workspaceId),
  openFolder: (workspaceId: string) => invoke<void>("workspaces:openFolder", workspaceId),
  externalEditors: (forceRefresh = false) =>
    invoke<ExternalEditor[]>("workspaces:externalEditors", forceRefresh),
  openInEditor: (workspaceId: string, editorId: string) =>
    invoke<void>("workspaces:openInEditor", workspaceId, editorId),
  files: (workspaceId: string) => invoke<WorkspaceFileIndex>("workspaces:files", workspaceId),
  readFile: (workspaceId: string, path: string) =>
    invoke<WorkspaceFileDocument>("workspaces:readFile", workspaceId, path),
  writeFile: (workspaceId: string, path: string, content: string, expectedVersion: string) =>
    invoke<WorkspaceFileWriteResult>(
      "workspaces:writeFile",
      workspaceId,
      path,
      content,
      expectedVersion,
    ),
};

// ── Interactive terminal ─────────────────────────────────────────────
export interface TerminalSession {
  id: string;
  workspaceId: string;
  cwd: string;
  /** The shell that actually launched this session (e.g. `/bin/zsh`). */
  resolvedShell: string;
  /** True when the preferred shell was skipped and a fallback launched it. */
  preferredShellSkipped: boolean;
}

export interface TerminalSnapshot {
  buffer: string;
  sequence: number;
}

export const browserApi = {
  popupMenu: (id: string, point: { x: number; y: number }, items: import("../shared/browser").BrowserMenuItem[]) =>
    invoke<import("../shared/browser").BrowserMenuChoice | null>("browser:popup-menu", id, point, items),
  dismissMenu: (id: string) => invoke<void>("browser:dismiss-menu", id),
  getState: (workspaceId: string) =>
    invoke<import("../shared/browser").BrowserState>("browser:get-state", workspaceId),
  command: (workspaceId: string, command: import("../shared/browser").BrowserCommand) =>
    invoke<import("../shared/browser").BrowserCommandResult>(
      "browser:command",
      workspaceId,
      command,
    ),
  onEvent: (callback: (event: import("../shared/browser").BrowserEvent) => void) =>
    onNotification<import("../shared/browser").BrowserEvent>("browser:event", callback),
  linkPreference: () =>
    invoke<import("../shared/browser").BrowserLinkOpening>("browser:link-preference"),
  setLinkPreference: (value: import("../shared/browser").BrowserLinkOpening) =>
    invoke<import("../shared/browser").BrowserLinkOpening>("browser:set-link-preference", value),
  openExternal: (url: string) => invoke<void>("browser:open-external", url),
  openFileExternal: (workspaceId: string, path: string) => invoke<void>("browser:open-file-external", workspaceId, path),
  /** A video the agent recorded, by the id its chat step names; null once it is gone. */
  recording: (recordingId: string) =>
    invoke<{ mimeType: string; data: Uint8Array } | null>("browser:recording", recordingId),
  revealRecording: (recordingId: string) => invoke<void>("browser:reveal-recording", recordingId),
};

async function botComputersStatus(channel: string): Promise<BotComputersStatus> {
  const status = parseBotComputersStatus(await invoke<unknown>(channel));
  if (!status) throw new Error("Aiden returned an invalid Bot computer status.");
  return status;
}

async function botComputer(channel: string, botId: string): Promise<BotComputerStatus> {
  const computer = parseBotComputerStatus(await invoke<unknown>(channel, botId));
  if (!computer) throw new Error("Aiden returned an invalid Bot computer.");
  return computer;
}

/** Settings → Computers & VMs → Bot computers and the profile's Computer section (Apple silicon only). */
export const botComputersApi = {
  status: () => botComputersStatus(BOT_COMPUTER_CHANNELS.status),
  setUp: () => botComputersStatus(BOT_COMPUTER_CHANNELS.setUp),
  cancelSetUp: () => invoke<void>(BOT_COMPUTER_CHANNELS.cancelSetUp),
  updateBase: () => botComputersStatus(BOT_COMPUTER_CHANNELS.updateBase),
  removeEverything: () => botComputersStatus(BOT_COMPUTER_CHANNELS.removeEverything),
  updateSettings: (patch: Partial<BotComputersSettings>) =>
    invoke<BotComputersSettings>(BOT_COMPUTER_CHANNELS.updateSettings, patch),
  give: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.give, botId),
  reset: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.reset, botId),
  remove: (botId: string) => invoke<void>(BOT_COMPUTER_CHANNELS.remove, botId),
  stop: (botId: string) => invoke<void>(BOT_COMPUTER_CHANNELS.stop, botId),
  /** The Computer tab's stream target. `start` boots a stopped computer; only a person's switch to the tab passes it. */
  viewerGrant: async (botId: string, options: { start: boolean }): Promise<BotComputerViewerGrant> => {
    const grant = parseBotComputerViewerGrant(await invoke<unknown>(BOT_COMPUTER_CHANNELS.viewerGrant, botId, options));
    if (!grant) throw new Error("Aiden returned an invalid viewer grant.");
    return grant;
  },
  takeOver: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.takeOver, botId),
  giveBack: (botId: string) => botComputer(BOT_COMPUTER_CHANNELS.giveBack, botId),
  pointer: async (botId: string): Promise<BotComputerPointer | null> =>
    parseBotComputerPointer(await invoke<unknown>(BOT_COMPUTER_CHANNELS.pointer, botId)),
  /** Element control (the guest driver lane) on a ready base without it; progress arrives as broadcasts. */
  setUpElementControl: () => botComputersStatus(BOT_COMPUTER_CHANNELS.setUpElementControl),
  checkPermissions: () => invoke<void>(BOT_COMPUTER_CHANNELS.checkPermissions),
  skipPermissions: () => invoke<void>(BOT_COMPUTER_CHANNELS.skipPermissions),
  /** The base computer's screen while setup waits for the person's grants. */
  baseViewerGrant: async (): Promise<BotComputerViewerGrant> => {
    const grant = parseBotComputerViewerGrant(await invoke<unknown>(BOT_COMPUTER_CHANNELS.baseViewerGrant));
    if (!grant) throw new Error("Aiden returned an invalid viewer grant.");
    return grant;
  },
  onChanged: (handler: (status: BotComputersStatus) => void) =>
    onNotification<unknown>(BOT_COMPUTERS_CHANGED_CHANNEL, (payload) => {
      const status = parseBotComputersStatus(payload);
      if (status) handler(status);
    }),
};

async function invokeDeviceToolchain(channel: string): Promise<DeviceToolchainState> {
  const toolchain = parseDeviceToolchainState(await invoke<unknown>(channel));
  if (!toolchain) throw new Error("The simulator tool versions were invalid.");
  return toolchain;
}

async function invokeDeviceState(channel: string, ...args: unknown[]): Promise<DeviceServiceState> {
  const state = parseDeviceServiceState(await invoke<unknown>(channel, ...args));
  if (!state) throw new Error("The simulator state response was invalid.");
  return state;
}

async function invokeDeviceSettings(channel: string, ...args: unknown[]): Promise<DeviceSettings> {
  const settings = parseDeviceSettings(await invoke<unknown>(channel, ...args));
  if (!settings) throw new Error("The simulator settings response was invalid.");
  return settings;
}

export const devicesApi = {
  getState: () => invokeDeviceState("devices:get-state"),
  setConsent: (kind: DeviceConsentKind, granted: boolean) =>
    invokeDeviceState("devices:consent", kind, granted),
  /** Refreshes this Mac and paired Macs; `"local"` never contacts paired Macs. */
  refresh: (scope?: "local") =>
    scope ? invokeDeviceState("devices:refresh", scope) : invokeDeviceState("devices:refresh"),
  /** Contacts paired Macs only when the user asks. */
  refreshPeers: () => invokeDeviceState("devices:refresh-peers"),
  open: (input: { chatId: string; deviceId: string; hostId?: string }) =>
    invoke<DeviceSession>("devices:open", input),
  close: (input: { chatId: string; hostId: string; deviceId: string; shutdown?: boolean }) =>
    invoke<void>("devices:close", input),
  action: (input: DeviceActionInput) => invokeDeviceSettings("devices:action", input),
  settings: (input: { hostId: string; deviceId: string }) =>
    invokeDeviceSettings("devices:settings", input),
  screenshot: async (input: { hostId: string; deviceId: string }): Promise<Uint8Array> => {
    const png = await invoke<unknown>("devices:screenshot", input);
    if (!(png instanceof Uint8Array) || png.byteLength === 0) {
      throw new Error("The simulator screenshot was invalid.");
    }
    return png;
  },
  streamGrant: async (): Promise<DeviceStreamGrant> => {
    const grant = parseDeviceStreamGrant(await invoke<unknown>("devices:stream-grant"));
    if (!grant) throw new Error("The simulator stream grant was invalid.");
    return grant;
  },
  /** Installed helper versions, read from disk only. */
  toolchain: () => invokeDeviceToolchain("devices:toolchain"),
  pruneTools: () => invokeDeviceToolchain("devices:prune-tools"),
  /** Turns every simulator permission off and deletes the installed helpers. */
  removeTools: () => invokeDeviceState("devices:remove-tools"),
  /** An explicit Start, Connect, or Retry for one host; approved outdated helpers update here. */
  startHost: (hostId: string) => invokeDeviceState("devices:start-host", hostId),
  /** Installs or updates one pinned helper on a host after the user confirmed it. */
  updateTool: (input: { hostId: string; tool: "hub" | "agent" }) => invokeDeviceState("devices:update-tool", input),
  /** Reads helper versions; contacts SSH hosts but never installs or starts anything. */
  inspectTools: () => invokeDeviceState("devices:inspect-tools"),
  saveSshHost: (config: SshDeviceHostConfig) => invokeDeviceState("devices:ssh-save", config),
  removeSshHost: (hostId: string) => invokeDeviceState("devices:ssh-remove", hostId),
  /** **Test connection**: contacts the host once; never installs or starts anything there. */
  testSshHost: async (config: SshDeviceHostConfig): Promise<DeviceHostCheck> => {
    const check = parseDeviceHostCheck(await invoke<unknown>("devices:ssh-test", config));
    if (!check) throw new Error("The connection check response was invalid.");
    return check;
  },
  onState: (handler: (state: DeviceServiceState) => void) =>
    onNotification<unknown>("devices:state", (payload) => {
      const state = parseDeviceServiceState(payload);
      if (state) handler(state);
    }),
  /** The native trackpad gesture ended (Electron's `gestureScrollEnd`), so a 3D orbit can settle. */
  onTrackpadScrollEnd: (handler: () => void) => onNotification<unknown>("devices:trackpad-scroll-end", () => handler()),
  /** An agent opened a device for this chat; it floats over the chat or its tab comes forward. */
  onReveal: (handler: (chatId: string, target?: { hostId: string; deviceId: string }) => void) =>
    onNotification<unknown>("devices:reveal", (payload) => {
      const value = (payload ?? {}) as { chatId?: unknown; hostId?: unknown; deviceId?: unknown };
      if (typeof value.chatId !== "string" || !value.chatId) return;
      const target =
        typeof value.hostId === "string" && value.hostId && typeof value.deviceId === "string" && value.deviceId
          ? { hostId: value.hostId, deviceId: value.deviceId }
          : undefined;
      handler(value.chatId, target);
    }),
  /** Shuts the device down if it is booted, then erases it. `deviceId` is its id now (an emulator goes back to its AVD name). */
  erase: (target: DeviceFeatureTarget) => invoke<{ wasBooted: boolean; deviceId: string }>("devices:erase", target),
  /** Host clipboard text to the device: the simulator pasteboard (send Cmd+V afterwards), or typed into the emulator. */
  pasteClipboard: (target: DeviceFeatureTarget) => invoke<{ bytes: number }>("devices:clipboard-paste", target),
  /** The simulator's pasteboard text onto the host clipboard. */
  copyClipboard: (target: DeviceFeatureTarget) => invoke<{ bytes: number }>("devices:clipboard-copy", target),
  recordings: async (): Promise<DeviceRecordingInfo[]> => {
    const list = parseDeviceRecordingList(await invoke<unknown>("devices:recordings-list"));
    if (!list) throw new Error("The simulator recordings response was invalid.");
    return list;
  },
  startRecording: async (input: DeviceFeatureTarget & { chatId: string }): Promise<DeviceRecordingInfo> => {
    const info = parseDeviceRecordingInfo(await invoke<unknown>("devices:recording-start", input));
    if (!info) throw new Error("The simulator recording response was invalid.");
    return info;
  },
  stopRecording: async (id: string): Promise<DeviceRecordingInfo> => {
    const info = parseDeviceRecordingInfo(await invoke<unknown>("devices:recording-stop", { id }));
    if (!info) throw new Error("The simulator recording response was invalid.");
    return info;
  },
  /** Shows the save dialog; a cancelled dialog deletes the recording. */
  saveRecording: (id: string) => invokeDeviceSave("devices:recording-save", { id }),
  discardRecording: (id: string) => invoke<void>("devices:recording-discard", { id }),
  saveScreenshot: (input: { hostId: string; deviceId: string }) => invokeDeviceSave("devices:screenshot-save", input),
  /** Saves the 3D view's framed-device PNG through the same save dialog. */
  saveFramedScreenshot: (input: { hostId: string; deviceId: string; png: Uint8Array }) =>
    invokeDeviceSave("devices:framed-screenshot-save", input),
  /** Reveals a file this launch saved from the Simulator tab. */
  revealSaved: (path: string) => invoke<void>("devices:reveal-saved", { path }),
  onRecordings: (handler: (recordings: DeviceRecordingInfo[]) => void) =>
    onNotification<unknown>("devices:recordings", (payload) => {
      const list = parseDeviceRecordingList(payload);
      if (list) handler(list);
    }),
};

async function invokeDeviceSave(channel: string, input: unknown): Promise<DeviceSaveResult> {
  const result = parseDeviceSaveResult(await invoke<unknown>(channel, input));
  if (!result) throw new Error("The save response was invalid.");
  return result;
}

export const terminalApi = {
  create: (workspaceId: string) => invoke<TerminalSession>("terminal:create", workspaceId),
  snapshot: (sessionId: string) => invoke<TerminalSnapshot>("terminal:snapshot", sessionId),
  write: (sessionId: string, data: string) => invoke<void>("terminal:write", sessionId, data),
  resize: (sessionId: string, cols: number, rows: number) =>
    invoke<void>("terminal:resize", sessionId, cols, rows),
  close: (sessionId: string) => invoke<void>("terminal:close", sessionId),
  /** The program running in the foreground, or null when the shell is at its prompt. */
  foregroundCommand: (sessionId: string) =>
    invoke<string | null>("terminal:foregroundCommand", sessionId),
};

// ── Git ───────────────────────────────────────────────────────────────
export const gitApi = {
  review: (workspaceId: string) => invoke<GitReview>("git:review", workspaceId),
  diff: (workspaceId: string, input: GitDiffInput) =>
    invoke<GitFileDiff>("git:diff", workspaceId, input),
  commit: (workspaceId: string, input: GitCommitInput) =>
    invoke<GitCommitResult>("git:commit", workspaceId, input),
  pushCapability: (workspaceId: string) =>
    invoke<GitPushCapability>("git:pushCapability", workspaceId),
  push: (workspaceId: string, input: GitPushInput) =>
    invoke<GitPushResult>("git:push", workspaceId, input),
  compare: (workspaceId: string, targetRef: string) =>
    invoke<GitComparison>("git:compare", workspaceId, targetRef),
  comparisonDiff: (workspaceId: string, input: GitComparisonDiffInput) =>
    invoke<GitFileDiff>("git:comparisonDiff", workspaceId, input),
  branches: (workspaceId: string) => invoke<GitBranches>("git:branches", workspaceId),
  checkout: (workspaceId: string, name: string) => invoke<void>("git:checkout", workspaceId, name),
  createBranch: (workspaceId: string, name: string) =>
    invoke<void>("git:createBranch", workspaceId, name),
  pullRequestStatus: (workspaceId: string, options?: { interactive?: boolean }) =>
    invoke<GitHubPullRequestStatus>(
      "git:pullRequestStatus",
      workspaceId,
      options?.interactive === true,
    ),
  worktrees: (workspaceId: string) => invoke<GitWorktree[]>("git:worktrees", workspaceId),
  createWorktree: (workspaceId: string, name: string) =>
    invoke<Workspace>("git:createWorktree", workspaceId, name),
  deleteManagedWorktree: (workspaceId: string, options?: { force?: boolean }) =>
    invoke<{ branchDeleted: boolean }>("git:deleteManagedWorktree", workspaceId, options),
  restoreManagedWorktree: (workspaceId: string, snapshotId: string, name?: string) =>
    invoke<Workspace>("git:restoreManagedWorktree", workspaceId, snapshotId, name),
};

// ── Chat ↔ pull requests ──────────────────────────────────────────────
// A chat durably links many PRs; the relationship is keyed by the canonical
// (host, repository, number) — never by the workspace's current branch.
export const pullRequestsApi = {
  list: (chatId: string) => invoke<ChatPullRequestListResult>("pullRequests:list", chatId),
  current: (chatId: string) =>
    invoke<{ pullRequest: ChatPullRequestView | undefined; reason: string; message?: string; rateLimitedUntil?: number }>(
      "pullRequests:current",
      chatId,
    ),
  /** Cache-only: each listed chat's best linked PR and dismissed refs, for sidebar rows. */
  sidebar: (chatIds: readonly string[]) =>
    invoke<Record<string, ChatSidebarPullRequests>>("pullRequests:sidebar", chatIds),
  candidates: (chatId: string, workspaceId?: string) =>
    invoke<ChatPullRequestCandidatesResult>("pullRequests:candidates", chatId, workspaceId),
  link: (chatId: string, input: { url: string }) =>
    invoke<ChatPullRequestLinkResult>("pullRequests:link", chatId, input),
  linkRef: (chatId: string, ref: ChatPullRequestRef, source?: "manual" | "branch-discovered") =>
    invoke<ChatPullRequestLinkResult>("pullRequests:linkRef", chatId, { ...ref, source }),
  unlink: (chatId: string, ref: ChatPullRequestRef) =>
    invoke<{ ok: boolean }>("pullRequests:unlink", chatId, ref),
  refresh: (chatId: string, ref?: ChatPullRequestRef) =>
    invoke<ChatPullRequestListResult>("pullRequests:refresh", chatId, ref),
  detectAfterPush: (
    chatId: string,
    input: { workspaceId: string; headBranch: string; expectedHeadSha?: string; repository?: string },
  ) => invoke<ChatPullRequestDetectResult>("pullRequests:detectAfterPush", chatId, input),
  create: (
    chatId: string,
    input: {
      workspaceId: string;
      title: string;
      body?: string;
      baseBranch: string;
      headBranch: string;
      expectedHeadSha?: string;
      repository?: string;
      draft?: boolean;
    },
  ) => invoke<ChatPullRequestCreateResult>("pullRequests:create", chatId, input),
  dismissPending: (chatId: string, operationId: string) =>
    invoke<void>("pullRequests:dismissPending", chatId, operationId),
  pending: (chatId: string) =>
    invoke<ChatPullRequestPendingCreate[]>("pullRequests:pending", chatId),
  adopt: (chatId: string, operationId: string, ref: ChatPullRequestRef) =>
    invoke<ChatPullRequestLinkResult>("pullRequests:adopt", chatId, operationId, ref),
};

// ── Workspace artifacts ───────────────────────────────────────────────
// Pages a workspace keeps in the Tools panel's Artifacts tab. Main owns the
// files and runs every source; the renderer only names ids.
export const workspaceArtifactsApi = {
  list: (workspaceId: string) => invoke<WorkspaceArtifactView[]>("workspaces:artifacts:list", workspaceId),
  rename: (workspaceId: string, artifactId: string, title: string) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:rename", workspaceId, artifactId, title),
  delete: (workspaceId: string, artifactId: string) =>
    invoke<{ removed: boolean }>("workspaces:artifacts:delete", workspaceId, artifactId),
  /** `revision` is the one the person was looking at; state from a page since replaced is dropped. */
  saveState: (workspaceId: string, artifactId: string, revision: number, state: Record<string, unknown>) =>
    invoke<void>("workspaces:artifacts:saveState", workspaceId, artifactId, revision, state),
  approve: (workspaceId: string, artifactId: string, digest: string) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:approve", workspaceId, artifactId, digest),
  /** Re-reads the page's sources in the workspace folder; every window gets a "refreshed" change. */
  refresh: (workspaceId: string, artifactId: string) =>
    invoke<Record<string, WorkspaceArtifactSourceResultV1>>("workspaces:artifacts:refresh", workspaceId, artifactId),
  /** Runs one of the page's buttons; main fills in the saved command. */
  run: (workspaceId: string, artifactId: string, action: string, args: unknown[], digest: string) =>
    invoke<{ ok: boolean; output: string }>("workspaces:artifacts:run", workspaceId, artifactId, action, args, digest),
  /** The page's kept earlier versions, newest first. */
  history: (workspaceId: string, artifactId: string) =>
    invoke<WorkspaceArtifactRevisionSummary[]>("workspaces:artifacts:history", workspaceId, artifactId),
  /** Brings back an earlier version; commands that differ from the approved ones need allowing again. */
  restore: (workspaceId: string, artifactId: string, revision: number) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:restore", workspaceId, artifactId, revision),
  /** Saves the page as a file the person picks; main reads the page and leaves out approval, ids and data. */
  exportPage: (workspaceId: string, artifactId: string) =>
    invoke<{ status: "saved" | "cancelled" }>("workspaces:artifacts:export", workspaceId, artifactId),
  /** Reads a page file the person picks and holds it in main until confirmed or discarded. */
  importPreview: (workspaceId: string) =>
    invoke<WorkspaceArtifactImportPreview>("workspaces:artifacts:importPreview", workspaceId),
  /** Adds the previewed page, never approved, under a free name. */
  importConfirm: (workspaceId: string, token: string) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:importConfirm", workspaceId, token),
  importDiscard: (workspaceId: string, token: string) =>
    invoke<{ discarded: boolean }>("workspaces:artifacts:importDiscard", workspaceId, token),
  /** Keep in Artifacts: saves a chat's native visual as a page of the chat's workspace. */
  keepVisual: (chatId: string, messageId: string, visualId: string) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:keepVisual", chatId, messageId, visualId),
  onChanged: (handler: (event: WorkspaceArtifactsChangedEvent) => void) =>
    onNotification<WorkspaceArtifactsChangedEvent>("workspaces:artifacts-changed", handler),
};

// ── Chats ─────────────────────────────────────────────────────────────
async function invokeChatMutation<T>(channel: string, ...args: unknown[]): Promise<T> {
  try {
    return await invoke<T>(channel, ...args);
  } catch (error) {
    rememberAppendReconciliationFailure(error);
    throw error;
  }
}

export const chatsApi = {
  activitySnapshot: () => invoke<unknown>("chats:activitySnapshot"),
  readMarkers: () => invoke<unknown>("chats:readMarkers"),
  markRead: (id: string, throughMessageId?: string) =>
    invoke<boolean>("chats:markRead", id, throughMessageId),
  triage: () => invoke<unknown>("chats:triage"),
  setTriage: (id: string, patch: ChatTriagePatch, ifRevision?: number) =>
    invoke<ChatTriageResult>("chats:setTriage", id, patch, ifRevision),
  list: (workspaceId?: string) => invoke<ChatMeta[]>("chats:list", workspaceId),
  get: async (id: string) => {
    const response = parseChatReadResponse(await invoke<ChatReadResponse>("chats:get", id), id);
    if (!response) throw new Error("The chat read response was invalid.");
    if (response.reconciliation) {
      rememberChatReadReconciliation(response.reconciliation, id);
    }
    return response.chat
      ? {
          ...response.chat,
          imageArtifactRecoveryPending: response.imageArtifactRecoveryPending,
          imageArtifactRecoveryUnavailable: response.imageArtifactRecoveryUnavailable,
        }
      : null;
  },
  waitUntilIdle: (id: string) => invoke<boolean>("chats:waitUntilIdle", id),
  compact: (id: string, engine?: CompactionEngine) =>
    invoke<
      | {
          compacted: true;
          engine?: CompactionEngine;
          durationMs?: number;
          tokensBefore?: number;
          estimatedTokensAfter?: number;
        }
      | {
          compacted: false;
          reason:
            | "already_compact"
            | "busy"
            | "archived"
            | "not_canonical"
            | "provider_unavailable"
            | "context_metadata_invalid"
            | "cancelled"
            | "compaction_failed";
        }
    >("chats:compact", id, engine),
  cancelCompact: (id: string) => invoke<boolean>("chats:cancelCompact", id),
  // This window no longer shows the chat, so a settled reply stops keeping its cache warm.
  releaseCacheWarming: (id: string) => invoke<boolean>("chats:releaseCacheWarming", id),
  // Next-request context projection for the composer meter. Pass the visible
  // draft, pending attachments, and the current model selection so the
  // projection matches what would actually be sent.
  contextPressure: async (
    chatId: string,
    draft?: {
      draftText?: string;
      attachments?: Attachment[];
      providerId?: string;
      modelId?: string;
    },
  ): Promise<ChatContextPressureV1 | null> => {
    const value = await invoke<unknown>("chats:contextPressure", {
      chatId,
      draftText: draft?.draftText,
      providerId: draft?.providerId,
      modelId: draft?.modelId,
      attachments: draft?.attachments?.map((attachment) => ({
        id: attachment.id,
        name: attachment.name,
        kind: attachment.kind,
        mimeType: attachment.mimeType,
        textLength: attachment.kind === "text" ? attachment.text?.length : undefined,
      })),
    });
    if (value === null) return null;
    const pressure = parseChatContextPressure(value);
    if (!pressure) throw new Error("The context pressure response was invalid.");
    return pressure;
  },
  // Pushed when the runtime's own projection changes mid-turn or after a
  // compaction that did not come through this renderer's stream.
  onContextPressure: (
    handler: (chatId: string, pressure: ChatContextPressureV1 | null) => void,
  ): (() => void) =>
    onNotification<unknown>("chat:context-pressure", (payload) => {
      const event = parseChatContextPressureNotification(payload);
      if (event) handler(event.chatId, event.pressure);
    }),
  todoSnapshot: async (id: string): Promise<TodoSnapshotViewV1 | null> => {
    const value = await invoke<unknown>("chats:todoSnapshot", id);
    if (value === null) return null;
    const snapshot = parseTodoSnapshotView(value);
    if (!snapshot || snapshot.chatId !== id)
      throw new Error("The todo snapshot response was invalid.");
    return snapshot;
  },
  btwStart: (chatId: string, question: string) =>
    invoke<BtwStartReceiptV1>("chats:btwStart", { chatId, question }),
  btwCancel: (chatId: string, requestId: string) =>
    invoke<boolean>("chats:btwCancel", { chatId, requestId }),
  btwClear: (chatId: string) => invoke<void>("chats:btwClear", { chatId }),
  // Follow-through: background jobs, followed pull requests and check-backs.
  followThrough: async (chatId: string): Promise<ChatFollowThroughV1> => {
    const value = parseChatFollowThrough(await invoke<unknown>("chats:followThrough", chatId));
    if (!value || value.chatId !== chatId) throw new Error("The follow-through response was invalid.");
    return value;
  },
  backgroundJobOutput: (chatId: string, jobId: string) =>
    invoke<BackgroundJobOutput>("chats:followThroughJobOutput", { chatId, jobId }),
  stopBackgroundJob: (chatId: string, jobId: string) =>
    invoke<void>("chats:followThroughStopJob", { chatId, jobId }),
  followPullRequest: (chatId: string) => invoke<void>("chats:followThroughFollowPullRequest", { chatId }),
  stopFollowingPullRequest: (chatId: string, ref: { host: string; repository: string; number: number }) =>
    invoke<void>("chats:followThroughStopFollow", { chatId, ...ref }),
  /** Read this chat's followed pull requests soon, or every chat's when `chatId` is omitted. */
  nudgeFollowedPullRequests: (chatId?: string) =>
    invoke<void>("chats:followThroughNudgePullRequests", chatId === undefined ? {} : { chatId }),
  cancelCheckBack: (chatId: string, id: string) => invoke<void>("chats:followThroughCancelCheckBack", { chatId, id }),
  // Keep-going goals: one per chat; `chats:goal-changed` carries every change.
  goal: async (chatId: string): Promise<GoalView | null> => {
    const value = await invoke<unknown>("chats:goal:get", chatId);
    if (value === null) return null;
    const goal = parseGoalView(value);
    if (!goal || goal.chatId !== chatId) throw new Error("The goal response was invalid.");
    return goal;
  },
  /** Sets the chat's goal (replacing any earlier one); send the objective as the next message after it. */
  setGoal: async (chatId: string, objective: string, source: "slash" | "menu" | "proposal"): Promise<GoalView> => {
    const goal = parseGoalView(await invoke<unknown>("chats:goal:set", { chatId, objective, source }));
    if (!goal) throw new Error("The goal response was invalid.");
    return goal;
  },
  /** `/until <command>`: a goal that is done when the command exits 0, checked after each answer, 5 checks at most. */
  setGoalCheck: async (chatId: string, command: string): Promise<GoalView> => {
    const goal = parseGoalView(await invoke<unknown>("chats:goal:set", { chatId, source: "until", check: command }));
    if (!goal) throw new Error("The goal response was invalid.");
    return goal;
  },
  pauseGoal: async (chatId: string): Promise<GoalView | null> => parseGoalView(await invoke<unknown>("chats:goal:pause", { chatId })),
  /** Resume, or Keep going: round 1 again, and a round starts now if the chat is idle. */
  resumeGoal: async (chatId: string): Promise<GoalView | null> => parseGoalView(await invoke<unknown>("chats:goal:resume", { chatId })),
  clearGoal: (chatId: string) => invoke<void>("chats:goal:clear", { chatId }),
  onGoalChanged: (handler: (chatId: string, goal: GoalView | null) => void) =>
    onNotification<unknown>("chats:goal-changed", (payload) => {
      const update = payload && typeof payload === "object" ? (payload as { chatId?: unknown; goal?: unknown }) : {};
      if (typeof update.chatId !== "string" || !update.chatId) return;
      const goal = update.goal === null ? null : parseGoalView(update.goal);
      if (update.goal !== null && !goal) return;
      handler(update.chatId, goal);
    }),
  /** The goal the agent suggested in this chat (`propose_goal`), waiting for Start or Not now. */
  goalProposal: async (chatId: string): Promise<GoalProposalView | null> => {
    const value = await invoke<unknown>("chats:goal:proposal", chatId);
    if (value === null) return null;
    const proposal = parseGoalProposal(value);
    if (!proposal || proposal.chatId !== chatId) throw new Error("The goal suggestion response was invalid.");
    return proposal;
  },
  /** Not now: the suggestion goes. */
  dismissGoalProposal: (chatId: string) => invoke<void>("chats:goal:dismissProposal", { chatId }),
  onGoalProposalChanged: (handler: (chatId: string, proposal: GoalProposalView | null) => void) =>
    onNotification<unknown>("chats:goal-proposal-changed", (payload) => {
      const update = payload && typeof payload === "object" ? (payload as { chatId?: unknown; proposal?: unknown }) : {};
      if (typeof update.chatId !== "string" || !update.chatId) return;
      const proposal = update.proposal === null ? null : parseGoalProposal(update.proposal);
      if (update.proposal !== null && !proposal) return;
      handler(update.chatId, proposal);
    }),
  /** This window's pane shows `chatId` (or no chat), with or without focus: where a due goal round can start. */
  reportGoalView: (chatId: string | null, focused: boolean) => invoke<void>("chats:goal:view", { chatId, focused }),
  /** A goal round main offered this window is due: start it here, or decline it so it runs without the window. */
  onGoalWindowRound: (handler: (request: { chatId: string; token: string }) => void) =>
    onNotification<unknown>("chats:goal-window-round", (payload) => {
      const request = payload && typeof payload === "object" ? (payload as { chatId?: unknown; token?: unknown }) : {};
      if (typeof request.chatId !== "string" || !request.chatId || typeof request.token !== "string" || !request.token) return;
      handler({ chatId: request.chatId, token: request.token });
    }),
  declineGoalWindowRound: (token: string) => invoke<void>("chats:goal:declineWindowRound", { token }),
  // Chats a lead chat started (Phase 5).
  startedChats: async (leadChatId: string): Promise<StartedChatView[]> =>
    parseStartedChatViews(await invoke<unknown>("chats:childChats", leadChatId)),
  stopStartedChat: (leadChatId: string, chatId: string) => invoke<unknown>("chats:childChatsStop", { leadChatId, chatId }),
  stopAllStartedChats: (leadChatId: string) => invoke<void>("chats:childChatsStopAll", { leadChatId }),
  onBtwEvent: (handler: (event: BtwEventV1) => void) =>
    onNotification<unknown>("chats:btw-event", (payload) => {
      const event = parseBtwEvent(payload);
      if (event) handler(event);
    }),
  create: (input: { title?: string; workspaceId: string; providerId?: string; model?: string }) =>
    invokeChatMutation<Chat>("chats:create", input),
  createWithFirstMessage: (input: {
    draftId: string;
    title?: string;
    /** Ignored by main: a Bot chat always lives in its managed home. */
    workspaceId?: string;
    /** Temporary floating chat hidden from sidebar, Inbox, Memory, and Remote until saved or attached. */
    ephemeral?: true;
    providerId?: string;
    model?: string;
    /** The new-chat pick's effort (an Agent Slider stop), saved on the chat with its model. */
    thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel;
    turnId: string;
    message: {
      role: "user";
      content: string;
      attachments?: Attachment[];
      grabbedElements?: import("../shared/browser-element-grab").GrabbedElementContextV1[];
    };
    skillInvocation?: SkillInvocationV1;
    /** Aiden Live sent this first message for the person ("By voice"). */
    inputSource?: ChatInputSourceV1;
  }) => invokeChatMutation<Chat>("chats:createWithFirstMessage", input),
  /**
   * First send with New worktree. Main creates (or, for the same draft,
   * reuses) the managed worktree before saving the chat in it. A worktree
   * failure saves nothing and resolves `{ ok: false, code: "worktree-failed" }`;
   * chat-save failures reject as `createWithFirstMessage` does.
   */
  createWithFirstMessageInWorktree: (input: {
    draftId: string;
    title?: string;
    /** The draft's workspace; must equal `worktree.sourceWorkspaceId`. */
    workspaceId: string;
    providerId?: string;
    model?: string;
    thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel;
    turnId: string;
    message: {
      role: "user";
      content: string;
      attachments?: Attachment[];
      grabbedElements?: import("../shared/browser-element-grab").GrabbedElementContextV1[];
    };
    skillInvocation?: SkillInvocationV1;
    inputSource?: ChatInputSourceV1;
    worktree: FirstMessageWorktreeRequest;
  }) => invokeChatMutation<FirstMessageWorktreeResult<Chat, Workspace>>("chats:createWithFirstMessage", input),
  /** Progress of the caller's own first-send worktree (fetching → creating → ready). */
  onFirstMessageWorktreeProgress: (handler: (progress: FirstMessageWorktreeProgress) => void) =>
    onNotification<FirstMessageWorktreeProgress>("chats:first-message-worktree-progress", handler),
  rename: (id: string, title: string) => invoke<void>("chats:rename", id, title),
  renameWithFoundationModels: (id: string) =>
    invoke<ChatTitleRenameResult>("chats:renameWithFoundationModels", id),
  /**
   * Change the model this chat answers with; other chats and new chats keep
   * theirs. A level sets the chat's own effort and `null` clears it; leaving it
   * out keeps the chat's level only while the model stays the same.
   */
  setModel: (
    id: string,
    providerId: string,
    model: string,
    thinkingLevel?: import("../shared/generation-thinking").GenerationThinkingLevel | null,
  ) =>
    thinkingLevel === undefined
      ? invoke<Chat | null>("chats:setModel", id, providerId, model)
      : invoke<Chat | null>("chats:setModel", id, providerId, model, thinkingLevel),
  /** Turn design mode on or off for this chat; every window hears `chats:design-mode-changed`. */
  setDesignMode: (id: string, enabled: boolean, source?: "toggle" | "shortcut" | "slash" | "card") =>
    invoke<Chat | null>("chats:setDesignMode", id, enabled, source),
  /**
   * Clone the whole visible chat, or fork it at `forkAt`. A fork with
   * `summary` also summarizes what the source did after the fork point.
   */
  copyVisibleHistory: (
    chatId: string,
    forkAt?: { messageId: string; position: ChatForkPosition },
    summary?: { instructions?: string },
  ) =>
    invokeChatMutation<Chat>("chats:copyVisibleHistory", {
      chatId,
      ...(forkAt ? { messageId: forkAt.messageId, position: forkAt.position } : {}),
      ...(summary ? { summary } : {}),
    }),
  /**
   * Fork a chat whose workspace folder is gone, through its newest reply, into
   * another workspace (or No workspace). The original chat is left as it is.
   */
  continueInNewChat: (chatId: string, workspaceId: string) =>
    invokeChatMutation<Chat>("chats:copyVisibleHistory", { chatId, continueInWorkspaceId: workspaceId }),
  retryForkSummary: (chatId: string) => invoke<Chat>("chats:retryForkSummary", { chatId }),
  cancelForkSummary: (chatId: string) => invoke<boolean>("chats:cancelForkSummary", { chatId }),
  skipForkSummary: (chatId: string) => invoke<Chat>("chats:skipForkSummary", { chatId }),
  export: (chatId: string) => invoke<{ status: "saved" | "cancelled" }>("chats:export", { chatId }),
  /** Save a stored chat image to Downloads under a new name; returns the saved path. */
  saveImageToDownloads: (chatId: string, attachmentId: string) =>
    invoke<{ path: string }>("chats:saveImageToDownloads", { chatId, attachmentId }),
  copyImage: (chatId: string, attachmentId: string) =>
    invoke<boolean>("chats:copyImage", { chatId, attachmentId }),
  /** A stored image's base64 bytes, to reuse it in a new message. */
  imageData: (chatId: string, attachmentId: string) =>
    invoke<{ data: string }>("chats:imageData", { chatId, attachmentId }),
  /** Reveal a file saved by saveImageToDownloads in Finder. */
  showSavedImage: (filePath: string) => invoke<boolean>("chats:showSavedImage", filePath),
  moveEmptyToWorkspace: (id: string, workspaceId: string) =>
    invoke<Chat>("chats:moveEmptyToWorkspace", id, workspaceId),
  /** Save a temporary floating chat so it appears in Chats (No workspace). */
  promoteEphemeral: (id: string) =>
    invoke<Chat>("chats:promoteEphemeral", id),
  /** Inspect scratch files inside a No workspace or temporary chat's private folder. */
  inspectAttachFiles: (id: string) =>
    invoke<InspectAttachFilesResult>("chats:inspectAttachFiles", id),
  /** Attach a No workspace or temporary chat in-place to a real project workspace. */
  attachToWorkspace: (input: {
    chatId: string;
    targetWorkspaceId: string;
    fileAction?: AttachFileAction;
  }) => invoke<AttachToWorkspaceResult<Chat>>("chats:attachToWorkspace", input),
  /** Clear the post-restart "continue Computer Use" callout without resuming. */
  dismissComputerUseContinue: (chatId: string) =>
    invoke<Chat>("chats:dismissComputerUseContinue", chatId),
  remove: (id: string) => invoke<void>("chats:remove", id),
  abandonTurn: (id: string, turnId: string) => invoke<boolean>("chats:abandonTurn", id, turnId),
  /** Whether the chat's last reply was cut short by a quit or crash and can be resumed. */
  replyInterrupted: (id: string) => invoke<boolean>("chats:replyInterrupted", id),
  /** The questions and approvals the interrupted reply was waiting on, questions first. */
  interruptedWaits: (id: string) => invoke<InterruptedWaitV1[]>("chats:interruptedWaits", id),
  dismissInterruptedWait: (id: string, waitId: string) => invoke<void>("chats:dismissInterruptedWait", id, waitId),
  /** What each listed local chat is waiting on, for the Inbox; unknown chats and idle ones are left out. */
  pendingAttention: (ids: readonly string[]) => invoke<ChatPendingAttention[]>("chats:pendingAttention", [...ids]),
  /** Dismiss a chat's Unavailable prompts (those settled when its window left). */
  dismissDetachedAttention: (id: string) => invoke<void>("chats:dismissDetachedAttention", id),
  htmlArtifactSrcdoc: (
    chatId: string,
    mediaId: string,
    theme?: {
      colorScheme?: "light" | "dark";
      canvas?: string;
      foreground?: string;
      secondary?: string;
      accent?: string;
      /** Allowlisted semantic tokens; main sanitizes them again. */
      vars?: Record<string, string>;
    },
  ) =>
    invoke<{ title: string; src: string } | undefined>("chats:htmlArtifactSrcdoc", {
      chatId,
      mediaId,
      theme,
    }),
  /** Remember a native visual's local state (tabs, filters, sliders) on its message. */
  updateUiVisualState: (chatId: string, messageId: string, visualId: string, state: Record<string, unknown>) =>
    invoke<boolean>("chats:updateUiVisualState", { chatId, messageId, visualId, state }),
  exportHtmlArtifact: (chatId: string, mediaId: string) =>
    invoke<{ saved: boolean; canceled: boolean }>("chats:exportHtmlArtifact", {
      chatId,
      mediaId,
    }),
  appendMessage: (
    id: string,
    message: {
      role: ChatMessage["role"];
      content: string;
      model?: string;
      attachments?: Attachment[];
      grabbedElements?: import("../shared/browser-element-grab").GrabbedElementContextV1[];
    },
    meta: {
      providerId?: string;
      model?: string;
      autoTitle?: boolean;
      turnId: string;
      skillInvocation?: SkillInvocationV1;
      /** Aiden Live sent this message for the person ("By voice"). */
      inputSource?: ChatInputSourceV1;
    },
  ) => invokeChatMutation<Chat>("chats:appendMessage", id, message, meta),
  approve: (
    approvalId: string,
    decision: ApprovalDecision,
    options?: { formFillExcludedOrders?: number[]; scope?: ToolApprovalScope },
  ) => invoke<void>("chat:approve", approvalId, decision, options),
  /** Persisted "always allow" rules, newest first. */
  listApprovalRules: () => invoke<ToolApprovalRuleView[]>("chat:listApprovalRules"),
  revokeApprovalRule: (id: string) =>
    invoke<{ revoked: boolean }>("chat:revokeApprovalRule", id),
  revokeAllApprovalRules: () =>
    invoke<{ revoked: number }>("chat:revokeAllApprovalRules"),
  answerQuestionnaire: (promptId: string, response: AskUserQuestionResponseV1) =>
    invoke<{ status: AskUserQuestionAnswerStatus } | undefined>(
      "chat:answerQuestionnaire",
      promptId,
      response,
    ),
};

export const botsApi = {
  getAccessNotice: () => invoke<BotNoticeStatus>("bots:getAccessNotice"),
  acknowledgeAccessNotice: (acknowledgement: BotNoticeAcknowledgement) =>
    invoke<BotNoticeStatus>("bots:acknowledgeAccessNotice", acknowledgement),
  /** Accepts Full access unless the person chose to review it first, in one step in main. */
  acceptFirstBotAccess: (acknowledgement: BotNoticeAcknowledgement) =>
    invoke<BotNoticeStatus>("bots:acceptFirstBotAccess", acknowledgement),
  getTelegramAccessNotice: (profile: string) =>
    invoke<BotNoticeStatus>("bots:getTelegramAccessNotice", profile),
  acknowledgeTelegramAccessNotice: (profile: string, acknowledgement: BotNoticeAcknowledgement) =>
    invoke<BotNoticeStatus>("bots:acknowledgeTelegramAccessNotice", {
      profile,
      acknowledgement,
    }),
  list: (includeArchived = false) => invoke<BotDefinition[]>("bots:list", includeArchived),
  get: (id: string) => invoke<BotDefinition | null>("bots:get", id),
  getCanonicalPhoto: (id: string) =>
    invoke<BotRendererCanonicalPhoto | null>("bots:getCanonicalPhoto", id),
  create: (input: { bot: BotCreateInput; access: BotAccessUpdate }) =>
    invoke<BotDefinition>("bots:create", input),
  update: (input: BotUpdateInput) => invoke<BotDefinition>("bots:update", input),
  getCapabilityCatalog: (botId?: string) =>
    invoke<BotCapabilityCatalog>("bots:getCapabilityCatalog", botId),
  /** The thinking levels one catalog model supports; null when unknown. */
  getModelThinkingLevels: (input: { botId?: string; providerId: string; modelId: string }) =>
    invoke<BotRoutineThinkingLevel[] | null>("bots:getModelThinkingLevels", input),
  getBotAccess: (id: string) => invoke<BotAccessState | null>("bots:getBotAccess", id),
  updateBotAccess: (input: { botId: string; expectedRevision: string; access: BotAccessUpdate }) =>
    invoke<BotAccessView>("bots:updateBotAccess", input),
  /** Permanently erases the Bot: chat, memory, routines, files, photo, Telegram link. */
  delete: (botId: string) => invoke<void>("bots:delete", botId),
  sessionState: (botId: string) => invoke<BotSessionState>("bots:sessionState", botId),
  /** Send to the Bot's one conversation. `requestId` is a fresh UUID per send, so a retry never doubles it. */
  send: (input: {
    botId: string;
    text: string;
    requestId: string;
    whenBusy?: "steer" | "followUp";
    attachments?: Array<{ type: "image"; mimeType: string; data: string }>;
  }) => invoke<{ submissionId: string; deduped: boolean }>("bots:send", input),
  resume: (botId: string, requestId: string, options?: { acknowledgeUnknownCost?: true; expectedSubmissionId?: string; expectedCostReceiptId?: string }) =>
    invoke<BotSessionState>("bots:resume", { botId, requestId, ...(options?.acknowledgeUnknownCost ? { acknowledgeUnknownCost: true, expectedSubmissionId: options.expectedSubmissionId, expectedCostReceiptId: options.expectedCostReceiptId } : {}) }),
  dismiss: (botId: string, requestId: string) =>
    invoke<BotSessionState>("bots:dismiss", { botId, requestId }),
  /** Stop the reply that is running now. */
  stop: (botId: string) => invoke<BotSessionState>("bots:stop", botId),
  /** Pause the Bot (its turn, routines and replies) until `unpause`; the button reads Resume. */
  pause: (botId: string) => invoke<BotSessionState>("bots:pause", botId),
  /** Clear the pause. An interrupted turn then shows its Resume card again. */
  unpause: (botId: string) => invoke<BotSessionState>("bots:unpause", botId),
  /** Remove a queued message before its turn starts. */
  withdraw: (botId: string, submissionId: string) =>
    invoke<import("../../main/services/bot-runtime/bot-session-service").BotWithdrawResult>("bots:withdraw", {
      botId,
      submissionId,
    }),
  /** Answer a Bot tool approval by its wait id; the first answer wins. */
  approve: (waitId: string, decision: "allow" | "deny", scope?: "always") =>
    invoke<{ decided: boolean }>("bots:approve", { waitId, decision, ...(scope === undefined ? {} : { scope }) }),
  allowedList: (botId?: string) =>
    invoke<import("../shared/tool-approval-scope").BotAllowedEntry[]>("bots:allowed:list", botId === undefined ? {} : { botId }),
  removeAllowed: (botId: string, entryId: string) =>
    invoke<{ removed: boolean }>("bots:allowed:remove", { botId, entryId }),
  onAllowedChanged: (handler: (payload: { botId: string }) => void) =>
    onNotification("bots:allowed:changed", handler),
  /**
   * Answer the Bot's A–E question by its wait id; `answered` is false once the
   * question is no longer waiting (answered elsewhere or withdrawn).
   */
  answerQuestion: (botId: string, waitId: string, answer: import("../shared/ask-user-question").AskUserQuestionResponseV1) =>
    invoke<{ answered: boolean }>("bots:answerQuestion", { botId, waitId, answer }),
  /** Answer only the offered choice for this live authorization attempt. */
  answerAccessRequest: (botId: string, waitId: string, choice: import("../shared/bot-access-requests").BotAccessChoice) =>
    invoke<{ answered: boolean; savedForFuture?: true }>("bots:answerAccessRequest", { botId, waitId, choice }),
  /** Answer or stop the exact plan shown by the host. */
  respondPlan: (input: { botId: string; planId: string; decision: BotPlanDecision }) =>
    invoke<{ result: "done" | "not_waiting" }>(BOT_PLAN_CHANNELS.respond, input),
  /**
   * Answer the Bot's hand-off card by its wait id with Done or Skip, and an
   * optional note; `answered` is false once the card is no longer waiting.
   */
  answerHandoff: (
    botId: string,
    waitId: string,
    outcome: import("../shared/bot-handoffs").BotHandoffOutcome,
    note?: string,
  ) =>
    invoke<{ answered: boolean }>("bots:answerHandoff", {
      botId,
      waitId,
      outcome,
      ...(note === undefined ? {} : { note }),
    }),
  /** Open on a hand-off card: its page in the Bot's browser or the system browser. */
  openHandoff: (botId: string, waitId: string) =>
    invoke<{ opened: import("../../main/services/bot-runtime/bot-handoff-open").BotHandoffOpened }>("bots:openHandoff", {
      botId,
      waitId,
    }),
  pendingApprovals: (botId: string) =>
    invoke<import("../../main/services/bot-runtime/bot-approvals").BotApprovalPrompt[]>(
      "bots:pendingApprovals",
      botId,
    ),
  onApproval: (handler: (prompt: import("../../main/services/bot-runtime/bot-approvals").BotApprovalPrompt) => void) =>
    onNotification("bots:approval", handler),
  onApprovalSettled: (handler: (settled: { botId: string; waitId: string; outcome: string }) => void) =>
    onNotification("bots:approval-settled", handler),
  liveSubscribe: (botId: string) =>
    invoke<import("../shared/bot-live").BotLiveSnapshot>("bots:live:subscribe", botId),
  liveUnsubscribe: (botId: string) => invoke<void>("bots:live:unsubscribe", botId),
  liveSummary: (botId: string) =>
    invoke<import("../shared/bot-live").BotLiveSummary>("bots:live:summary", botId),
  onLiveEvent: (handler: (event: import("../shared/bot-live").BotLiveEvent) => void) =>
    onNotification<import("../shared/bot-live").BotLiveEvent>("bots:live:event", handler),
  /** Start Chat on a starter Bot: the same Bot every time; only the first call reports `created`. */
  /** A Template's Create bot; `version` is the template version on screen, and another version is refused. */
  createFromPreset: (input: { presetId: string; version?: number; access?: BotAccessUpdate }) =>
    invoke<{ bot: BotDefinition; created: boolean }>("bots:createFromPreset", input),
  /** Onboarding's silent first Bot: made once; a repeat returns the same Bot. */
  createFirst: () => invoke<{ bot: BotDefinition; created: boolean }>("bots:createFirst"),
  /** Template id → the Bot it already made, so Templates offers Open. */
  presetBots: () => invoke<Record<string, string>>("bots:presetBots"),
  /** The one-time self-intro of a Bot made with the create flow. */
  introduce: (botId: string) => invoke<boolean>("bots:introduce", botId),
  /** Read-only Files: the Bot's own folder. */
  files: {
    list: (botId: string) => invoke<import("./types").WorkspaceFileIndex>("bots:files:list", botId),
    read: (botId: string, path: string) =>
      invoke<import("./types").WorkspaceFileDocument>("bots:files:read", botId, path),
  },
  /** Connect on a connect card for an app already connected in Aiden: the app joins this Bot's Custom access. */
  grantConnection: (botId: string, pluginId: string) =>
    invoke<void>("bots:connections:grant", botId, pluginId),
  /** Not now on a connect card: this Bot won't suggest that connection again. */
  dismissConnection: (botId: string, pluginId: string) =>
    invoke<void>("bots:connections:dismiss", botId, pluginId),
  setPhoto: (botId: string, photo: { mimeType: "image/png" | "image/jpeg"; data: string }) =>
    invoke<void>("bots:photo:set", botId, photo),
  removePhoto: (botId: string) => invoke<void>("bots:photo:remove", botId),
  routines: {
    list: (botId: string) =>
      invoke<import("../../main/services/scheduled-bot-routines").BotRoutine[]>("bots:routines:list", botId),
    create: (input: import("../../main/services/scheduled-bot-routines").BotRoutineCreateInput) =>
      invoke<import("../../main/services/scheduled-bot-routines").BotRoutine>("bots:routines:create", input),
    update: (input: import("../../main/services/scheduled-bot-routines").BotRoutineUpdateInput) =>
      invoke<import("../../main/services/scheduled-bot-routines").BotRoutine>("bots:routines:update", input),
    delete: (input: import("../../main/services/scheduled-bot-routines").BotRoutineDeleteInput) =>
      invoke<void>("bots:routines:delete", input),
    /** Start one run now (Run now on the "skipped while paused" notice). */
    runNow: (botId: string, routineId: string, expectedUpdatedAt?: number) =>
      invoke<{ runId: string }>("bots:routines:runNow", {
        botId,
        routineId,
        ...(expectedUpdatedAt === undefined ? {} : { expectedUpdatedAt }),
      }),
  },
  /** What a Bot remembers (USER.md and MEMORY.md), and the person's edits to it. */
  memory: {
    get: (botId: string) => invoke<import("../shared/bot-memory").BotMemoryView>("bots:memory:get", botId),
    /** A replace, remove or clear; a stale entry id answers `entry_not_found` with the fresh view. */
    edit: (input: import("../shared/bot-memory").BotMemoryEditInput) =>
      invoke<import("../shared/bot-memory").BotMemoryEditResult>("bots:memory:edit", input),
  },
  /** A Bot's rules: what it must ask about first or hand to the person. */
  rules: {
    get: (botId: string) => invoke<import("../shared/bot-rules").BotRulesView>("bots:rules:get", botId),
    /** One change against the view's revision; a refused change answers its reason with the fresh view. */
    update: (input: import("../shared/bot-rules").BotRulesUpdateInput) =>
      invoke<import("../shared/bot-rules").BotRulesUpdateResult>("bots:rules:update", input),
  },
  /** A Bot's own browser: its workspace for the `browser:*` channels, or null when the Bot is gone. */
  browser: {
    workspace: (botId: string) => invoke<{ workspaceId: string } | null>("bots:browser:workspace", botId),
  },
  /** Any write to a Bot's memory: the person's, the Bot's own, a review or a compaction flush. */
  onMemoryChanged: (handler: (event: import("../shared/bot-memory").BotMemoryChangedEvent) => void) =>
    onNotification<import("../shared/bot-memory").BotMemoryChangedEvent>("bots:memory:changed", handler),
  routineProposals: {
    /** Add routine or Not now on a Bot's proposal card; a repeated answer returns the settled status. */
    respond: (input: import("../shared/bot-routine-proposals").BotRoutineProposalRespondInput) =>
      invoke<import("../shared/bot-routine-proposals").BotRoutineProposalRespondResult>(
        "bots:routineProposals:respond",
        input,
      ),
  },
  /** Routines that run when something happens: a file change or the routine's link. */
  eventRoutines: {
    list: (botId: string) => invoke<import("../shared/bot-event-routines").BotEventRoutineView[]>("bots:eventRoutines:list", { botId }),
    create: (input: { botId: string; name: string; prompt: string; trigger: import("../shared/bot-routine-trigger").BotRoutineTrigger }) =>
      invoke<{ routine: import("../shared/bot-event-routines").BotEventRoutineView; link?: string | null; token?: string }>("bots:eventRoutines:create", input),
    update: (input: { botId: string; id: string; enabled?: boolean; name?: string; prompt?: string; trigger?: import("../shared/bot-routine-trigger").BotRoutineTrigger }) =>
      invoke<import("../shared/bot-event-routines").BotEventRoutineView>("bots:eventRoutines:update", input),
    remove: (input: { botId: string; id: string }) => invoke<{ removed: boolean }>("bots:eventRoutines:remove", input),
    rotateLink: (input: { botId: string; id: string }) =>
      invoke<{ link: string | null; token: string }>("bots:eventRoutines:rotateLink", input),
    /** Calls `listener` with the Bot's id when its routines change or a watch saves a check. */
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>("bots:eventRoutines:changed", (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  confirmedRetiredPendingBots: async (ids: string[]) => {
    const result = await invoke<unknown>("bots:pendingChanges:retired", ids);
    if (!Array.isArray(result) || result.some((id) => typeof id !== "string" || !ids.includes(id)) || new Set(result).size !== result.length) throw new Error("Invalid saved-change retirement proof.");
    return result as string[];
  },
  peers: {
    ...createBotPeerApi(invoke),
    onChanged: (listener: (botId: string) => void) => onNotification<{ botId?: unknown }>("bots:peers:changed", (payload) => {
      if (typeof payload?.botId === "string") listener(payload.botId);
    }),
  },
  routineModels: {
    directory: async (botId: string) => parseBotRoutineModelDirectory(await invoke<unknown>("bots:routineModels:directory", { botId })),
    resumeStatus: async (botId: string) => parseBotExecutionResumeStatus(await invoke<unknown>("bots:routineModels:resumeStatus", { botId })),
    read: async (botId: string, routineId: string) => parseBotRoutineModelSettings(await invoke<unknown>("bots:routineModels:read", { botId, routineId })),
    catalog: async (botId: string, routineId: string) => parseBotRoutineModelCatalog(await invoke<unknown>("bots:routineModels:catalog", { botId, routineId })),
    save: async (input: BotRoutineModelSave) => parseBotRoutineModelResult(await invoke<unknown>("bots:routineModels:save", input)),
    readRuns: async (botId: string, routineId: string) => parseBotRoutineModelRuns(await invoke<unknown>("bots:routineModels:runs", { botId, routineId })),
  },
  openWork: {
    snapshot: async (botId: string) => parseBotOpenWorkSnapshot(await invoke<unknown>(openWorkChannels.snapshot, { botId })),
    mutate: async (botId: string, mutation: BotOpenWorkMutation) => parseBotOpenWorkResult(await invoke<unknown>(openWorkChannels.mutate, { botId, mutation })),
    evidence: async (botId: string, id: string, kind: "source" | "result") => {
      const result = await invoke<unknown>(openWorkChannels.evidence, { botId, id, kind });
      return result === null ? null : parseBotOpenWorkEvidence(result);
    },
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>(openWorkChannels.changed, (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  connectorWatches: {
    list: (botId: string) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchList>>(watchChannels.list, { botId }),
    discoverSources: (botId: string) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchSourceList>>(watchChannels.discoverSources, { botId }),
    create: (input: ConnectorWatch.BotConnectorWatchCreateInput) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchView>>(watchChannels.create, input),
    update: (input: ConnectorWatch.BotConnectorWatchUpdateInput) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchView>>(watchChannels.update, input),
    setEnabled: (input: ConnectorWatch.BotConnectorWatchEnableInput) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchView>>(watchChannels.setEnabled, input),
    remove: (input: ConnectorWatch.BotConnectorWatchIdentityInput) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchRemoval>>(watchChannels.remove, input),
    testCheck: (input: ConnectorWatch.BotConnectorWatchTestInput) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchTestResult>>(watchChannels.testCheck, input),
    runNow: (input: ConnectorWatch.BotConnectorWatchIdentityInput) => invoke<ConnectorWatch.BotConnectorWatchReply<ConnectorWatch.BotConnectorWatchRunResult>>(watchChannels.runNow, input),
    onChanged: (listener: (botId: string) => void) =>
      onNotification<{ botId?: unknown }>(watchChannels.changed, (payload) => {
        if (typeof payload?.botId === "string") listener(payload.botId);
      }),
  },
  /** What a Bot learned: the page's overview, Undo, and lesson answers. */
  learning: {
    get: (botId: string) => invoke<import("../shared/bot-learning-overview").BotLearningOverview>("bots:learning:get", { botId }),
    undo: (input: { botId: string; changeId: string }) => invoke<{ ok: true } | { ok: false; code: string }>("bots:learning:undo", input),
    undoInChat: (input: { botId: string; target: { kind: "lesson"; lessonId: string } | { kind: "change"; changeId: string } }) =>
      invoke<{ ok: true } | { ok: false; code: string }>("bots:learning:undoInChat", input),
    respondLesson: (input: { botId: string; lessonId: string; decision: "keep" | "dismiss" }) =>
      invoke<{ status: "active" | "dismissed" }>("bots:lessons:respond", input),
    removeLesson: (input: { botId: string; lessonId: string }) => invoke<void>("bots:lessons:remove", input),
  },
  /** Skills a Bot proposed (or found in its folder) and the person's answer. */
  skillProposals: {
    respond: (input: { botId: string; proposalId: string; decision: "add" | "dismiss" }) =>
      invoke<{ status: "added" | "dismissed" }>("bots:skillProposals:respond", input),
  },
  /** Changes a Bot made to its own settings from chat, and the person's answer. */
  settingsChanges: {
    respond: (input: { botId: string; changeId: string; decision: import("../shared/bot-settings-changes").BotSettingsChangeDecision }) =>
      invoke<{ ok: true; status: import("../shared/bot-settings-changes").BotSettingsChangeStatus; message?: string } | { ok: false; message: string }>(
        "bots:settingsChanges:respond",
        input,
      ),
  },
  /** A Bot's health checks: the newest report, and Check now. */
  health: {
    report: (botId: string) =>
      invoke<import("../shared/bot-health").BotHealthReport | null>("bots:health:report", { botId }),
    check: (botId: string) =>
      invoke<import("../shared/bot-health").BotHealthReport>("bots:health:check", { botId }),
  },
  /** "Needs you" issues the host raised for a Bot, and the person's answers. */
  issues: {
    list: (input: { botId: string; open?: boolean }) =>
      invoke<import("../shared/bot-issues").BotIssue[]>("bots:issues:list", input),
    /** One of the card's actions; a settled issue answers `not_open`. */
    act: (input: { botId: string; issueId: string; action: import("../shared/bot-issues").BotIssueAction }) =>
      invoke<{ result: "done" | "not_open" }>("bots:issues:act", input),
  },
  getTelegramBinding: (id: string) =>
    invoke<import("../shared/bots").TelegramBotBindingView | null>("bots:getTelegramBinding", id),
  listTelegramTargets: () =>
    invoke<import("../shared/bots").TelegramBotTargetOption[]>("bots:listTelegramTargets"),
  bindTelegram: (input: { botId: string; profile: string; threadId?: number }) =>
    invoke<import("../shared/bots").TelegramBotBindingView>("bots:bindTelegram", input),
  unbindTelegram: (id: string) =>
    invoke<import("../shared/bots").TelegramBotBindingView>("bots:unbindTelegram", id),
};

export const subagentsApi = {
  get: async (chatId: string, runId: string): Promise<SubagentHistoryDetailWithTranscriptV1 | null> =>
    parseSubagentHistoryDetailWithTranscript(await invoke<unknown>("subagents:get", chatId, runId)) ?? null,
  manage: async (
    chatId: string,
    request: SubagentManagementRequestV2,
  ): Promise<SubagentManagementResultV2> => {
    const result = parseSubagentManagementResultV2(
      await invoke<unknown>("subagents:manage", chatId, request),
    );
    if (!result || result.action !== request.action) {
      throw new Error("Aiden returned an invalid subagent control response.");
    }
    return result;
  },
  status: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "status", runId }),
  wait: (chatId: string, runId: string, timeoutMs: number) =>
    subagentsApi.manage(chatId, {
      version: 2,
      action: "wait",
      runId,
      timeoutMs,
    }),
  stop: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "stop", runId }),
  retry: (chatId: string, runId: string) =>
    subagentsApi.manage(chatId, { version: 2, action: "retry", runId }),
  steer: (chatId: string, runId: string, instruction: string) =>
    subagentsApi.manage(chatId, {
      version: 2,
      action: "steer",
      runId,
      instruction,
    }),
};

// ── Streaming generation ──────────────────────────────────────────────
export type ChatStatusPhase = "model_loading" | "model_ready";

export type ToolPhase = "call" | "result" | "error" | "blocked";

export interface ApprovalPrompt {
  approvalId: string;
  toolCallId: string;
  toolName: string;
  summary: string;
  details?: ToolApprovalDetails;
  /** The exact command or file change, sent only to the desktop that owns the chat. */
  preview?: ToolApprovalPreview;
  /** A command in plain words (the model's description) and Aiden's own tags for it. */
  reading?: CommandReading;
  canAllow?: boolean;
  /** Allow scopes offered for this call; absent means allow once only. */
  scopes?: ToolApprovalScope[];
  /** In Ask, Auto would hand this call to the judge; only then may the card offer Auto. */
  autoWouldJudge?: true;
  source?: "remote";
}

export interface RemoteApprovalPrompt {
  approvalId: string;
  streamId: string;
  chatId: string;
  summary: string;
  toolCallId: string;
  toolName: string;
  expiresAt: string;
  canAllow: boolean;
  scopes?: ToolApprovalScope[];
  details?: ToolApprovalDetails;
  /** A command's plain words and Aiden's tags (the Mac's own view only). */
  reading?: CommandReading;
}

export interface GenerationHandle {
  streamId: string;
  started: Promise<GenerationStartResult>;
  cancel: (origin: "lifecycle" | "user_stop") => void;
}

/** Stop a same-document generation after its visible pane has released ownership. */
export function stopDetachedGeneration(streamId: string): Promise<boolean> {
  return invoke<boolean>("chat:cancel", streamId, "user_stop");
}

/**
 * Shared foreground admission for mid-flight input. Same Mac-owned boundary
 * as Remote `POST /streams/{id}/inputs`; the renderer document must own the
 * generation. Desktop Steer (composer and queued rows) uses it; desktop
 * follow-ups keep their local queue UX.
 */
export function admitChatRunInput(
  streamId: string,
  input: { mode: ChatRunInputMode; text: string; inputSource?: ChatInputSourceV1 },
): Promise<ChatRunInputAdmissionResult> {
  return invoke<ChatRunInputAdmissionResult>("chat:admitRunInput", streamId, input);
}

export type GenerationStartResult = { ok: true } | { ok: false; error: Error };

export interface StreamCallbacks {
  onDelta: (delta: string) => void;
  onReset?: () => void;
  onReasoningDelta?: (delta: string) => void;
  onDone: (
    fullContent: string,
    timeline?: GenerationTimeline,
    chat?: Chat,
    reasoning?: string,
  ) => void | Promise<void>;
  onError: (
    message: string,
    partialContent?: string,
    timeline?: GenerationTimeline,
    chat?: Chat,
    reasoning?: string,
  ) => void;
  onTimeline?: (timeline: GenerationTimeline) => void;
  onArtifactEvent?: (event: ChatArtifactEventV1) => void;
  onSubagents?: (snapshot: SubagentRunSnapshot) => void;
  /** One helper's conversation changed; fold with `foldLiveSubagentTranscript`. */
  onSubagentTranscript?: (update: SubagentTranscriptUpdateV1) => void;
  onTool?: (phase: ToolPhase, toolName: string) => void;
  onApproval?: (prompt: ApprovalPrompt) => void;
  onQuestionnaire?: (prompt: AskUserQuestionPromptV1) => void;
  onTodo?: (snapshot: TodoSnapshotViewV1) => void;
  onStatus?: (phase: ChatStatusPhase) => void;
  /** A failed model request waits before it is sent again. */
  onRetrying?: (retry: ModelCallRetryView) => void;
  /** The AGENTS.md files cut short or skipped for this response (empty: all fit). */
  onAgentsInstructionNotices?: (notices: AgentsInstructionNotice[]) => void;
  /** Hook `systemMessage` text, hook notices and a hook's stop reason; never model context. */
  onHookMessages?: (messages: string[]) => void;
  onContextPressure?: (pressure: ChatContextPressureV1 | null) => void;
}

export function createChatTurnId(): string {
  return `s-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/**
 * Starts a streaming generation. Subscribes to delta/done/error broadcasts
 * (filtered by a client-generated streamId) BEFORE kicking off the backend, so
 * no opening tokens are missed. Auto-unsubscribes on done/error.
 */
/** What main answers a request to start a generation (`chat:start`, or a goal round's start). */
interface GenerationStartReply {
  streamId: string;
  accepted: boolean;
  started: boolean;
  error?: string;
}

/**
 * Starts a goal round main offered this window (`token`), as this window's
 * own run, instead of answering a message the person sent.
 */
export function goalRoundStart(token: string): (streamId: string) => Promise<GenerationStartReply> {
  return (streamId) => invoke<GenerationStartReply>("chats:goal:startWindowRound", { token, streamId });
}

export function startGeneration(
  params: ChatStartParams,
  callbacks: StreamCallbacks,
  messageTurnId: string,
  /** Starts the run another way than `chat:start` (a goal round in this window). */
  start?: (streamId: string) => Promise<GenerationStartReply>,
): GenerationHandle {
  const streamId = messageTurnId;
  rememberOwnGenerationStream(streamId);
  const stream = subscribeGenerationStream(
    streamId,
    { chatId: params.chatId, workspaceId: params.workspaceId },
    callbacks,
  );
  const dispose = stream.dispose;

  const started: Promise<GenerationStartResult> = (
    start ? start(streamId) : invoke<GenerationStartReply>("chat:start", streamId, params, messageTurnId)
  ).then(
    (result) => {
      if (result.accepted) {
        if (result.error) {
          callbacks.onError(result.error);
          dispose();
        }
        return { ok: true as const };
      }
      // Main never took the turn, so nothing will ever arrive on this stream.
      fallbackDetachedLifecycleStream(streamId);
      dispose();
      return {
        ok: false as const,
        error: new Error("Generation was rejected before it accepted this message."),
      };
    },
    (error: unknown) => {
      const resolved = error instanceof Error ? error : new Error(String(error));
      if (fallbackDetachedLifecycleStream(streamId)) {
        dispose();
        return { ok: false as const, error: resolved };
      }
      callbacks.onError(resolved.message);
      dispose();
      return { ok: false as const, error: resolved };
    },
  );

  let lifecycleDetached = false;
  let userStopRequested = false;

  return {
    streamId,
    started,
    cancel: (origin) => {
      if (origin === "lifecycle") {
        if (lifecycleDetached) return;
        lifecycleDetached = true;
        rememberDetachedLifecycleStream(
          {
            streamId,
            chatId: params.chatId,
            workspaceId: params.workspaceId ?? "default",
          },
          stream.projection(),
        );
        dispose();
        // Renderer lifecycle only releases this document's subscriptions. The
        // main-owned operation continues and the shell reconciles its durable
        // terminal snapshot. Authority-changing main operations still cancel
        // and drain the generation explicitly.
      } else {
        if (userStopRequested) return;
        userStopRequested = true;
      }
      void invoke("chat:cancel", streamId, origin).catch((error: unknown) => {
        if (origin === "user_stop") {
          callbacks.onError(error instanceof Error ? error.message : String(error));
          dispose();
        }
      });
    },
  };
}

export {
  createGenerationStreamBuffer,
  type BufferedGenerationNotification,
  type GenerationStreamBuffer,
};

/** Claim a pending cross-window draft or live-stream handoff ticket from main. */
export function claimChatHandoff(
  input: ClaimHandoffRequest,
): Promise<ClaimedDesktopHandoff | null> {
  return invoke<ClaimedDesktopHandoff | null>("chat:claimHandoff", input);
}

export const quickChatApi = {
  toggle: (): Promise<boolean> => invoke<boolean>("quickChat:toggle"),
  hide: (): Promise<boolean> => invoke<boolean>("quickChat:hide"),
  setMode: (mode: QuickChatWindowMode): Promise<boolean> =>
    invoke<boolean>("quickChat:setMode", mode),
  suppressBlur: (durationMs?: number): Promise<boolean> =>
    invoke<boolean>("quickChat:suppressBlur", durationMs),
  expandToMain: (request: QuickChatExpandRequest): Promise<QuickChatExpandResult> =>
    invoke<QuickChatExpandResult>("quickChat:expandToMain", request),
  openSettings: (section: SettingsSection): Promise<boolean> =>
    invoke<boolean>("quickChat:openSettings", section),
};

/**
 * Attach this renderer document to an already-running generation whose
 * ownership was just transferred to it via `chat:claimHandoff`.
 */
export function attachGenerationStream(
  streamId: string,
  scope: { chatId: string; workspaceId?: string },
  initialProjection: Partial<GenerationStreamProjection>,
  callbacks: StreamCallbacks,
  bufferedNotifications?: readonly BufferedGenerationNotification[],
  onBeforeReplay?: (handle: GenerationHandle) => void,
): GenerationHandle {
  rememberOwnGenerationStream(streamId);
  const stream = subscribeGenerationStream(
    streamId,
    scope,
    callbacks,
    initialProjection,
  );
  const dispose = stream.dispose;
  let lifecycleDetached = false;
  let userStopRequested = false;

  const handle: GenerationHandle = {
    streamId,
    started: Promise.resolve({ ok: true as const }),
    cancel: (origin) => {
      if (origin === "lifecycle") {
        if (lifecycleDetached || stream.settled()) return;
        lifecycleDetached = true;
        rememberDetachedLifecycleStream(
          {
            streamId,
            chatId: scope.chatId,
            workspaceId: scope.workspaceId ?? "default",
          },
          stream.projection(),
        );
        dispose();
      } else {
        if (userStopRequested) return;
        userStopRequested = true;
      }
      void invoke("chat:cancel", streamId, origin).catch((error: unknown) => {
        if (origin === "user_stop") {
          callbacks.onError(error instanceof Error ? error.message : String(error));
          dispose();
        }
      });
    },
  };
  onBeforeReplay?.(handle);
  if (bufferedNotifications && bufferedNotifications.length > 0) {
    stream.replay(bufferedNotifications);
  }
  return handle;
}

/**
 * Detach a handed-off stream if the target pane unmounted or navigated away
 * while `claimChatHandoff` was in flight, so main does not keep sending events
 * to a detached pane.
 */
export function detachHandoffStream(
  streamId: string,
  scope: { chatId: string; workspaceId: string },
  projection: Partial<GenerationStreamProjection>,
): void {
  rememberOwnGenerationStream(streamId);
  rememberDetachedLifecycleStream(
    {
      streamId,
      chatId: scope.chatId,
      workspaceId: scope.workspaceId,
    },
    {
      content: projection.content ?? "",
      lastTextDeltaAt: projection.lastTextDeltaAt ?? null,
      reasoning: projection.reasoning ?? "",
      timeline: projection.timeline ?? null,
      artifacts: projection.artifacts ?? [],
      uiVisuals: projection.uiVisuals ?? [],
      subagents: projection.subagents ?? [],
    },
  );
  void invoke("chat:cancel", streamId, "lifecycle").catch(() => undefined);
}

// --- Text to Speech (Read aloud) ---

export interface TtsAudioReadResult {
  bytes: Uint8Array;
  mimeType: "audio/wav" | "audio/l16";
  sampleRate: number;
  channels: number;
  segmentBytes: number;
  nextOffset: number;
  complete: boolean;
}

export const ttsApi = {
  status: (chatId?: string) =>
    invoke<{
      settings: TtsSettings;
      settingsRevision: string;
      credentialReady: boolean;
      credentialSourceLabel: string;
      synthesisReady: boolean;
      latestSource: {
        source: TtsSourceRef | null;
        reason: string;
      };
      job: TtsJobSnapshot | null;
    }>("tts:status", chatId ? { chatId } : {}),
  getSettings: () =>
    invoke<{ settings: TtsSettings; settingsRevision: string }>("tts:settings:get"),
  updateSettings: (expectedRevision: string, patch: unknown) =>
    invoke<{ settings: TtsSettings; settingsRevision: string }>(
      "tts:settings:update",
      { expectedRevision, patch },
    ),
  setDedicatedCredential: (apiKey: string) =>
    invoke<{ ok: true }>("tts:credential:set", { apiKey }),
  clearDedicatedCredential: () => invoke<{ ok: true }>("tts:credential:clear"),
  starterVoices: () =>
    invoke<Array<{ providerVoiceId: string; name: string; kind: "prebuilt" }>>(
      "tts:voices:starter",
    ),
  listVoices: (pageToken?: string) =>
    invoke<{
      voices: Array<{ providerVoiceId: string; name: string; kind: "prebuilt" | "prompted" | "replicated" }>;
      nextPageToken: string | null;
    }>("tts:voices:list", pageToken ? { pageToken } : undefined),
  preview: () =>
    invoke<
      | { ok: true; snapshot: TtsJobSnapshot }
      | { ok: false; error: TtsSafeError }
    >("tts:preview"),
  start: (request: { requestId: string; source: TtsSourceRef; settingsRevision: string }) =>
    invoke<
      | { ok: true; snapshot: TtsJobSnapshot }
      | { ok: false; error: TtsSafeError }
    >("tts:start", request),
  readAudio: (jobId: string, segment: number, offset: number, maxBytes: number) =>
    invoke<TtsAudioReadResult | null>("tts:audio:read", {
      jobId,
      segment,
      offset,
      maxBytes,
    }),
  pause: () => invoke<TtsJobSnapshot | null>("tts:pause"),
  resume: () => invoke<TtsJobSnapshot | null>("tts:resume"),
  stop: () => invoke<{ ok: true }>("tts:stop"),
  clearCache: () => invoke<{ ok: true }>("tts:cache:clear"),
  onEvent: (handler: (event: TtsServiceEvent) => void) =>
    onNotification<TtsServiceEvent>("tts:event", handler),
};

/**
 * Result of `designCanvas:save`; mirrors main's `DesignCanvasSaveResult`.
 * `chatPages` and `namedFor` (page id to chat id) come only when the store
 * merged in its own chat pages: they are what was stored.
 */
export type DesignCanvasSaveResult =
  | { ok: true; revision: number; chatPages?: Record<string, string>; namedFor?: Record<string, string> }
  | { ok: false; reason: "conflict"; doc: DesignCanvas }
  | { ok: false; reason: "moved"; workspaceId: string }
  | { ok: false; reason: "invalid"; issues: string[] };

/** `designCanvas:updated`: a workspace's canvas changed, through `chatId`'s action. */
export type DesignCanvasUpdate = { workspaceId: string; chatId: string; revision: number; aidenTurn?: string; step?: string };

/** `designCanvas:focus`: Aiden shows a page or frames to one chat. `focusId` orders Aiden's page changes; `own` marks the person's own placement. */
export type DesignCanvasFocusRequest = { chatId: string; frameIds: string[]; pageId?: string; focusId?: number; own?: true };

/** `designCanvas:designSystem`'s reply (S41, S228). */
export type DesignSystemReply =
  | {
      status: string;
      appRoot: string;
      path?: string;
      hash?: string;
      tokens?: DesignMdTokenWire[];
      /** Phase 5b (S237), on `ok` only: at most 40 components of 20 properties (`kind` "unresolved" for a broken reference). */
      components?: { name: string; properties: { name: string; kind: string; value: string }[] }[];
      /** Phase 5b (S237), on `ok` only: the Overview and Do's and Don'ts prose, as plain text blocks. */
      prose?: { overview?: { type: "p" | "li"; text: string }[]; dosAndDonts?: { type: "p" | "li"; text: string }[] };
      /** Phase 6b (S397), on `ok` and lint-failure states: live confined component card links (`@*.canvas.tsx`). */
      componentRefs?: { file: string; exportName?: string; componentName?: string; status: "ok" | "missing" | "unreadable" }[];
      /** Phase 5b (S242), on `missing` only: where a draft would be written, from main. */
      target?: string;
      summary?: { errors: number; warnings: number; infos: number };
      sections?: string[];
      findings?: { severity: string; rule?: string; path?: string; message: string }[];
    }
  | { error: "unavailable" };

/** `designCanvas:designSystemChanged` (5b, S238): no content, only which app's DESIGN.md to read again. */
export type DesignSystemChanged = { workspaceId: string; appRoot: string; watchFailed?: true };

function parseDesignSystemChanged(payload: unknown): DesignSystemChanged | null {
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return null;
  const { workspaceId, appRoot, watchFailed } = payload as Record<string, unknown>;
  if (typeof workspaceId !== "string" || workspaceId.length === 0 || workspaceId.length > 512) return null;
  if (typeof appRoot !== "string" || appRoot.length === 0 || appRoot.length > 1024) return null;
  return watchFailed === true ? { workspaceId, appRoot, watchFailed: true } : { workspaceId, appRoot };
}

/** The workspace design canvas, through one of its chats. Available only while design mode's flag is on. */
export const designCanvasApi = {
  getDesignCanvas: (chatId: string) => invoke<DesignCanvas>("designCanvas:get", chatId),
  /**
   * The app's DESIGN.md, read only: its status, counts, sections, at most 50
   * findings and, when `ok`, its content hash, (at most 300) tokens, components
   * and guidance prose; when `missing`, the draft's target. The inspector, the
   * consistency check (Phase 5a, S228) and the Styles frame (5b, S237) read it. `unavailable`
   * unless live apps are enabled and this is an attended chat in a
   * workspace folder.
   */
  designSystem: (chatId: string, appRoot?: string) =>
    invoke<DesignSystemReply>("designCanvas:designSystem", appRoot === undefined ? { chatId } : { chatId, appRoot }),
  /** A page's file or an artifact's HTML, for the side panel's Code and Tweaks tabs. */
  designFrameSource: (chatId: string, frameId: string) =>
    invoke<{ text: string; truncated: boolean } | { error: "unavailable" | "missing" }>("designCanvas:source", chatId, frameId),
  /** Writes a plain text change into a page's file, where its old words are found once. */
  editDesignText: (chatId: string, frameId: string, changes: { before: string; after: string }[], stamp?: string) =>
    invoke<
      | { ok: true }
      | { ok: false; reason: "unavailable" | "missing" | "not-found" | "ambiguous" | "unchanged" | "too-long" | "changed" }
    >("designCanvas:editText", chatId, frameId, changes, stamp),
  /** Tweaks' Make default: writes the frame's values into the page's file. `kept` lists targets the frame keeps. */
  bakeDesignTweaks: (chatId: string, frameId: string, values: Record<string, string> | undefined) =>
    invoke<
      | { ok: true; written: Record<string, string>; previous: Record<string, string>; kept: string[]; undoId: string }
      | { ok: false; reason: "unavailable" | "missing" | "not-found" | "ambiguous" | "unchanged" | "too-long" | "changed" }
    >("designCanvas:bakeTweaks", chatId, frameId, values ?? null),
  /** Puts back the file as it was before the frame's last Make default, while nothing else changed it. */
  undoBakeDesignTweaks: (chatId: string, frameId: string, undoId: string) =>
    invoke<
      | { ok: true }
      | { ok: false; reason: "unavailable" | "missing" | "not-found" | "ambiguous" | "unchanged" | "too-long" | "changed" }
    >("designCanvas:undoBakeTweaks", chatId, frameId, undoId),
  /** Saves one frame as a PNG, a PDF or its original file, through the save dialog. `theme` draws a dark artifact. */
  exportDesignFrame: (chatId: string, frameId: string, format: "png" | "pdf" | "source", theme?: unknown) =>
    invoke<{ saved: true } | { canceled: true } | { error: "unavailable" | "missing" | "failed" | "app-not-running" | "live-off" }>(
      "designCanvas:export",
      chatId,
      frameId,
      format,
      theme,
    ),
  /**
   * Compare-and-swap: lands only if `baseRevision` is still the stored revision.
   * `undoneRoutes` names app routes (`appRouteKey`) the person's undo took off,
   * which are not remembered as removed. `workspaceId` is the workspace whose canvas this is; when the
   * chat has left it, the answer is `moved` and nothing is written.
   */
  saveDesignCanvas: (
    chatId: string,
    doc: DesignCanvas,
    baseRevision: number,
    options?: { undoneRoutes?: string[]; redoneRoutes?: string[]; undoneCards?: string[]; workspaceId?: string },
  ) =>
    options === undefined
      ? invoke<DesignCanvasSaveResult>("designCanvas:save", chatId, doc, baseRevision)
      : invoke<DesignCanvasSaveResult>("designCanvas:save", chatId, doc, baseRevision, options),
  /**
   * Tells main what this chat's canvas of `workspaceId` shows, so Aiden's tools
   * read the same page; `{ mounted: false }` when the canvas unmounts.
   * `focusId` is the newest Aiden page change the canvas has seen.
   */
  reportDesignCanvasView: (
    chatId: string,
    report: { workspaceId: string; view: DesignChatView; focusId: number; visible: boolean } | { mounted: false },
  ) => invoke<void>("designCanvas:view", chatId, report),
  /** The view main keeps for the chat (its page, that page's viewport and newest `focusId`), if any. */
  getDesignCanvasView: (chatId: string) =>
    invoke<{
      pageId: string;
      viewport: DesignViewport;
      focusId: number;
      viewports: Record<string, DesignViewport>;
    } | null>("designCanvas:view:get", chatId),
  /**
   * Send to canvas: puts one of the chat's HTML visuals on the page on screen,
   * placed for a canvas of `viewSize` when known. A visual already there on
   * another page shows that page and names it.
   */
  placeDesignArtifact: (chatId: string, mediaId: string, viewSize?: { w: number; h: number }) =>
    invoke<
      | { status: "placed"; frameId: string }
      | { status: "already"; frameId: string; page?: string }
      | { error: "missing" | "unsafe" | "full" }
    >("designCanvas:placeArtifact", chatId, mediaId, ...(viewSize ? [{ viewSize }] : [])),
  /** 3b (S87): the workspace's apps for Add ▸ Page from app…, and one app's routes (the first, unless named). */
  getDesignAppRoutes: (chatId: string, request: { appRoot?: string } = {}) =>
    invoke<
      | { apps: { appRoot: string; label: string }[]; appRoot: string; list: AppRouteList }
      | { error: "unavailable" | "no-app" }
    >("designCanvas:appRoutes", chatId, request),
  /**
   * 3b (S87): the person's Add of one app route, on `pageId` (the page on
   * screen) and placed for a canvas of `viewSize`. Main resolves the app; a
   * frame for it already on the page answers `already` and is focused.
   */
  placeDesignAppRoute: (
    chatId: string,
    request: { appRoot: string; route: string; pageId?: string; viewSize?: { w: number; h: number } },
  ) =>
    invoke<
      | { placed: string; pageId: string }
      | { already: string; pageId: string }
      | { error: "unavailable" | "bad-route" | "unknown-root" | "full" }
    >("designCanvas:placeAppRoute", chatId, request),
  /** 6a (S398): places one component card or all discovered cards in a `*.canvas.{tsx,jsx}` file. */
  placeComponents: (
    chatId: string,
    request: {
      appRoot: string;
      componentFile: string;
      exportName?: string;
      pageId?: string;
      viewSize?: { w: number; h: number };
      evenIfRemoved?: boolean;
    },
  ) =>
    invoke<
      | { placed: string[]; already: string[]; pageId: string; truncated?: boolean }
      | { error: "unavailable" | "no-app" | "bad-component" | "not-found" | "full" }
    >("designCanvas:placeComponents", chatId, request),
  /**
   * 5b (S235): Add ▸ Styles frame, for one of the workspace's apps, on
   * `pageId` (the page on screen). Main checks the app root against its own
   * snapshot; a Styles frame for it already on the page answers `already`.
   * Either way main shows and focuses the frame.
   */
  placeStyles: (chatId: string, request: { appRoot: string; pageId: string }) =>
    invoke<
      | { placed: string; pageId: string }
      | { already: string; pageId: string }
      | { error: "unavailable" | "unknown-root" | "full" }
    >("designCanvas:placeStyles", chatId, request),
  /**
   * 5b (S238): the app roots of the Styles frames mounted on the page on
   * screen, so main watches their DESIGN.md; `[]` when the canvas hides or
   * unmounts. `seq` grows with every list a window sends; main ignores one
   * that isn't newer than the last it took for the chat. `failed` names the
   * roots whose watch couldn't start.
   */
  stylesWatch: (chatId: string, request: { seq: number; appRoots: string[] }) =>
    invoke<{ failed: string[] } | { error: "unavailable" }>("designCanvas:stylesWatch", chatId, request),
  /**
   * 5b (S238): a watched DESIGN.md (or its `canvas.json` override) changed, or
   * its watch failed later (`watchFailed`). It carries no content: read again.
   * Malformed events are dropped.
   */
  onDesignSystemChanged: (listener: (event: DesignSystemChanged) => void) =>
    onNotification<unknown>("designCanvas:designSystemChanged", (payload) => {
      const event = parseDesignSystemChanged(payload);
      if (event) listener(event);
    }),
  /**
   * 3c (S93): the person's Add view at width: the app frame's page again, at a
   * device's size or a typed one, beside its variant set. Placed and focused by main.
   */
  addDesignAppView: (chatId: string, request: { frameId: string } & ({ device: AppDevice } | { width: number; height: number })) =>
    invoke<{ placed: string; pageId: string } | { error: "unavailable" | "not-found" | "locked" | "full" | "bad-size" }>(
      "designCanvas:addAppView",
      chatId,
      request,
    ),
  /**
   * `aidenTurn` names the reply that made the change, when Aiden made it;
   * `step` marks the person's own change made through main (Send to canvas).
   */
  onDesignCanvasUpdated: (handler: (update: DesignCanvasUpdate) => void) =>
    onNotification<DesignCanvasUpdate>("designCanvas:updated", handler),
  /**
   * 3c (S95): the person's Duplicate page as variant: copies the page's one
   * route file as name-vN and places it beside its set. `kept` names a
   * complete copy left on disk because the canvas couldn't be saved after it,
   * and `empty` an empty file left where a copy failed part-way: Aiden
   * removes nothing it wrote.
   */
  duplicateDesignAppPage: (chatId: string, request: { frameId: string }) =>
    invoke<
      | { placed: string; pageId: string; route: string; file: string }
      | { error: "unavailable" | "not-found" | "locked" | "full" | "io" | DesignAppPageRefusal; kept?: string; empty?: string }
    >("designCanvas:appPageVariant", chatId, request),
  /**
   * 3c (S96): Move page file to Trash: the page's one route file goes to the
   * Trash and every frame of its route leaves the canvas, as one undo step.
   */
  trashDesignAppPage: (chatId: string, request: { frameId: string }) =>
    invoke<
      | { trashed: string; route: string; removed: string[]; revision: number }
      | { error: "unavailable" | "not-found" | "locked" | "io" | DesignAppPageRefusal; restore?: "failed" }
    >("designCanvas:appPageTrash", chatId, request),
  /** 5c (S331, S355): main's Adopt plan for a direction frame; reads, never writes. */
  planDesignAppAdopt: (chatId: string, request: { frameId: string }) =>
    invoke<DesignAdoptPlanResult>("designCanvas:appAdoptPlan", chatId, request),
  /**
   * 5c (S247): Adopt a direction: the original route file gets its code in
   * place, every direction file of the set goes to the Trash and their frames
   * leave the canvas, as one undo step. `expect` is the plan the person read,
   * compared in order; a mismatch answers `changed` with the new plan.
   */
  adoptDesignAppDirection: (
    chatId: string,
    request: { frameId: string; workspaceId: string; expect: { original: string; trashed: string[] } },
  ) => invoke<DesignAdoptResult>("designCanvas:appAdopt", chatId, request),
  /** 3c (S97): what the page-file ledger did after an undo or redo, for every chat; show only your own. */
  onDesignPageFile: (handler: (outcome: DesignPageFileOutcome) => void) =>
    onNotification<DesignPageFileOutcome>("designCanvas:pageFile", handler),
  /** The chat's `aiden-design://<grant>/` host for framing its workspace files. */
  getDesignCanvasGrant: (chatId: string) =>
    invoke<{ grant: string } | { error: "unavailable" }>("designCanvas:grant", chatId),
  /**
   * Phase 4a (S120): a source a live frame's page reported, resolved by main to
   * a workspace-relative file, or null when it doesn't resolve.
   */
  designElementSource: (chatId: string, request: { frameId: string; path: string; line?: number; base?: "workspace" }) =>
    invoke<{ path: string; line?: number } | null | { error: "unavailable" }>("designCanvas:elementSource", chatId, request),
  /** Phase 4b (S162): a live app frame's page or load error for canvas_read, or null once it cleared. */
  reportAppFrameError: (chatId: string, report: AppFrameErrorReport) =>
    invoke<"ok" | { error: "unavailable" }>("designCanvas:appFrameError", chatId, report),
  /** Phase 4a (S127): counts Inspect, a chip or a comment from the inspector, after it happened. Never answers. */
  designPointUsed: (chatId: string, action: "inspect" | "ask" | "comment") =>
    invoke<void>("designCanvas:pointUsed", chatId, { action }),
  /** 5a (S227): a consistency check the person started completed with `count` off-scale values and drifts. Only its bucket is sent. */
  driftChecked: (chatId: string, count: number) =>
    invoke<void | { error: "unavailable" }>("designCanvas:driftChecked", chatId, { count }),
  /** A PNG of this window's own page inside `rect` (CSS pixels), at most 1024 px on a side. */
  captureDesignFrame: (rect: { x: number; y: number; width: number; height: number }) =>
    invoke<{ dataUrl: string } | { error: "unavailable" }>("designCanvas:capture", rect),
  /** 6c (S444): captures one off-live component card offscreen at its exact viewport and effective appearance scheme. */
  captureComponentSnapshot: (chatId: string, frameId: string) =>
    invoke<
      | {
          dataUrl: string;
          origin: string;
          viewport: { width: number; height: number };
          appScheme: "light" | "dark";
          frameDark: boolean;
          width: number;
          height: number;
          bytes: number;
        }
      | {
          error:
            | "live-off"
            | "app-not-running"
            | "too-large"
            | "superseded"
            | "canceled"
            | "timeout"
            | "failed"
            | "unavailable";
        }
    >("designCanvas:captureComponentSnapshot", chatId, frameId),
  /** 6c (S444, M4): sender-scoped cancellation of queued/in-flight offscreen component snapshots. */
  cancelComponentSnapshots: (chatId: string, frameIds?: readonly string[]) =>
    invoke<boolean>("designCanvas:cancelComponentSnapshots", chatId, frameIds),
  /** 4c (S194): copies this window's own page inside `rect` (CSS pixels) to the clipboard; the picture stays in main. */
  copyDesignImage: (rect: { x: number; y: number; width: number; height: number }) =>
    invoke<{ ok: true; width: number; height: number } | { error: "unavailable" }>("designCanvas:copyImage", rect),
  /** Replaces the workspace files whose changes reload this chat's frames (at most 50). */
  watchDesignFiles: (chatId: string, paths: string[]) =>
    invoke<void>("designCanvas:watch", chatId, paths),
  onDesignFilesChanged: (handler: (update: { chatId: string; paths: string[] }) => void) =>
    onNotification<{ chatId: string; paths: string[] }>("designCanvas:filesChanged", handler),
  /** Opens the file dialog in the chat's workspace folder. */
  pickDesignFile: (chatId: string, kind: "file" | "image") =>
    invoke<
      | { path: string }
      | { cancelled: true }
      | { error: "outside-workspace" | "unsupported" | "unavailable" }
    >("designCanvas:pickFile", chatId, kind),
  /** Aiden asked to enter design mode; this window shows the card. */
  onDesignModeConsent: (handler: (request: { requestId: string; chatId: string; reason: string }) => void) =>
    onNotification<{ requestId: string; chatId: string; reason: string }>("designCanvas:consent", handler),
  /** A card stopped waiting: answered, the reply stopped, or it timed out. */
  onDesignModeConsentClosed: (handler: (closed: { requestId: string }) => void) =>
    onNotification<{ requestId: string }>("designCanvas:consentClosed", handler),
  /** The person's answer. Enter turns design mode on in main before Aiden hears it. False when the card expired. */
  answerDesignModeConsent: (requestId: string, answer: "enter" | "decline") =>
    invoke<boolean>("designCanvas:consentAnswer", requestId, answer),
  /** Aiden asks the canvas to show a page and fit these frames (all when empty). */
  onDesignCanvasFocus: (handler: (request: DesignCanvasFocusRequest) => void) =>
    onNotification<DesignCanvasFocusRequest>("designCanvas:focus", handler),
  /** Aiden asks for a picture of the canvas; answer with `answerDesignCanvasSnapshot`. */
  onDesignCanvasSnapshot: (handler: (request: { requestId: string; chatId: string }) => void) =>
    onNotification<{ requestId: string; chatId: string }>("designCanvas:snapshot", handler),
  /** A PNG data URL of the canvas region, or null when it is not on screen. */
  answerDesignCanvasSnapshot: (requestId: string, dataUrl: string | null) =>
    invoke<boolean>("designCanvas:snapshotAnswer", requestId, dataUrl),
  /**
   * Before a live app frame's iframe exists (Phase 3a, D2): main records the
   * frame and a fresh one-use token, and answers the origin to frame. The
   * renderer never names a URL; an unknown answer reads as `unavailable`.
   */
  mountDesignAppFrame: (chatId: string, frameId: string, mountToken: string): Promise<DesignAppFrameMountResult> =>
    invoke<unknown>(DESIGN_APP_FRAME_MOUNT_CHANNEL, chatId, { frameId, mountToken }).then(parseDesignAppFrameMountResult),
  /** 4b (S152): a burst of saves under a running app's root, from main's watcher. Malformed events are dropped. */
  onDesignAppSaved: (handler: (event: DesignAppSaved) => void) =>
    onNotification<unknown>(DESIGN_APP_SAVED_CHANNEL, (payload) => {
      const event = parseDesignAppSaved(payload);
      if (event) handler(event);
    }),
  /** 4b (S312): a running app's save watch gave up for this run. Malformed events are dropped. */
  onDesignAppSaveWatchOff: (handler: (event: DesignAppSaveWatchOff) => void) =>
    onNotification<unknown>(DESIGN_APP_SAVE_WATCH_OFF_CHANNEL, (payload) => {
      const event = parseDesignAppSaveWatchOff(payload);
      if (event) handler(event);
    }),
  /** A live app frame's blocked count, refused navigation or suppressed dialog, from main. Malformed events are dropped. */
  onDesignAppFrame: (handler: (event: DesignAppFrameEvent) => void) =>
    onNotification<unknown>(DESIGN_APP_FRAME_CHANNEL, (payload) => {
      const event = parseDesignAppFrameEvent(payload);
      if (event) handler(event);
    }),
};

/** Design mode's live apps (Phase 2b): the dev servers Aiden runs for a chat's workspace. */
export const designAppApi = {
  /** Every known server for the chat's workspace, plus its target apps and candidates. */
  status: (chatId: string) => invoke<DesignAppsSnapshot>("designApp:status:get", chatId),
  /** 4b (S314, S325): the workspace's running apps whose save watch is off this run, with the run's `since`; anything malformed is left out. */
  saveWatchOff: (chatId: string, workspaceId: string): Promise<DesignAppSaveWatchOff[]> =>
    invoke<unknown>("designApp:saveWatchOff:get", chatId).then((value) =>
      Array.isArray(value)
        ? value
            .slice(0, 64)
            .map((item) => (item && typeof item === "object" && !Array.isArray(item) ? parseDesignAppSaveWatchOff({ ...item, workspaceId }) : null))
            .filter((item): item is DesignAppSaveWatchOff => item !== null)
        : [],
    ),
  /** Start the target app, or this app root. The run-app card comes to this window first. */
  start: (chatId: string, appRoot?: string) =>
    invoke<DesignAppStatus>("designApp:start", ...(appRoot === undefined ? [chatId] : [chatId, appRoot])),
  stop: (chatId: string, appRoot: string) => invoke<DesignAppStatus>("designApp:stop", chatId, appRoot),
  restart: (chatId: string, appRoot: string, options: { install?: boolean } = {}) =>
    invoke<DesignAppStatus>("designApp:restart", chatId, appRoot, options),
  /** Choose an app root (and its script) in a multi-app workspace; Allow saves it to `.aiden/canvas.json`. */
  choose: (chatId: string, appRoot: string, script?: string) =>
    invoke<DesignAppStatus>("designApp:choose", ...(script === undefined ? [chatId, appRoot] : [chatId, appRoot, script])),
  /** The server's own output from `after` in `run`, at most 64 KiB. Untrusted text. A stale run or cursor reads the latest run from its start. */
  logs: (chatId: string, appRoot: string, options: { after?: number; run?: string } = {}) =>
    invoke<DesignAppLogs>("designApp:logs", chatId, appRoot, options),
  /** 2c: the person's own running servers in the chat's workspace. Read only when asked. */
  running: (chatId: string) => invoke<DesignAppRunningScan>("designApp:running", chatId),
  /** 2c: connect to a row from `running`. Main checks the pick again before anything attaches. */
  connect: (chatId: string, pick: { port: number; pid: number }) =>
    invoke<DesignAppStatus>("designApp:connect", chatId, { port: pick.port, pid: pick.pid }),
  /** 2c: the right next step after a failure; main decides whether to reinstall or which script to run. */
  retry: (chatId: string, appRoot: string) => invoke<DesignAppStatus>("designApp:retry", chatId, appRoot),
  /** 3d: Add design app… for a workspace with no web app; its `/` goes on this page. The card comes to this window first. */
  scaffold: (chatId: string, pageId: string) => invoke<DesignAppScaffoldResult>("designApp:scaffold", chatId, { pageId }),
  /** The person's answer to a run-app card. False when the card no longer waits. */
  answerConsent: (requestId: string, answer: DesignAppConsentAnswer) =>
    invoke<boolean>("designApp:consentAnswer", requestId, answer),
  onStatus: (handler: (snapshot: DesignAppsSnapshot) => void) =>
    onNotification<DesignAppsSnapshot>("designApp:status", handler),
  onConsent: (handler: (request: DesignAppConsentRequest) => void) =>
    onNotification<DesignAppConsentRequest>("designApp:consent", handler),
  onConsentClosed: (handler: (closed: DesignAppConsentClosed) => void) =>
    onNotification<DesignAppConsentClosed>("designApp:consentClosed", handler),
  /** 6a (S393): component card board server status & lifecycle controls. */
  boardStatus: (chatId: string) => invoke<DesignBoardSnapshot>("designApp:boardStatus:get", chatId),
  boardStart: (chatId: string, appRoot?: string) =>
    invoke<DesignBoardStatus>("designApp:boardStart", ...(appRoot === undefined ? [chatId] : [chatId, appRoot])),
  boardStop: (chatId: string, appRoot: string) => invoke<DesignBoardStatus>("designApp:boardStop", chatId, appRoot),
  boardRestart: (chatId: string, appRoot: string) => invoke<DesignBoardStatus>("designApp:boardRestart", chatId, appRoot),
  boardRetry: (chatId: string, appRoot: string) => invoke<DesignBoardStatus>("designApp:boardRetry", chatId, appRoot),
  boardLogs: (chatId: string, appRoot: string, options: { after?: number } = {}) =>
    invoke<DesignAppLogs>("designApp:boardLogs", chatId, appRoot, options),
  components: (chatId: string, appRoot?: string) =>
    invoke<DesignComponentDiscovery>("designApp:components", ...(appRoot === undefined ? [chatId] : [chatId, appRoot])),
  onBoardStatus: (handler: (snapshot: DesignBoardSnapshot) => void) =>
    onNotification<DesignBoardSnapshot>("designApp:boardStatus", handler),
};

/**
 * A crashed app's last output lines for an error card or chip (Phase 4b,
 * S160, S188), over `designApp:logs` as it is: one read from the run's start,
 * and only when that didn't reach the end, one more of the last 16 KiB. The
 * lines are cleaned and redacted by `lastLogLines`.
 */
export async function readLastLogLines(chatId: string, appRoot: string): Promise<string[]> {
  const first = await designAppApi.logs(chatId, appRoot, { after: 0 });
  if (first.next >= first.end) return lastLogLines(first.text, { fromMiddle: first.truncated || first.from > 0 });
  const second = await designAppApi.logs(chatId, appRoot, {
    after: Math.max(0, first.end - DESIGN_APP_LOG_LINES.totalBytes),
    ...(first.run !== undefined ? { run: first.run } : {}),
  });
  return lastLogLines(second.text, { fromMiddle: second.truncated || second.from > 0 });
}
