import type { DesignCanvasFocusRequest } from "./ipc-design";
import type { AppBootstrapPayload, AppBootstrapRequest } from "../shared/app-bootstrap";
import { parseStartedChatViews, type StartedChatView } from "../shared/child-chats";
import type { ChatInputSourceV1 } from "../shared/chat-input-source";
import type {
  AttachToWorkspaceRequest,
  AttachToWorkspaceResult,
  InspectAttachFilesResult,
} from "../shared/chat-attach-workspace";
import type { ClaimedDesktopHandoff, ClaimHandoffRequest } from "../shared/chat-handoff";
import type {
  QuickChatExpandRequest,
  QuickChatExpandResult,
  QuickChatWindowMode,
} from "../shared/quick-chat";
import type { SettingsSection } from "../shared/settings-section";
import type { DesignAppConsentClosed, DesignAppConsentRequest } from "../shared/design-app";
import type {
  BufferedGenerationNotification,
  GenerationStreamBuffer,
  GenerationStreamProjection,
} from "./generation-stream";
import type { PeerOperationOutcome } from "../shared/peer-host";
import type { PeerProjectSource } from "../shared/peer-project-clone";
import type { InterruptedWaitV1 } from "../shared/interrupted-reply";
import type { ChatPendingAttention } from "../shared/chat-pending-attention";
import type { SubagentTranscriptUpdateV1 } from "../shared/subagent-transcript";
import type { CompactionEngine } from "../shared/compaction";
import type { WorkspaceFolderPresenceResult } from "../shared/workspace-folder-presence";
import { parseWindowControlsState, type WindowControlsState } from "../shared/window-chrome";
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
import type { AgentsInstructionNotice } from "../shared/agents-instructions-notice";
import type { ChatForkPosition } from "../shared/chat-copy-contract";
import type {
  ApprovalDecision,
  Attachment,
  Chat,
  ChatMeta,
  ChatMessage,
  ChatReadResponse,
  ChatTitleRenameResult,
  ChatStartParams,
  ChatTurnSettlement,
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
  ModelInfo,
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
  Workspace,
  WorkspaceFileDocument,
  WorkspaceFileIndex,
  WorkspaceFileWriteResult,
  WorkspacePermission,
} from "./types";
import type { OnboardingOutcome, OnboardingSnapshot } from "../shared/onboarding";
import type { SkillInvocationV1 } from "../shared/slash-commands";
import {
  type AskUserQuestionAnswerStatus,
  type AskUserQuestionPromptV1,
  type AskUserQuestionResponseV1,
} from "../shared/ask-user-question";
import type { GenerationTimeline } from "../shared/generation-timeline";
import type { CommandOutputSnapshot } from "../shared/command-output";
import type { ChatRunInputAdmissionResult, ChatRunInputMode } from "../shared/chat-run-input";
import type { ToolApprovalDetails } from "../shared/assistant";
import type { ToolApprovalScope } from "../shared/tool-approval-scope";
import type { ToolApprovalPreview } from "../shared/tool-approval-preview";
import type { CommandReading } from "../shared/command-reading";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import type { KeybindingMutation, KeybindingSnapshot } from "../shared/keybindings";
import {
  parseAppUpdateSnapshot,
  type AppUpdateCheckResult,
  type AppUpdateRestartResult,
  type AppUpdateSnapshot,
} from "../shared/app-update";
import {
  fallbackDetachedLifecycleStream,
  parseChatReadResponse,
  parseChatWindowReadResponse,
  rememberChatReadReconciliation,
  rememberDetachedLifecycleStream,
  rememberOwnGenerationStream,
} from "./chat-terminal-sync";
import type { AppCapabilities } from "./app-capabilities";
import { rememberAppendReconciliationFailure } from "./append-reconciliation";
import type { ChatArtifactEventV1 } from "../shared/chat-artifacts";
import type { ModelCallRetryView } from "../shared/model-call-retry";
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
import {
  parseGoalProposal,
  parseGoalView,
  type GoalProposalView,
  type GoalView,
} from "../shared/goal";
import type { BackgroundJobOutput } from "../shared/background-jobs";
import {
  parseChatContextPressure,
  parseChatContextPressureNotification,
  type ChatContextPressureV1,
} from "../shared/context-pressure";
import type { PeerRepositoryIdentity, PeerRunSubscription } from "../shared/peer-host";
import type { ChatTriagePatch, ChatTriageResult } from "../shared/chat-triage";
import type { LocalRunCursor, LocalRunFrameMessage } from "../shared/local-run-frames";
import type {
  WorkspaceArtifactsChangedEvent,
  WorkspaceArtifactImportPreview,
  WorkspaceArtifactV1,
  WorkspaceArtifactRevisionSummary,
  WorkspaceArtifactSourceResultV1,
  WorkspaceArtifactView,
} from "../shared/workspace-artifacts";
import { invoke, onNotification } from "./ipc-bridge";

export { invoke, onNotification } from "./ipc-bridge";
export {
  dictationApi,
  dictationHistoryApi,
  localVoiceApi,
  settingsApi,
  voiceApi,
  type ModelDownloadProgress,
} from "./ipc-voice";
export type { BotAccessState } from "./ipc-bots";
export type { BotSpendingLimitChoice } from "./ipc-settings";
export type { SubagentWorktreeDiffResult } from "./ipc-subagents";
export type { TtsAudioReadResult } from "./ipc-tts";
export type {
  DesignAdoptPlan,
  DesignAdoptPlanResult,
  DesignAdoptRefusal,
  DesignAdoptRefusalAt,
  DesignAdoptResult,
  DesignAppPageRefusal,
  DesignCanvasFocusRequest,
  DesignCanvasSaveResult,
  DesignCanvasUpdate,
  DesignPageFileOutcome,
  DesignSystemChanged,
  DesignSystemReply,
} from "./ipc-design";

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

export const appApi = {
  bootstrap: (request: AppBootstrapRequest) =>
    invoke<AppBootstrapPayload>("app:bootstrap", request),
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
    invoke<{ connectorKeySharing: boolean }>(
      "providers:setConnectorKeySharing",
      providerId,
      allowed,
    ),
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
  peerClonePreview: (workspaceId: string) =>
    invoke<PeerProjectSource>("workspaces:peerClonePreview", workspaceId),
  peerClone: (input: {
    cloneId: string;
    hostId: string;
    workspaceId: string;
    selection: string;
    files: string[];
  }) => invoke<PeerOperationOutcome>("workspaces:peerClone", input),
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
  /**
   * Point a workspace whose folder is missing at another folder, chosen in the
   * system folder picker. Null when the picker was cancelled.
   */
  changeMissingFolder: (workspaceId: string) =>
    invoke<Workspace | null>("workspaces:changeMissingFolder", workspaceId),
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
  popupMenu: (
    id: string,
    point: { x: number; y: number },
    items: import("../shared/browser").BrowserMenuItem[],
  ) =>
    invoke<import("../shared/browser").BrowserMenuChoice | null>(
      "browser:popup-menu",
      id,
      point,
      items,
    ),
  dismissMenu: (id: string) => invoke<void>("browser:dismiss-menu", id),
  getState: (workspaceId: string) =>
    invoke<import("../shared/browser").BrowserState>("browser:get-state", workspaceId),
  command: (
    workspaceId: string,
    command: import("../shared/browser").BrowserCommand,
    presentationChatId?: string | null,
  ) =>
    invoke<import("../shared/browser").BrowserCommandResult>(
      "browser:command",
      workspaceId,
      command,
      ...(presentationChatId ? [presentationChatId] : []),
    ),
  onEvent: (callback: (event: import("../shared/browser").BrowserEvent) => void) =>
    onNotification<import("../shared/browser").BrowserEvent>("browser:event", callback),
  linkPreference: () =>
    invoke<import("../shared/browser").BrowserLinkOpening>("browser:link-preference"),
  setLinkPreference: (value: import("../shared/browser").BrowserLinkOpening) =>
    invoke<import("../shared/browser").BrowserLinkOpening>("browser:set-link-preference", value),
  openExternal: (url: string) => invoke<void>("browser:open-external", url),
  openFileExternal: (workspaceId: string, path: string) =>
    invoke<void>("browser:open-file-external", workspaceId, path),
  /** A video the agent recorded, by the id its chat step names; null once it is gone. */
  recording: (recordingId: string) =>
    invoke<{ mimeType: string; data: Uint8Array } | null>("browser:recording", recordingId),
  revealRecording: (recordingId: string) => invoke<void>("browser:reveal-recording", recordingId),
};

export const terminalApi = {
  create: (workspaceId: string) => invoke<TerminalSession>("terminal:create", workspaceId),
  list: (workspaceId: string) => invoke<TerminalSession[]>("terminal:list", workspaceId),
  attach: (workspaceId: string, sessionId: string) =>
    invoke<{ session: TerminalSession; snapshot: TerminalSnapshot }>(
      "terminal:attach",
      workspaceId,
      sessionId,
    ),
  detach: (sessionId: string) => invoke<void>("terminal:detach", sessionId),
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
  turnCheckpoints: (workspaceId: string, chatId: string) =>
    invoke<import("./types").GitTurnCheckpointsResult>("git:turnCheckpoints", workspaceId, chatId),
  turnDiff: (workspaceId: string, input: import("./types").GitTurnDiffInput) =>
    invoke<import("./types").GitTurnDiffResult>("git:turnDiff", workspaceId, input),
  rollbackTurn: (workspaceId: string, input: import("./types").GitTurnRollbackInput) =>
    invoke<import("./types").GitTurnRollbackResult>("git:rollbackTurn", workspaceId, input),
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
};

// ── Chat ↔ pull requests ──────────────────────────────────────────────
// A chat durably links many PRs; the relationship is keyed by the canonical
// (host, repository, number) — never by the workspace's current branch.
export const pullRequestsApi = {
  list: (chatId: string) => invoke<ChatPullRequestListResult>("pullRequests:list", chatId),
  current: (chatId: string) =>
    invoke<{
      pullRequest: ChatPullRequestView | undefined;
      reason: string;
      message?: string;
      rateLimitedUntil?: number;
    }>("pullRequests:current", chatId),
  /** Cache-only: each listed chat's best linked PR and dismissed refs, for sidebar rows. */
  sidebar: (chatIds: readonly string[]) =>
    invoke<Record<string, ChatSidebarPullRequests>>("pullRequests:sidebar", chatIds),
  candidates: (chatId: string, workspaceId?: string) =>
    invoke<ChatPullRequestCandidatesResult>("pullRequests:candidates", chatId, workspaceId),
  link: (chatId: string, input: { url: string }) =>
    invoke<ChatPullRequestLinkResult>("pullRequests:link", chatId, input),
  linkRef: (chatId: string, ref: ChatPullRequestRef, source?: "manual" | "branch-discovered") =>
    invoke<ChatPullRequestLinkResult>("pullRequests:linkRef", chatId, {
      ...ref,
      source,
    }),
  unlink: (chatId: string, ref: ChatPullRequestRef) =>
    invoke<{ ok: boolean }>("pullRequests:unlink", chatId, ref),
  refresh: (chatId: string, ref?: ChatPullRequestRef) =>
    invoke<ChatPullRequestListResult>("pullRequests:refresh", chatId, ref),
  detectAfterPush: (
    chatId: string,
    input: {
      workspaceId: string;
      headBranch: string;
      expectedHeadSha?: string;
      repository?: string;
    },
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
  list: (workspaceId: string) =>
    invoke<WorkspaceArtifactView[]>("workspaces:artifacts:list", workspaceId),
  rename: (workspaceId: string, artifactId: string, title: string) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:rename", workspaceId, artifactId, title),
  delete: (workspaceId: string, artifactId: string) =>
    invoke<{ removed: boolean }>("workspaces:artifacts:delete", workspaceId, artifactId),
  /** `revision` is the one the person was looking at; state from a page since replaced is dropped. */
  saveState: (
    workspaceId: string,
    artifactId: string,
    revision: number,
    state: Record<string, unknown>,
  ) => invoke<void>("workspaces:artifacts:saveState", workspaceId, artifactId, revision, state),
  approve: (workspaceId: string, artifactId: string, digest: string) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:approve", workspaceId, artifactId, digest),
  /** Re-reads the page's sources in the workspace folder; every window gets a "refreshed" change. */
  refresh: (workspaceId: string, artifactId: string) =>
    invoke<Record<string, WorkspaceArtifactSourceResultV1>>(
      "workspaces:artifacts:refresh",
      workspaceId,
      artifactId,
    ),
  /** Runs one of the page's buttons; main fills in the saved command. */
  run: (workspaceId: string, artifactId: string, action: string, args: unknown[], digest: string) =>
    invoke<{ ok: boolean; output: string }>(
      "workspaces:artifacts:run",
      workspaceId,
      artifactId,
      action,
      args,
      digest,
    ),
  /** The page's kept earlier versions, newest first. */
  history: (workspaceId: string, artifactId: string) =>
    invoke<WorkspaceArtifactRevisionSummary[]>(
      "workspaces:artifacts:history",
      workspaceId,
      artifactId,
    ),
  /** Brings back an earlier version; commands that differ from the approved ones need allowing again. */
  restore: (workspaceId: string, artifactId: string, revision: number) =>
    invoke<WorkspaceArtifactV1>("workspaces:artifacts:restore", workspaceId, artifactId, revision),
  /** Saves the page as a file the person picks; main reads the page and leaves out approval, ids and data. */
  exportPage: (workspaceId: string, artifactId: string) =>
    invoke<{ status: "saved" | "cancelled" }>(
      "workspaces:artifacts:export",
      workspaceId,
      artifactId,
    ),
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

export function unwrapChatWindowReadResponse(raw: unknown, id: string): Chat | null {
  const response = parseChatWindowReadResponse(raw, id);
  if (!response) throw new Error("The chat window response was invalid.");
  if (response.reconciliation) {
    rememberChatReadReconciliation(response.reconciliation, id);
  }
  return response.chat
    ? {
        ...response.chat,
        imageArtifactRecoveryPending: response.imageArtifactRecoveryPending,
        imageArtifactRecoveryUnavailable: response.imageArtifactRecoveryUnavailable,
        windowHasOlder: response.hasOlder,
        windowHasNewer: response.hasNewer,
        totalMessageCount: response.totalMessageCount,
        windowStartIndex: response.windowStartIndex,
        windowRevision: response.revision,
        windowCursorFound: response.cursorFound ?? true,
      }
    : null;
}

export function unwrapChatReadResponse(raw: unknown, id: string) {
  const response = parseChatReadResponse(raw as ChatReadResponse, id);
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
  get: async (id: string) =>
    unwrapChatReadResponse(await invoke<ChatReadResponse>("chats:get", id), id),
  getWindow: async (id: string, request?: import("./types").ChatWindowRequest) =>
    unwrapChatWindowReadResponse(
      await invoke<import("./types").ChatWindowReadResponse>("chats:getWindow", id, request),
      id,
    ),
  search: (id: string, query: string, options?: { limit?: number }) =>
    invoke<import("./types").ChatSearchResponse>("chats:search", id, query, options),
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
    if (!value || value.chatId !== chatId)
      throw new Error("The follow-through response was invalid.");
    return value;
  },
  backgroundJobOutput: (chatId: string, jobId: string) =>
    invoke<BackgroundJobOutput>("chats:followThroughJobOutput", {
      chatId,
      jobId,
    }),
  stopBackgroundJob: (chatId: string, jobId: string) =>
    invoke<void>("chats:followThroughStopJob", { chatId, jobId }),
  followPullRequest: (chatId: string) =>
    invoke<void>("chats:followThroughFollowPullRequest", { chatId }),
  stopFollowingPullRequest: (
    chatId: string,
    ref: { host: string; repository: string; number: number },
  ) => invoke<void>("chats:followThroughStopFollow", { chatId, ...ref }),
  /** Read this chat's followed pull requests soon, or every chat's when `chatId` is omitted. */
  nudgeFollowedPullRequests: (chatId?: string) =>
    invoke<void>("chats:followThroughNudgePullRequests", chatId === undefined ? {} : { chatId }),
  cancelCheckBack: (chatId: string, id: string) =>
    invoke<void>("chats:followThroughCancelCheckBack", { chatId, id }),
  // Keep-going goals: one per chat; `chats:goal-changed` carries every change.
  goal: async (chatId: string): Promise<GoalView | null> => {
    const value = await invoke<unknown>("chats:goal:get", chatId);
    if (value === null) return null;
    const goal = parseGoalView(value);
    if (!goal || goal.chatId !== chatId) throw new Error("The goal response was invalid.");
    return goal;
  },
  /** Sets the chat's goal (replacing any earlier one); send the objective as the next message after it. */
  setGoal: async (
    chatId: string,
    objective: string,
    source: "slash" | "menu" | "proposal",
  ): Promise<GoalView> => {
    const goal = parseGoalView(
      await invoke<unknown>("chats:goal:set", { chatId, objective, source }),
    );
    if (!goal) throw new Error("The goal response was invalid.");
    return goal;
  },
  /** `/until <command>`: a goal that is done when the command exits 0, checked after each answer, 5 checks at most. */
  setGoalCheck: async (chatId: string, command: string): Promise<GoalView> => {
    const goal = parseGoalView(
      await invoke<unknown>("chats:goal:set", {
        chatId,
        source: "until",
        check: command,
      }),
    );
    if (!goal) throw new Error("The goal response was invalid.");
    return goal;
  },
  pauseGoal: async (chatId: string): Promise<GoalView | null> =>
    parseGoalView(await invoke<unknown>("chats:goal:pause", { chatId })),
  /** Resume, or Keep going: round 1 again, and a round starts now if the chat is idle. */
  resumeGoal: async (chatId: string): Promise<GoalView | null> =>
    parseGoalView(await invoke<unknown>("chats:goal:resume", { chatId })),
  clearGoal: (chatId: string) => invoke<void>("chats:goal:clear", { chatId }),
  onGoalChanged: (handler: (chatId: string, goal: GoalView | null) => void) =>
    onNotification<unknown>("chats:goal-changed", (payload) => {
      const update =
        payload && typeof payload === "object"
          ? (payload as { chatId?: unknown; goal?: unknown })
          : {};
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
    if (!proposal || proposal.chatId !== chatId)
      throw new Error("The goal suggestion response was invalid.");
    return proposal;
  },
  /** Not now: the suggestion goes. */
  dismissGoalProposal: (chatId: string) => invoke<void>("chats:goal:dismissProposal", { chatId }),
  onGoalProposalChanged: (handler: (chatId: string, proposal: GoalProposalView | null) => void) =>
    onNotification<unknown>("chats:goal-proposal-changed", (payload) => {
      const update =
        payload && typeof payload === "object"
          ? (payload as { chatId?: unknown; proposal?: unknown })
          : {};
      if (typeof update.chatId !== "string" || !update.chatId) return;
      const proposal = update.proposal === null ? null : parseGoalProposal(update.proposal);
      if (update.proposal !== null && !proposal) return;
      handler(update.chatId, proposal);
    }),
  /** This window's pane shows `chatId` (or no chat), with or without focus: where a due goal round can start. */
  reportGoalView: (chatId: string | null, focused: boolean) =>
    invoke<void>("chats:goal:view", { chatId, focused }),
  /** A goal round main offered this window is due: start it here, or decline it so it runs without the window. */
  onGoalWindowRound: (handler: (request: { chatId: string; token: string }) => void) =>
    onNotification<unknown>("chats:goal-window-round", (payload) => {
      const request =
        payload && typeof payload === "object"
          ? (payload as { chatId?: unknown; token?: unknown })
          : {};
      if (
        typeof request.chatId !== "string" ||
        !request.chatId ||
        typeof request.token !== "string" ||
        !request.token
      )
        return;
      handler({ chatId: request.chatId, token: request.token });
    }),
  declineGoalWindowRound: (token: string) =>
    invoke<void>("chats:goal:declineWindowRound", { token }),
  // Chats a lead chat started (Phase 5).
  startedChats: async (leadChatId: string): Promise<StartedChatView[]> =>
    parseStartedChatViews(await invoke<unknown>("chats:childChats", leadChatId)),
  stopStartedChat: (leadChatId: string, chatId: string) =>
    invoke<unknown>("chats:childChatsStop", { leadChatId, chatId }),
  stopAllStartedChats: (leadChatId: string) =>
    invoke<void>("chats:childChatsStopAll", { leadChatId }),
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
  }) =>
    invokeChatMutation<FirstMessageWorktreeResult<Chat, Workspace>>(
      "chats:createWithFirstMessage",
      input,
    ),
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
  setDesignMode: (
    id: string,
    enabled: boolean,
    source?: "toggle" | "shortcut" | "slash" | "card",
  ) => invoke<Chat | null>("chats:setDesignMode", id, enabled, source),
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
    invokeChatMutation<Chat>("chats:copyVisibleHistory", {
      chatId,
      continueInWorkspaceId: workspaceId,
    }),
  retryForkSummary: (chatId: string) => invoke<Chat>("chats:retryForkSummary", { chatId }),
  cancelForkSummary: (chatId: string) => invoke<boolean>("chats:cancelForkSummary", { chatId }),
  skipForkSummary: (chatId: string) => invoke<Chat>("chats:skipForkSummary", { chatId }),
  export: (chatId: string) => invoke<{ status: "saved" | "cancelled" }>("chats:export", { chatId }),
  /** Save a stored chat image to Downloads under a new name; returns the saved path. */
  saveImageToDownloads: (chatId: string, attachmentId: string) =>
    invoke<{ path: string }>("chats:saveImageToDownloads", {
      chatId,
      attachmentId,
    }),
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
  promoteEphemeral: (id: string) => invoke<Chat>("chats:promoteEphemeral", id),
  /** Inspect scratch files inside a No workspace or temporary chat's private folder. */
  inspectAttachFiles: (id: string) =>
    invoke<InspectAttachFilesResult>("chats:inspectAttachFiles", id),
  /**
   * Move a chat in place to another workspace, or (`toNoWorkspace`) to a fresh
   * No workspace folder. A No workspace or temporary chat attaching to a
   * project can carry its scratch files with `fileAction`.
   */
  attachToWorkspace: (input: AttachToWorkspaceRequest) =>
    invoke<AttachToWorkspaceResult<Chat>>("chats:attachToWorkspace", input),
  /** Clear the post-restart "continue Computer Use" callout without resuming. */
  dismissComputerUseContinue: (chatId: string) =>
    invoke<Chat>("chats:dismissComputerUseContinue", chatId),
  remove: (id: string) => invoke<void>("chats:remove", id),
  abandonTurn: (id: string, turnId: string) => invoke<boolean>("chats:abandonTurn", id, turnId),
  /** Whether the chat's last reply was cut short by a quit or crash and can be resumed. */
  replyInterrupted: (id: string) => invoke<boolean>("chats:replyInterrupted", id),
  /** The questions and approvals the interrupted reply was waiting on, questions first. */
  interruptedWaits: (id: string) => invoke<InterruptedWaitV1[]>("chats:interruptedWaits", id),
  dismissInterruptedWait: (id: string, waitId: string) =>
    invoke<void>("chats:dismissInterruptedWait", id, waitId),
  /** What each listed local chat is waiting on, for the Inbox; unknown chats and idle ones are left out. */
  pendingAttention: (ids: readonly string[]) =>
    invoke<ChatPendingAttention[]>("chats:pendingAttention", [...ids]),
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
    invoke<{ title: string; src: string; height?: number } | undefined>(
      "chats:htmlArtifactSrcdoc",
      {
        chatId,
        mediaId,
        theme,
      },
    ),
  /** Keep a chat visual's settled height, so it reopens at that size. */
  rememberHtmlArtifactHeight: (chatId: string, mediaId: string, height: number) =>
    invoke<boolean>("chats:rememberHtmlArtifactHeight", {
      chatId,
      mediaId,
      height,
    }),
  /** Remember a native visual's local state (tabs, filters, sliders) on its message. */
  updateUiVisualState: (
    chatId: string,
    messageId: string,
    visualId: string,
    state: Record<string, unknown>,
  ) =>
    invoke<boolean>("chats:updateUiVisualState", {
      chatId,
      messageId,
      visualId,
      state,
    }),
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
  takeBackUserMessage: (id: string, messageId: string) =>
    invokeChatMutation<Chat | null>("chats:takeBackUserMessage", id, messageId),
  approve: (
    approvalId: string,
    decision: ApprovalDecision,
    options?: { formFillExcludedOrders?: number[]; scope?: ToolApprovalScope },
  ) => invoke<void>("chat:approve", approvalId, decision, options),
  answerQuestionnaire: (promptId: string, response: AskUserQuestionResponseV1) =>
    invoke<{ status: AskUserQuestionAnswerStatus } | undefined>(
      "chat:answerQuestionnaire",
      promptId,
      response,
    ),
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

export interface GenerationCancelOptions {
  takeBackOnEmpty?: boolean;
}

export interface GenerationHandle {
  streamId: string;
  started: Promise<GenerationStartResult>;
  cancel: (origin: "lifecycle" | "user_stop", options?: GenerationCancelOptions) => void;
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
  input: {
    mode: ChatRunInputMode;
    text: string;
    inputSource?: ChatInputSourceV1;
  },
): Promise<ChatRunInputAdmissionResult> {
  return invoke<ChatRunInputAdmissionResult>("chat:admitRunInput", streamId, input);
}

export type GenerationStartResult = { ok: true } | { ok: false; error: Error };

export interface StreamDoneMeta {
  cancelled?: boolean;
  cancellationOrigin?: import("../shared/generation-timeline").GenerationCancellationOrigin;
  emptyOutput?: boolean;
}

export interface StreamCallbacks {
  onDelta: (delta: string) => void;
  onReset?: () => void;
  onReasoningDelta?: (delta: string) => void;
  onDone: (
    fullContent: string,
    timeline?: GenerationTimeline,
    chat?: Chat,
    reasoning?: string,
    settlement?: ChatTurnSettlement,
    meta?: StreamDoneMeta,
  ) => void | Promise<void>;
  onError: (
    message: string,
    partialContent?: string,
    timeline?: GenerationTimeline,
    chat?: Chat,
    reasoning?: string,
    settlement?: ChatTurnSettlement,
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
  return (streamId) =>
    invoke<GenerationStartReply>("chats:goal:startWindowRound", {
      token,
      streamId,
    });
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
    start
      ? start(streamId)
      : invoke<GenerationStartReply>("chat:start", streamId, params, messageTurnId)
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
    cancel: (origin, options) => {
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
      const cancelPromise =
        origin === "user_stop" && options?.takeBackOnEmpty === true
          ? invoke("chat:cancel", streamId, origin, { takeBackOnEmpty: true })
          : invoke("chat:cancel", streamId, origin);
      void cancelPromise.catch((error: unknown) => {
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

/** Subscribe one renderer panel to live command output for one `run_command` step. */
export function subscribeCommandOutput(
  streamId: string,
  toolCallId: string,
  subscriptionId: string,
): Promise<CommandOutputSnapshot> {
  return invoke<CommandOutputSnapshot>(
    "chat:command-output:subscribe",
    streamId,
    toolCallId,
    subscriptionId,
  );
}

/** Unsubscribe one renderer panel from live command output for one `run_command` step. */
export function unsubscribeCommandOutput(
  streamId: string,
  toolCallId: string,
  subscriptionId: string,
): Promise<boolean> {
  return invoke<boolean>("chat:command-output:unsubscribe", streamId, toolCallId, subscriptionId);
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
  const stream = subscribeGenerationStream(streamId, scope, callbacks, initialProjection);
  const dispose = stream.dispose;
  let lifecycleDetached = false;
  let userStopRequested = false;

  const handle: GenerationHandle = {
    streamId,
    started: Promise.resolve({ ok: true as const }),
    cancel: (origin, options) => {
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
      const cancelPromise =
        origin === "user_stop" && options?.takeBackOnEmpty === true
          ? invoke("chat:cancel", streamId, origin, { takeBackOnEmpty: true })
          : invoke("chat:cancel", streamId, origin);
      void cancelPromise.catch((error: unknown) => {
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

/** The workspace design canvas, through one of its chats. Available only while design mode's flag is on. */
export function placeDesignArtifact(
  chatId: string,
  mediaId: string,
  viewSize?: { w: number; h: number },
) {
  return invoke<
    | { status: "placed"; frameId: string }
    | { status: "already"; frameId: string; page?: string }
    | { error: "missing" | "unsafe" | "full" }
  >("designCanvas:placeArtifact", chatId, mediaId, ...(viewSize ? [{ viewSize }] : []));
}

export function onDesignModeConsent(
  handler: (request: { requestId: string; chatId: string; reason: string }) => void,
) {
  return onNotification<{ requestId: string; chatId: string; reason: string }>(
    "designCanvas:consent",
    handler,
  );
}

export function onDesignModeConsentClosed(handler: (closed: { requestId: string }) => void) {
  return onNotification<{ requestId: string }>("designCanvas:consentClosed", handler);
}

export function answerDesignModeConsent(requestId: string, answer: "enter" | "decline") {
  return invoke<boolean>("designCanvas:consentAnswer", requestId, answer);
}

export function onDesignCanvasFocus(handler: (request: DesignCanvasFocusRequest) => void) {
  return onNotification<DesignCanvasFocusRequest>("designCanvas:focus", handler);
}

export function onDesignAppConsent(handler: (request: DesignAppConsentRequest) => void) {
  return onNotification<DesignAppConsentRequest>("designApp:consent", handler);
}

export function onDesignAppConsentClosed(handler: (closed: DesignAppConsentClosed) => void) {
  return onNotification<DesignAppConsentClosed>("designApp:consentClosed", handler);
}
