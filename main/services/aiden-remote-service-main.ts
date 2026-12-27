import { analyticsWorkspaceKind } from "./analytics/analytics-ids.js";
import { filterRemoteVisibleWorkspaces } from "./visible-chat-projection.js";
import {
  createAidenRemoteBotAllowList,
  type AidenRemoteBotAllowList,
} from "./aiden-remote-bot-allowed.js";
import { botMessagingEnabled } from "../../renderer/shared/bot-messages.js";
import { localComputerNoun } from "../../renderer/shared/computer-noun.js";
import { workspaceIntakeService } from "./workspace-intake-main.js";
import { mcpLiveStatus } from "./mcp-status-events.js";
import { remoteAppControls } from "./aiden-remote-app-controls.js";
import { remoteAppProposals } from "./aiden-remote-app-proposals.js";
import { publishAppControlsChanged } from "./app-controls-events-main.js";
import { AidenRemoteProviderService } from "./aiden-remote-providers.js";
import {
  reconcilePendingProviderCredentialRotation,
  saveProviderWithCredentialRotation,
} from "./provider-credential-rotation.js";
import { providerConnectionSnapshot } from "./provider-credential-rotation-core.js";
import { secrets } from "./secrets.js";
import { ttsService } from "./tts/service-main.js";
import { chatTriage } from "./chat-triage-main.js";
import { chatReadMarkers, markChatRead } from "./chat-read-markers-main.js";
import { chatForkService } from "./chat-fork-service-main.js";
import { forkSummaryService } from "./fork-summary-service-main.js";
import { workspaceMutationGate } from "./workspace-mutation-gate.js";
import { workspaceFolderRemoteRefusal } from "./workspace-folder-presence.js";
import { AidenRemoteTtsService } from "./aiden-remote-tts.js";
import type { AidenRemoteLiveVoiceService } from "./aiden-remote-live-voice.js";
import { createDesktopLiveVoiceService } from "./aiden-remote-live-voice-main.js";
import { generativeUiArtifactStore } from "./generative-ui-artifact-store.js";
import {
  buildVisualViewerDocument,
  type VisualViewerAppearance,
  type VisualViewerSource,
} from "./visual-viewer-document.js";
import {
  loadVisualViewerBundle,
  loadVisualViewerLibraries,
  visualViewerInstalled,
} from "./visual-viewer-main.js";
import { AidenRemoteWorkspaceArtifactService } from "./aiden-remote-workspace-artifacts.js";
import {
  AidenRemoteInboxHintService,
  createAidenRemoteInboxHintTracker,
} from "./aiden-remote-inbox-hints.js";
import type { AidenRemoteBotRecency } from "./aiden-remote-protocol.js";
import os from "node:os";
import path from "node:path";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { app, BrowserWindow, ipcMain, logger, Notification, onBroadcast } from "../platform.js";
import { isAuxiliaryWindow } from "../windows/auxiliary-windows.js";
import { currentRuntimeProfile } from "../runtime-profile.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";
import { recordRemoteRequestHealth } from "./diagnostic-health.js";
import { AidenRemoteApprovedRootService } from "./aiden-remote-approved-roots.js";
import { DataStore } from "./data-store.js";
import {
  createAidenPairingRequestNotifier,
  createAidenPairingRequestSettingsStore,
} from "./aiden-remote-pairing-request-host.js";
import {
  AidenRemoteService,
  createAidenRemoteBonjourPublisher,
  memoizeAidenRemoteWorkspaceApi,
  type AidenRemoteServiceLogEntry,
} from "./aiden-remote-service.js";
import {
  AidenRemoteStateRegistry,
  createDefaultAidenRemoteState,
  defaultAidenRemoteDisplayName,
  normalizeAidenRemoteStateForRuntimeProfile,
  parseAidenRemoteStateDocument,
  type AidenRemoteAgentAccess,
  type AidenRemoteAgentAppProjection,
  type AidenRemoteStateDocument,
} from "./aiden-remote-state.js";
import {
  AIDEN_MCP_DEVELOPMENT_PORT,
  AIDEN_MCP_PRODUCTION_PORT,
  AidenMcpHost,
  type AidenMcpServerStatus,
} from "./aiden-mcp-server.js";
import { AidenMcpToolRunner } from "./aiden-mcp-tools.js";
import { audienceReportsAnalytics } from "./chat-orchestration/audience.js";
import type { AidenMcpProvenanceLog } from "./aiden-mcp-provenance.js";
import { aidenMcpChatProvenance, aidenMcpProvenanceLog } from "./aiden-mcp-provenance-main.js";
import {
  aidenRemoteDefaultLanPort,
  aidenRemotePortCandidatesForProfile,
  isAidenRemoteReservedLanPort,
} from "./aiden-remote-ports.js";
import {
  AidenRemoteTailscaleController,
  createSystemTailscaleCommandRunner,
} from "./aiden-remote-tailscale.js";
import { loadOrCreateAidenRemoteTlsIdentity } from "./aiden-remote-tls-identity.js";
import { aidenRemoteLanHostnames } from "./aiden-remote-lan-hostname.js";
import { AidenRemoteWorkspaceBrowserService } from "./aiden-remote-workspace-browser.js";
import { AidenRemoteWorkspaceService } from "./aiden-remote-workspaces.js";
import { AidenRemoteMemorySettingsService } from "./aiden-remote-memory-settings.js";
import { workspaceApplicationService } from "./workspace-application-service-main.js";
import {
  AidenIdempotencyLedger,
  type AidenIdempotencySnapshot,
} from "./aiden-remote-operation-contract.js";
import {
  aidenRemoteOperationStoreOptions,
  openAidenRemoteOperationLedger,
} from "./aiden-remote-operation-store.js";
import {
  AidenRemoteChatService,
  type AidenRemoteRetainedBotChatAuthorizationRequest,
} from "./aiden-remote-chats.js";
import { AidenRemoteModelService, readableAgentSlider } from "./aiden-remote-models.js";
import {
  AidenRemoteStreamService,
  removeRevokedDeviceStreams,
  type AidenRemotePendingApproval,
} from "./aiden-remote-streams.js";
import { AidenRemoteStreamJournal } from "./aiden-remote-stream-journal.js";
import { revokeAidenRemoteRuntimeDevice } from "./aiden-remote-revocation.js";
import { chatApplicationService } from "./chat-application-service-main.js";
import { remoteAttachmentStore } from "./aiden-remote-attachments-main.js";
import { startGenerationAndMaybeTitle } from "./chat-generation-start.js";
import { chatStore } from "./chat-store.js";
import { AidenRemoteChatProgressService } from "./aiden-remote-chat-progress.js";
import { createChatProgressAuthorizer } from "./aiden-remote-chat-progress-authorize.js";
import { chatProgressEvents } from "./chat-progress-events.js";
import { piCompactionSessionStore } from "./pi-compaction-session-store.js";
import { loadDurableTodoSnapshot } from "./rpiv-todo/snapshot.js";
import { subagentRunStore } from "./subagents/subagent-run-store.js";
import { subagentControlMainV2 } from "./subagents/subagent-control-main.js";
import {
  ensureBackgroundSubagentReady,
  subagentEscalationRegistryMain,
} from "./subagents/background-subagent-main.js";
import { subagentWorkflowResumeEnabled } from "./subagents/feature-flag.js";
import { persistedChatWorkspaceId } from "./chat-workspace-authority.js";
import { chatActivityRegistry } from "./chat-activity.js";
import { chatTitleService } from "./chat-title.js";
import { configStore } from "./config-store.js";
import { effectiveApprovalMode } from "../../renderer/shared/approval-mode.js";
import { AidenRemoteApprovalSettingsService } from "./aiden-remote-approval-settings.js";
import { applySettingsEffects } from "./settings-application-effects.js";
import { reportApprovalModeChanged } from "./approval-gate/approval-analytics.js";
import { createAidenRemoteNewWorktrees } from "./aiden-remote-new-worktree.js";
import { firstMessageWorktrees } from "./first-message-worktree-main.js";
import { llmClient } from "./llm-client.js";
import { listConfiguredProviders } from "./provider-list-main.js";
import { AidenRemoteFileService } from "./aiden-remote-files.js";
import { AidenRemoteBotFileService } from "./aiden-remote-bot-files.js";
import { AidenRemoteWorkspaceOwnerRegistry } from "./aiden-remote-workspace-owners.js";
import { workspaceEnvironmentApplicationService } from "./workspace-environment-application-service-main.js";
import { workspaceWorktreeApplicationService } from "./workspace-worktree-application-service-main.js";
import { AidenRemoteGitService } from "./aiden-remote-git.js";
import {
  gitBranches,
  gitCheckout,
  gitCommit,
  gitCompare,
  gitComparisonDiff,
  gitCreateBranch,
  gitDiff,
  gitPush,
  gitPushCapability,
  gitReview,
  gitWorktrees,
  gitWorkspaceSummary,
} from "./git.js";
import { AidenRemoteWorkspaceGitCache } from "./aiden-remote-workspace-git-cache.js";
import { AidenRemoteScheduleService } from "./aiden-remote-schedules.js";
import { usageStore } from "./usage-store.js";
import { spending } from "./spending-main.js";
import { AidenRemoteSpendingService } from "./aiden-remote-spending.js";
import { AidenRemoteBackgroundJobService } from "./aiden-remote-background-jobs.js";
import { backgroundJobs, pullRequestBranchPushed } from "./follow-through/follow-through-main.js";
import { AidenRemoteSpeechService } from "./aiden-remote-speech.js";
import { scheduledTaskApplicationService } from "./scheduled-task-application-service-main.js";
import { botStore } from "./bot-store.js";
import { BOT_PRESETS } from "../../renderer/shared/bot-presets.js";
import { normalizeAppearanceConfig } from "../../renderer/shared/appearance.js";
import { openConnectionSetup } from "./bot-connection-setup.js";
import { requestAppPath } from "./app-navigation.js";
import { botRoutineService } from "./scheduled-bot-routines-main.js";
import { systemTimezone } from "./schedule-store.js";
import { botMemoryService } from "./bot-memory/bot-memory-main.js";
import { botRoutineProposals } from "./bot-routine-proposals-main.js";
import { createBotNotificationFeed } from "./bot-routine-notifications.js";
import { botIssues } from "./bot-issues/service-main.js";
import { botDeliveryLog, setBotDeliveryPushSink } from "./bot-delivery/funnel-main.js";
import { AIDEN_PUSH_RELAY_ORIGIN } from "./push/push-relay-origin.js";
import { createPushSender } from "./push/push-client.js";
import {
  eventForBotHandoff,
  eventForBotIssue,
  eventForBotRoutineDelivery,
} from "./push/push-events.js";
import { createPushService, type PushService } from "./push/push-service.js";
import {
  AidenRemoteBotSessionService,
  projectBotSessionState,
} from "./aiden-remote-bot-session.js";
import { botApprovals } from "./bot-runtime/bot-approvals-main.js";
import { botQuestions } from "./bot-runtime/bot-questions-main.js";
import { botPlans } from "./bot-plans/plans-main.js";
import {
  botAccessRequests,
  answerBotAccessRequest,
} from "./bot-runtime/bot-access-requests-main.js";
import { botHandoffs } from "./bot-runtime/bot-handoffs-main.js";
import { botRunStarts, botTurnIntents } from "./bot-runtime/bot-turn-intents-main.js";
import { botMutationGate } from "./bot-mutation-gate.js";
import {
  botApplicationService,
  ensureBotApplicationStarted,
} from "./bot-application-service-main.js";
import {
  revokeBotNoticeAudience,
  type BotNoticeRevokePolicy,
} from "./bot-capability-store-core.js";
import {
  BOT_DESKTOP_AUDIENCE_ID,
  botRuntimeAuthority,
  preflightBotTurnAuthority,
  resolveBotRuntimeCatalogSnapshot,
} from "./bot-runtime-authority-main.js";
import { AidenRemoteBotService } from "./aiden-remote-bots.js";
import {
  botCapabilityCatalog,
  botCapabilityStore,
  resolveBotRuntimeSkills,
} from "./bot-capability-services-main.js";
import { exactBotSkillToolNames, filterBotSkillSnapshot } from "./bot-tool-authority.js";
import { skillRegistry } from "./skill-registry-main.js";
import { withoutSkills } from "./skill-registry.js";
import { DESKTOP_ARTIFACT_SKILLS } from "./workspace-artifacts/skill.js";
import { DESIGN_CANVAS_SKILLS } from "./design-canvas/skill.js";
import { DESKTOP_HOOK_SKILLS } from "./hooks-skill.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import { simulatorShareRelay } from "./devices/device-share.js";
import {
  createBotInboxProjectionService,
  mergeBotInboxActivityPreviews,
} from "./bot-inbox-projection.js";
import { createMainBotAvatarApplicationAdapter } from "./bot-avatar-store-main.js";
import {
  botRuntimeInventoryLeases,
  readUnderFreshBotRuntimeInventoryLease,
} from "./bot-runtime-inventory-lease.js";
import { hostPlatformCapabilities } from "./host-platform-capabilities.js";
import { electronConnectorWatchRemotePorts } from "./bot-routine-events/connector-watch-startup.js";
import { AidenRemoteHostRunService } from "./aiden-remote-host-runs.js";
import {
  AidenRemoteHostFeedService,
  createHostFeedBotSignalsCache,
} from "./aiden-remote-host-feed.js";
import { createAidenRemoteHostFeedSource } from "./aiden-remote-host-feed-source.js";
import { hostRunRegistry } from "./host-runs-main.js";
import {
  AIDEN_REMOTE_STATE_FILE,
  AIDEN_REMOTE_STATE_MAX_BYTES,
} from "./aiden-remote-startup-restore.js";
import { liveRunAttention } from "./chat-pending-attention.js";
import { gitCachedRepositoryIdentity } from "./git.js";
import {
  aidenRemoteHostPlatform,
  type AidenRemotePendingQuestion,
} from "./aiden-remote-protocol.js";
import type { ToolApprovalScope } from "../../renderer/shared/tool-approval-scope.js";

const STATE_FILE = AIDEN_REMOTE_STATE_FILE;
const OPERATIONS_FILE = "aiden-remote-operations-v1.json";
const STREAMS_FILE = "aiden-remote-streams-v1.json";
const MAX_STATE_BYTES = AIDEN_REMOTE_STATE_MAX_BYTES;
const execFileAsync = promisify(execFile);

async function mapWithConcurrency<Input, Output>(
  values: readonly Input[],
  limit: number,
  project: (value: Input) => Promise<Output>,
): Promise<Output[]> {
  const output = new Array<Output>(values.length);
  let next = 0;
  await Promise.all(
    Array.from({ length: Math.min(limit, values.length) }, async () => {
      while (next < values.length) {
        const index = next++;
        output[index] = await project(values[index]!);
      }
    }),
  );
  return output;
}

async function computerDisplayName(): Promise<string> {
  if (process.platform !== "darwin") return os.hostname();
  try {
    const { stdout } = await execFileAsync("/usr/sbin/scutil", ["--get", "ComputerName"], {
      timeout: 1_000,
      maxBuffer: 4_096,
      encoding: "utf8",
    });
    return stdout;
  } catch {
    return os.hostname();
  }
}

function remoteRouteCategory(value: unknown): string {
  if (typeof value !== "string") return "unknown";
  if (value === "health") return "health";
  if (value.startsWith("pairing")) return "pairing";
  if (value.startsWith("bot")) return value === "botFiles" ? "files" : "bots";
  if (value.toLowerCase().includes("workspace")) return "workspaces";
  if (value.toLowerCase().includes("file") || value.toLowerCase().includes("attachment"))
    return "files";
  if (value.toLowerCase().includes("git")) return "git";
  if (value.toLowerCase().includes("schedule")) return "schedules";
  if (value.toLowerCase().includes("usage")) return "usage";
  if (value.toLowerCase().includes("speech")) return "speech";
  if (/chat|turn|stream|approval|model/iu.test(value)) return "chats";
  return "unknown";
}

function writeRemoteLog(entry: AidenRemoteServiceLogEntry): void {
  const details = entry.details ?? {};
  if (entry.event === "request") {
    const status = typeof details.status === "number" ? details.status : 0;
    const latencyMs = typeof details.latencyMs === "number" ? Math.max(0, details.latencyMs) : 0;
    recordRemoteRequestHealth(status, latencyMs);
    const profile = currentRuntimeProfile();
    if (profile.id === "production") {
      if (status >= 400 || latencyMs >= 2_000) {
        writeDiagnosticEvent({
          level: status >= 500 ? "error" : status >= 400 ? "warn" : "info",
          area: "remote",
          event: status >= 400 ? "remote-request-failed" : "remote-request-slow",
          outcome: status >= 500 ? "failed" : "degraded",
          ...(status >= 500 ? { code: "internal-error" as const } : {}),
          fields: {
            routeCategory: remoteRouteCategory(details.route),
            ...(typeof details.method === "string" ? { method: details.method } : {}),
            ...(typeof details.routePath === "string" ? { route: details.routePath } : {}),
            statusClass: status >= 500 ? "5xx" : status >= 400 ? "4xx" : "2xx",
            latencyBucket:
              latencyMs >= 10_000 ? "10s-plus" : latencyMs >= 5_000 ? "5s-plus" : "2s-plus",
            remoteCode: typeof details.errorCode === "string" ? details.errorCode : null,
          },
        });
      }
      return;
    }
    const { deviceIdSuffix: _deviceIdSuffix, ...developmentDetails } = details;
    logger.info("aiden-remote", entry.event, developmentDetails);
    return;
  }
  if (entry.level === "error") logger.error("aiden-remote", entry.event, details);
  else if (entry.level === "warn") logger.warn("aiden-remote", entry.event, details);
  else logger.info("aiden-remote", entry.event, details);
}

type RemoteBotApplicationPort = ConstructorParameters<
  typeof AidenRemoteBotService
>[0]["application"];

function createLazyBotApplicationPort(): RemoteBotApplicationPort {
  return {
    list: async () => {
      await ensureBotApplicationStarted();
      return botApplicationService.list();
    },
    get: async (botId) => {
      await ensureBotApplicationStarted();
      return botApplicationService.get(botId);
    },
    createBot: async (input) => {
      await ensureBotApplicationStarted();
      return botApplicationService.createBot(input);
    },
    updateBot: async (input) => {
      await ensureBotApplicationStarted();
      return botApplicationService.updateBot(input);
    },
    createChat: async (input) => {
      await ensureBotApplicationStarted();
      return botApplicationService.createChat(input);
    },
    getCanonicalChat: async (botId) => {
      await ensureBotApplicationStarted();
      return botApplicationService.getCanonicalChat(botId);
    },
    capabilityCatalog: async (audienceId, botId) => {
      await ensureBotApplicationStarted();
      return botApplicationService.capabilityCatalog(audienceId, botId);
    },
    getBotAccess: async (botId) => {
      await ensureBotApplicationStarted();
      return botApplicationService.getBotAccess(botId);
    },
    modelSelection: async (audienceId, botId) => {
      await ensureBotApplicationStarted();
      return botApplicationService.modelSelection(audienceId, botId);
    },
    visionModelSelection: async (audienceId, botId) => {
      await ensureBotApplicationStarted();
      return botApplicationService.visionModelSelection(audienceId, botId);
    },
    updateBotAccess: async (input) => {
      await ensureBotApplicationStarted();
      return botApplicationService.updateBotAccess(input);
    },
    withBotMutation: async (botId, action) => {
      await ensureBotApplicationStarted();
      return botApplicationService.withBotMutation(botId, action);
    },
  };
}

async function authorizeRemoteRetainedBotChat(
  request: Readonly<AidenRemoteRetainedBotChatAuthorizationRequest>,
): Promise<boolean> {
  await ensureBotApplicationStarted();
  return botApplicationService.authorizeRetainedChat({
    // A paired desktop reading host-wide sees Bot chats as the host owner does.
    audienceId:
      request.audience === "host-owner" && request.access === "read"
        ? BOT_DESKTOP_AUDIENCE_ID
        : request.deviceId,
    botId: request.botId,
    chatId: request.chatId,
    access: request.access,
  });
}

export interface AidenRemoteRuntime {
  service: AidenRemoteService;
  state: AidenRemoteStateRegistry;
  approvedRoots: AidenRemoteApprovedRootService;
  /** The loopback MCP server for outside apps; off unless the person turns it on. */
  mcp: AidenMcpHost;
  /** Which outside app started a chat; read only by Aiden on this computer. */
  mcpProvenance: AidenMcpProvenanceLog;
  /** The chat and stream services, for chats a lead chat starts (`child_chats`). */
  chatServices(): Promise<{ chats: AidenRemoteChatService; streams: AidenRemoteStreamService }>;
  revokeDevice(deviceId: string): Promise<boolean>;
  pendingApprovalForChat(chatId: string): AidenRemotePendingApproval | null;
  pendingQuestionForChat(chatId: string): AidenRemotePendingQuestion | null;
  respondQuestionFromHost(chatId: string, promptId: string, response: unknown): boolean;
  respondApprovalFromHost(
    chatId: string,
    approvalId: string,
    decision: "allow" | "deny",
    scope?: ToolApprovalScope,
  ): boolean;
}

let runtimePromise: Promise<AidenRemoteRuntime> | null = null;
let activeRuntime: AidenRemoteRuntime | null = null;

async function createRuntime(): Promise<AidenRemoteRuntime> {
  const runtimeProfile = currentRuntimeProfile();
  const userData = app.getPath("userData");
  const lanHostnames = await aidenRemoteLanHostnames();
  const defaultDisplayName = defaultAidenRemoteDisplayName(await computerDisplayName());
  const store = new DataStore<AidenRemoteStateDocument>(
    STATE_FILE,
    createDefaultAidenRemoteState(
      undefined,
      defaultDisplayName,
      aidenRemoteDefaultLanPort(runtimeProfile.id),
    ),
    () => userData,
    {
      maxBytes: MAX_STATE_BYTES,
      fileMode: 0o600,
      normalize: (value) =>
        normalizeAidenRemoteStateForRuntimeProfile(
          parseAidenRemoteStateDocument(value, defaultDisplayName),
          runtimeProfile.id,
        ),
      isSafe: (value) => {
        try {
          parseAidenRemoteStateDocument(value, defaultDisplayName);
          return true;
        } catch {
          return false;
        }
      },
      rejectCorruptWrite: true,
      rejectUnsafeWrite: true,
    },
  );
  const state = new AidenRemoteStateRegistry(
    {
      load: () => store.load(),
      needsSaveAfterLoad: async () => {
        const contents = await store.loadedDiskContents();
        if (contents === null) return true;
        try {
          const raw = JSON.parse(contents.toString("utf8")) as unknown;
          return (
            !raw ||
            typeof raw !== "object" ||
            Array.isArray(raw) ||
            !("displayName" in raw) ||
            !("lanPortCommitted" in raw) ||
            (runtimeProfile.id === "development" &&
              "lanPort" in raw &&
              typeof raw.lanPort === "number" &&
              isAidenRemoteReservedLanPort(raw.lanPort, "production") &&
              !("tailscalePendingOutcome" in raw))
          );
        } catch {
          return false;
        }
      },
      save: async (document) => {
        await store.save(document);
        ipcMain.broadcast("remote:changed", {});
      },
    },
    undefined,
    {
      botCapabilitiesSupported: () => hostPlatformCapabilities().bots,
    },
  );
  const operationStore = new DataStore<AidenIdempotencySnapshot>(
    OPERATIONS_FILE,
    new AidenIdempotencyLedger().snapshot(),
    () => userData,
    aidenRemoteOperationStoreOptions(),
  );
  const streamJournal = new AidenRemoteStreamJournal(STREAMS_FILE, () => userData);
  const tailscale = new AidenRemoteTailscaleController(await createSystemTailscaleCommandRunner(), {
    onStatusReadFailure: ({ phase, attempt, final, category }) => {
      if (!final) return;
      writeDiagnosticEvent({
        level: "warn",
        area: "remote",
        event: "tailscale-status-read-unavailable",
        outcome: "unavailable",
        fields: {
          tailscalePhase: phase,
          failureCategory: category,
          attempts: attempt,
        },
      });
    },
    outcomeStore: {
      begin: (outcome) => state.beginTailscalePendingOutcome(outcome),
      snapshot: async () => (await state.snapshot()).tailscalePendingOutcome,
      commit: (ownership) => state.commitTailscaleOutcome(ownership),
      clear: () => state.clearTailscalePendingOutcome(),
    },
  });
  const workspaceApis = memoizeAidenRemoteWorkspaceApi<{
    instanceId: string;
    workspaces: AidenRemoteWorkspaceService;
    workspaceBrowser: AidenRemoteWorkspaceBrowserService;
    chats: AidenRemoteChatService;
    chatProgress: AidenRemoteChatProgressService;
    models: AidenRemoteModelService;
    streams: AidenRemoteStreamService;
    files: AidenRemoteFileService;
    botFiles?: AidenRemoteBotFileService;
    git: AidenRemoteGitService;
    schedules: AidenRemoteScheduleService;
    appControls: typeof remoteAppControls;
    appProposals: typeof remoteAppProposals;
    providers: AidenRemoteProviderService;
    memorySettings: AidenRemoteMemorySettingsService;
    approvalSettings: AidenRemoteApprovalSettingsService;
    spending: AidenRemoteSpendingService;
    backgroundJobs?: AidenRemoteBackgroundJobService;
    usage: typeof usageStore;
    speech: AidenRemoteSpeechService;
    readAloud: AidenRemoteTtsService;
    bots?: AidenRemoteBotService;
    botSessions?: AidenRemoteBotSessionService;
    botAllowed?: AidenRemoteBotAllowList;
  }>();
  let activeReadAloud: AidenRemoteTtsService | undefined;
  let activeLiveVoice: AidenRemoteLiveVoiceService | undefined;
  let activeStreams: AidenRemoteStreamService | undefined;
  let activeChats: AidenRemoteChatService | undefined;
  let activeProgress: AidenRemoteChatProgressService | undefined;
  let activeHostRuns: AidenRemoteHostRunService | undefined;
  let activeHostFeed: AidenRemoteHostFeedService | undefined;
  let activeInboxHints: AidenRemoteInboxHintService | undefined;
  let activePush: PushService | undefined;
  let activePushAbort: AbortController | undefined;
  let resumeActivePush: (() => void) | undefined;
  let activeBotSessions: AidenRemoteBotSessionService | undefined;
  // A connect card a phone shows as pending turns Connected once the app is set up here.
  mcpLiveStatus.subscribe(() => void activeBotSessions?.refreshConnectCards());
  let detachHostFeed: (() => void) | undefined;
  const workspaceOwners = new AidenRemoteWorkspaceOwnerRegistry();
  const notifyPairingRequestsChanged = createAidenPairingRequestNotifier({
    list: () => service.listPairingRequests(),
    broadcast: () => ipcMain.broadcast("remote:pairing-requests-changed", {}),
    isSupported: () => Notification.isSupported(),
    create: (options) => new Notification(options),
    focusApp: () => {
      const window = BrowserWindow.getAllWindows().find(
        (candidate) => !candidate.isDestroyed() && !isAuxiliaryWindow(candidate),
      );
      if (!window) return;
      if (window.isMinimized()) window.restore();
      window.show();
      window.focus();
    },
    hostNoun: localComputerNoun(process.platform),
    onError: (stage) => {
      // Native errors can carry the device name; keep only the phase.
      logger.warn("aiden-remote", `Connection request notification ${stage} failed.`);
    },
  });
  const revokeDevice = async (
    deviceId: string,
    botNotices: BotNoticeRevokePolicy = "required",
  ): Promise<boolean> => {
    activeReadAloud?.revokeDevice(deviceId);
    activeLiveVoice?.revokeDevice(deviceId);
    activeProgress?.revokeDevice(deviceId);
    simulatorShareRelay.revokeDevice(deviceId);
    // Revocation drains host-wide subscriptions; it never cancels a run.
    activeHostFeed?.revokeDevice(deviceId);
    activeInboxHints?.revokeDevice(deviceId);
    activePush?.revokeDevice(deviceId);
    activeHostRuns?.revokeDevice(deviceId);
    activeBotSessions?.revokeDevice(deviceId);
    if (hostPlatformCapabilities().bots) {
      await ensureBotApplicationStarted();
    }
    const revoked = await revokeAidenRemoteRuntimeDevice(
      {
        state,
        streams: activeStreams,
        chats: activeChats,
        workspaceOwners,
      },
      deviceId,
    );
    // A stream or relay admitted between the first close and the revocation
    // fence is closed here.
    activeReadAloud?.revokeDevice(deviceId);
    activeLiveVoice?.revokeDevice(deviceId);
    activeProgress?.revokeDevice(deviceId);
    simulatorShareRelay.revokeDevice(deviceId);
    activeHostFeed?.revokeDevice(deviceId);
    activeInboxHints?.revokeDevice(deviceId);
    activePush?.revokeDevice(deviceId);
    activeHostRuns?.revokeDevice(deviceId);
    activeBotSessions?.revokeDevice(deviceId);
    // Cleanup is intentionally idempotent: a retry after a crash between the
    // device tombstone and notice removal must still remove the acceptance.
    if (hostPlatformCapabilities().bots) {
      await revokeBotNoticeAudience(
        () => botApplicationService.revokeNoticeAudience(deviceId),
        botNotices,
        () => logger.warn("aiden-mcp", "revoke-bot-notices-unavailable", {}),
      );
    }
    return revoked;
  };
  // Assigned by `workspaceApi` below, so the MCP server and Remote Access share
  // one set of chat and stream services whether or not Remote Access is on.
  let remoteWorkspaceApi: ((instanceId: string) => ReturnType<typeof workspaceApis>) | undefined;
  const service = new AidenRemoteService({
    state,
    appVersion: app.getVersion(),
    botCapabilitiesSupported: () => hostPlatformCapabilities().bots,
    hostname: lanHostnames.endpoint,
    tailscale,
    portCandidates: (preferredPort) =>
      aidenRemotePortCandidatesForProfile(runtimeProfile.id, preferredPort),
    bonjour: createAidenRemoteBonjourPublisher(writeRemoteLog),
    notifyPairingChanged: () => ipcMain.broadcast("remote:changed", {}),
    pairingRequestSettings: {
      ...createAidenPairingRequestSettingsStore(() => userData),
      revokeDevice,
    },
    notifyPairingRequestsChanged,
    simulators: simulatorShareRelay,
    hostPlatform: aidenRemoteHostPlatform(process.platform),
    botRoutineWebhook: async (request) =>
      (await import("./bot-routine-events/sources-main.js")).handleBotRoutineWebhook(request),
    taskTriggerWebhook: {
      admit: async (request) =>
        (await import("./scheduled-task-triggers-main.js")).admitTaskTriggerWebhook(request),
      deliver: async (request) =>
        (await import("./scheduled-task-triggers-main.js")).deliverTaskTriggerWebhook(request),
      tooLarge: async (request) =>
        (await import("./scheduled-task-triggers-main.js")).taskTriggerWebhookTooLarge(request),
    },
    workspaceApi: (remoteWorkspaceApi = async (instanceId) => {
      // A failed build is retried by the next start rather than replayed.
      const api = await workspaceApis(instanceId, async () => {
        const idempotency = await openAidenRemoteOperationLedger(operationStore);
        const workspaceBrowser = new AidenRemoteWorkspaceBrowserService({
          instanceId,
          state,
          approvalStore: userData,
        });
        const models = new AidenRemoteModelService({
          listProviders: listConfiguredProviders,
          getSettings: () => configStore.getSettings(),
        });
        const loadedStreamSnapshot = await streamJournal.load();
        const revokedDeviceIds = new Set(
          (await state.snapshot()).devices
            .filter(({ revokedAt }) => revokedAt !== undefined)
            .map(({ id }) => id),
        );
        const streamSnapshot = removeRevokedDeviceStreams(loadedStreamSnapshot, revokedDeviceIds);
        if (streamSnapshot.streams.length !== loadedStreamSnapshot.streams.length) {
          await streamJournal.replace(streamSnapshot);
        }
        const streams = new AidenRemoteStreamService({
          now: Date.now,
          cancel: (streamId, ownerDocumentId) =>
            llmClient.cancel(streamId, "user_stop", ownerDocumentId),
          approve: (approvalId, decision, ownerDocumentId, scope) =>
            llmClient.approve(approvalId, decision, ownerDocumentId, scope ? { scope } : undefined),
          submitInput: (input) => llmClient.admitChatRunInput(input),
          respondQuestion: (promptId, response, ownerDocumentId) =>
            llmClient.answerQuestionnaire(promptId, response, ownerDocumentId),
          notifyChatChanged: () => ipcMain.broadcast("chats:changed", {}),
          notifyApprovalChanged: (chatId) =>
            ipcMain.broadcast("remote:approval-changed", { chatId }),
          snapshot: streamSnapshot,
          persist: (write) => streamJournal.save(write),
          idempotency,
          persistIdempotency: (snapshot) => operationStore.save(snapshot),
          onPersistenceError: (error) =>
            logger.error("aiden-remote", "Could not persist the remote stream journal.", error),
        });
        activeStreams = streams;
        const botsSupported = hostPlatformCapabilities().bots;
        const chats = new AidenRemoteChatService({
          attachments: remoteAttachmentStore,
          // Revision 53: a phone's New worktree, through the desktop's first-message coordinator.
          newWorktrees: {
            ...createAidenRemoteNewWorktrees({
              getWorkspace: (workspaceId) => configStore.getWorkspace(workspaceId),
              branches: (folderPath) => gitBranches(folderPath),
              ensure: (request, seed, owner) => firstMessageWorktrees.ensure(request, seed, owner),
              owner: (deviceId) => workspaceOwners.owner(deviceId),
              record: (key) => firstMessageWorktrees.record(key),
              listWorkspaces: () => configStore.listWorkspaces(),
            }),
            // The chat couldn't move into the worktree just made for it. Main
            // removes it (no window or device owns this), never by force; the
            // first-message record then starts over on a retry.
            discard: async (workspaceId) => {
              await workspaceWorktreeApplicationService.remove(
                { isDestroyed: () => false, onInvalidated: () => () => undefined },
                workspaceId,
                undefined,
                { force: false },
              );
            },
          },
          application: chatApplicationService,
          chatStore: {
            get: (id) => chatStore.getWithImageReferences(id),
            onChatRemoved: (listener) => chatStore.onChatRemoved(listener),
            readImage: (sha256, size) => chatStore.readImage(sha256, size),
            appendMessage: (id, message, meta) => chatStore.appendMessage(id, message, meta),
          },
          generation: {
            beginChatTurn: (chatId, turnId, ownerId) =>
              llmClient.beginChatTurn(chatId, turnId, ownerId),
            start: (streamId, params, owner, options) =>
              startGenerationAndMaybeTitle(
                {
                  start: (id, input) => llmClient.start(id, input, owner, options),
                  startTitle: (input) => chatTitleService.startForFirstTurn(input),
                },
                streamId,
                params,
              ),
          },
          streams,
          models,
          bots: botsSupported ? botStore : { get: async () => null },
          botMutations: botsSupported
            ? botMutationGate
            : {
                run: async <Result>(
                  _botId: string,
                  _action: () => Promise<Result>,
                ): Promise<Result> => {
                  throw new AidenRemoteServiceError(
                    "not_found",
                    "This Aiden chat no longer exists.",
                    404,
                  );
                },
              },
          ...(botsSupported
            ? {
                retainedBotChatAuthorizer: authorizeRemoteRetainedBotChat,
                durableBotSessions: () => activeBotSessions !== undefined,
                botTurnAuthorityPreflight: preflightBotTurnAuthority,
                // A Bot the person paused takes no turns from the legacy chat route either.
                botPaused: async (botId: string) =>
                  (await import("./bot-runtime/bot-session-main.js")).isBotPaused(botId),
              }
            : {}),
          // A chat over its spending limit takes no phone turns until more is allowed.
          spendingRefusal: (chat) =>
            spending.refusal(
              chat.botId ? { kind: "bot", id: chat.botId } : { kind: "chat", id: chat.id },
            ),
          idempotency,
          persistIdempotency: (snapshot) => operationStore.save(snapshot),
          // Revision 35: phones open visuals full screen when this build ships the viewer.
          ...(visualViewerInstalled()
            ? {
                visualViewer: {
                  htmlFor: (chatId: string, mediaId: string) =>
                    generativeUiArtifactStore.htmlFor(chatId, mediaId),
                  render: async (source: VisualViewerSource, appearance: VisualViewerAppearance) =>
                    buildVisualViewerDocument(
                      source,
                      appearance,
                      await loadVisualViewerBundle(),
                      await loadVisualViewerLibraries(),
                    ),
                },
              }
            : {}),
          // Revision 46: phones play the agent's browser recordings their chats name.
          browserRecordings: {
            read: async (recordingId: string) =>
              (await import("./browser/recordings.js")).readBrowserRecording(
                app.getPath("userData"),
                recordingId,
              ),
            namedByLiveRun: (chatId: string, recordingId: string) =>
              hostRunRegistry.chatRunNamesRecording(chatId, recordingId),
          },
          // Paired devices see visuals as snapshots, so turns follow Appearance.
          inlineVisuals: async () =>
            normalizeAppearanceConfig((await configStore.getSettings()).appearance).inlineVisuals,
          deviceSupportsQuestionPrompts: async (deviceId) => {
            const device = await state.getDevice(deviceId);
            return (
              device !== null &&
              device.revokedAt === undefined &&
              device.acceptsProgressCapabilities === true &&
              device.capabilities.includes("questions:respond")
            );
          },
          deviceIsOutsideApp: async (deviceId) =>
            (await state.getDevice(deviceId))?.type === "agent",
          botOfChat: async (chatId) => (await chatStore.getMeta(chatId))?.botId,
          workspaceFolderRefusal: async (workspaceId) => {
            const workspace = await configStore.getWorkspace(workspaceId);
            return workspace ? workspaceFolderRemoteRefusal(workspace) : undefined;
          },
          // Revision 64: an opt-in, so it needs no progress-capability handshake.
          deviceSupportsContinueInNewChat: async (deviceId) => {
            const device = await state.getDevice(deviceId);
            return (
              device !== null &&
              device.revokedAt === undefined &&
              device.capabilities.includes("chat:continue-in-new-chat")
            );
          },
          // Revision 70: only a device that negotiated it keeps its turn's selection as the chat's own.
          deviceSupportsAgentSlider: async (deviceId) => {
            const device = await state.getDevice(deviceId);
            return (
              device !== null &&
              device.revokedAt === undefined &&
              device.capabilities.includes("chat:agent-slider")
            );
          },
          // A selection is saved only while the desktop keeps a readable slider.
          hostHasAgentSlider: async () =>
            readableAgentSlider(await configStore.getSettings()) !== undefined,
          isFolderWorkspace: async (workspaceId) =>
            analyticsWorkspaceKind(await configStore.getWorkspace(workspaceId)) !== "none",
          deviceIsPeer: async (deviceId) => {
            const device = await state.getDevice(deviceId);
            return device?.type === "mac" || device?.type === "linux";
          },
          // An outside MCP app's and a lead chat's started chats are never product analytics.
          deviceReportsAnalytics: async (deviceId) => {
            const device = await state.getDevice(deviceId);
            return audienceReportsAnalytics(deviceId, device ? [device] : []);
          },
          noWorkspace: {
            // The desktop's sidebar lists a chat only once it knows the chat's workspace, so a
            // hidden record made or removed here is announced like any other workspace change.
            target: async (workspaceId) => {
              const target = await workspaceApplicationService.reserveNoWorkspaceChat(workspaceId);
              if (target.workspaceId !== workspaceId) ipcMain.broadcast("workspaces:changed", {});
              return target;
            },
            release: async (workspaceId) => {
              try {
                await workspaceApplicationService.releaseNoWorkspaceAfterChat(workspaceId);
              } catch {
                logger.warn("aiden-remote", "Could not release a moved chat's hidden folder.");
                return;
              }
              ipcMain.broadcast("workspaces:changed", {});
            },
          },
          deviceSupportsSkillInvocation: async (deviceId) => {
            const device = await state.getDevice(deviceId);
            return (
              device !== null &&
              device.revokedAt === undefined &&
              device.acceptsProgressCapabilities === true &&
              device.capabilities.includes("skills:invoke")
            );
          },
          // Phones never get workspace_artifact, hooks or the design canvas, so they do not list those skills either.
          skillCatalog: async (workspaceId) =>
            withoutSkills(
              await skillRegistry.snapshot(workspaceId),
              new Set([
                ...DESKTOP_ARTIFACT_SKILLS,
                ...DESKTOP_HOOK_SKILLS,
                ...DESIGN_CANVAS_SKILLS,
              ]),
            ).catalog,
          botSkillCatalog: async (deviceId, botId, chatId, workspaceId) => {
            // The same Full/Custom narrowing the generation path enforces:
            // admit fresh, revalidate, then filter the workspace snapshot
            // down to the Bot's currently admitted skill tool names.
            const admission = await botRuntimeAuthority.admit({
              audienceId: deviceId,
              botId,
              chatId,
            });
            try {
              const runtimeCatalog = await resolveBotRuntimeCatalogSnapshot(admission.authority);
              const workspace = await configStore.getWorkspace(workspaceId);
              if (!workspace) return [];
              const snapshot = await skillRegistry.snapshotResolved(workspace);
              const resolved = await resolveBotRuntimeSkills(botId);
              const toolNames = exactBotSkillToolNames(
                admission.authority,
                runtimeCatalog.resources.skills,
                resolved,
                snapshot,
              );
              await admission.revalidateBeforeEffect();
              return filterBotSkillSnapshot(snapshot, toolNames, admission).catalog;
            } finally {
              admission.release();
            }
          },
          resolveSkillInvocation: (workspaceId, invocationId) =>
            skillRegistry.resolveFresh(workspaceId, invocationId),
          // Revision 41: the same projection the composer meter reads (`chats:contextPressure`).
          contextPressure: async (chatId, selection) =>
            (await import("./context-pressure.js")).chatContextPressure(chatId, selection),
          notifyChanged: () => ipcMain.broadcast("chats:changed", {}),
          isTitlePending: (chatId) => chatTitleService.isFirstTurnPending(chatId),
          activeChatIds: () => chatActivityRegistry.snapshot().activeChatIds,
          activitySnapshot: () => chatActivityRegistry.snapshot(),
          readMarkers: {
            snapshot: () => chatReadMarkers.snapshot(),
            markRead: (chatId, throughMessageId) => markChatRead(chatId, throughMessageId),
          },
          triage: chatTriage,
          // Revision 52: live-run times for the summaries' Inbox signals.
          runTimes: (chatId) => liveRunAttention(chatId, hostRunRegistry),
          forks: {
            service: chatForkService,
            admitWorkspace: (workspaceId) => {
              const admission = workspaceMutationGate.admit(workspaceId);
              return {
                isAborted: () => admission.signal.aborted,
                release: () => admission.release(),
              };
            },
            summaries: {
              retry: (chatId) => forkSummaryService.retry(chatId),
              skip: (chatId) => forkSummaryService.skip(chatId),
              cancel: (chatId) => forkSummaryService.cancel(chatId),
            },
          },
        });
        activeChats = chats;
        activeProgress?.close();
        const chatProgress = new AidenRemoteChatProgressService({
          instanceId,
          events: chatProgressEvents,
          appControlsEnabled: () => remoteAppControls.enabled(),
          authorize: createChatProgressAuthorizer({
            acquireDeviceAuthorization: (deviceId) =>
              state.acquireDeviceAuthorization(deviceId, false),
            device: async (deviceId) => (await state.getDevice(deviceId)) ?? undefined,
            chatMetadata: () => chatStore.listSummaryMetadata(),
            readChat: async (chatId) =>
              (await chatStore.getWithImageReferences(chatId)) ?? undefined,
            authorizeRetainedBotChat: (input) => chats.authorizeRetainedBotChat(input),
            events: chatProgressEvents,
          }),
          readTodo: async (chatId) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat)
              throw new AidenRemoteServiceError("not_found", "This chat is unavailable.", 404);
            const opened = await piCompactionSessionStore.openChatIfEligible(chatId, chat);
            return (await loadDurableTodoSnapshot(chatId, opened.session)).snapshot;
          },
          readAgents: (chatId) => subagentRunStore.listByChat(chatId),
          // Reuses the desktop Subagents panel stop path. The chat's
          // persisted workspace, not the run snapshot, scopes the binding.
          stopAgent: async ({ chatId, runId }) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat || chat.id !== chatId) return false;
            await ensureBackgroundSubagentReady();
            const result = await subagentControlMainV2.stopForChat(
              { chatId, workspaceId: persistedChatWorkspaceId(chat.workspaceId) },
              runId,
            );
            return result !== undefined;
          },
          steerAgent: async ({ chatId, runId, instruction }) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat || chat.id !== chatId) return false;
            await ensureBackgroundSubagentReady();
            await subagentControlMainV2.executeForChat(
              { chatId, workspaceId: persistedChatWorkspaceId(chat.workspaceId) },
              { version: 2, action: "steer", runId, instruction },
            );
            return true;
          },
          retryAgent: async ({ chatId, runId }) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat || chat.id !== chatId) return false;
            await ensureBackgroundSubagentReady();
            await subagentControlMainV2.executeForChat(
              { chatId, workspaceId: persistedChatWorkspaceId(chat.workspaceId) },
              { version: 2, action: "retry", runId },
            );
            return true;
          },
          detachAgent: async ({ chatId, runId }) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat || chat.id !== chatId) return false;
            await ensureBackgroundSubagentReady();
            await subagentControlMainV2.executeForChat(
              { chatId, workspaceId: persistedChatWorkspaceId(chat.workspaceId) },
              { version: 2, action: "detach", runId },
            );
            return true;
          },
          discardAgentWorktree: async ({ chatId, runId, confirmed }) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat || chat.id !== chatId) return false;
            await ensureBackgroundSubagentReady();
            await subagentControlMainV2.executeForChat(
              { chatId, workspaceId: persistedChatWorkspaceId(chat.workspaceId) },
              { version: 2, action: "discard_worktree", runId, confirmed },
            );
            return true;
          },
          readAgentQuestions: (chatId) =>
            subagentEscalationRegistryMain.listPendingForChatId(chatId),
          answerAgentQuestion: async ({ chatId, runId, escalationId, reply }) => {
            const chat = await chatStore.getWithImageReferences(chatId);
            if (!chat || chat.id !== chatId || chat.botId || chat.ephemeral || chat.owner) {
              return false;
            }
            const workspaceId = persistedChatWorkspaceId(chat.workspaceId);
            const workspace = await configStore.getWorkspace(workspaceId);
            if (!workspace || workspace.permission === "none") return false;
            return subagentEscalationRegistryMain.answerByHuman({
              chatId,
              workspaceId,
              runId,
              escalationId,
              reply,
            }).resolved;
          },
          ...(subagentWorkflowResumeEnabled()
            ? {
                resumeWorkflow: async ({ chatId, workflowId }) => {
                  const chat = await chatStore.getWithImageReferences(chatId);
                  if (!chat || chat.id !== chatId || chat.botId || chat.ephemeral || chat.owner) {
                    return false;
                  }
                  const workspaceId = persistedChatWorkspaceId(chat.workspaceId);
                  const workspace = await configStore.getWorkspace(workspaceId);
                  if (!workspace || workspace.permission === "none") return false;
                  await ensureBackgroundSubagentReady();
                  await subagentControlMainV2.executeForChat(
                    { chatId, workspaceId },
                    { version: 2, action: "resume_workflow", workflowId },
                  );
                  return true;
                },
              }
            : {}),
          // Remote-created turns already have a public turn identity; the
          // roster must echo it so clients can correlate turnStart with agents.
          publicTurnId: (chatId, generationId) => streams.turnIdFor(chatId, generationId),
        });
        activeProgress = chatProgress;
        const projectBotHealth = async (
          botId: string,
          fullReady?: boolean,
        ): Promise<"ready" | "degraded" | "unavailable"> => {
          await ensureBotApplicationStarted();
          const policy = await botCapabilityStore.getBotPolicy(botId);
          if (policy.accessMode === "full") {
            if (fullReady !== undefined) return fullReady ? "ready" : "unavailable";
            const snapshot = await botCapabilityCatalog.snapshot({
              audienceId: instanceId,
              botId,
            });
            return snapshot.resources.providers.some(
              (provider) =>
                provider.option.available &&
                provider.models.some((model) => model.option.available),
            )
              ? "ready"
              : "unavailable";
          }
          const binding = await botCapabilityStore.getBotBinding(botId);
          if (!binding) return "unavailable";
          try {
            const reconciled = await botCapabilityCatalog.reconcile(binding, {
              audienceId: instanceId,
              botId,
            });
            if (reconciled.issues.length === 0) return "ready";
            return reconciled.issues.some(({ group }) => group === "provider" || group === "model")
              ? "unavailable"
              : "degraded";
          } catch {
            return "unavailable";
          }
        };
        const remoteBotApplication = botsSupported ? createLazyBotApplicationPort() : undefined;
        const bots = botsSupported
          ? new AidenRemoteBotService({
              application: remoteBotApplication!,
              chatStore,
              log: (message, error) => logger.warn("aiden-remote", message, error),
              avatar: createMainBotAvatarApplicationAdapter(instanceId),
              inbox: {
                list: (deviceId, input) =>
                  createBotInboxProjectionService({
                    listBots: () => remoteBotApplication!.list(),
                    listChatMetadata: () => chatStore.list(),
                    projectBatch: async (request) => {
                      const activities = await streams.projectChatActivities(
                        deviceId,
                        request.map(({ chatId }) => chatId),
                      );
                      return mergeBotInboxActivityPreviews(request, activities);
                    },
                  }).list(input),
              },
              deleteBot: async (botId) => {
                await ensureBotApplicationStarted();
                const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
                await (await botSessionRuntime()).deleteBot(botId);
              },
              // The holder's view (revision 37: a person's pause is `paused`); the
              // router and the host feed project it for every other device.
              sessionStates: async (botIds) => {
                if (botIds.length === 0) return new Map();
                await ensureBotApplicationStarted();
                const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
                const runtime = await botSessionRuntime();
                const rows = await mapWithConcurrency(
                  botIds,
                  4,
                  async (botId) =>
                    [
                      botId,
                      projectBotSessionState(await runtime.state(botId), { handoffs: true }).state,
                    ] as const,
                );
                return new Map(rows);
              },
              health: (botId) => projectBotHealth(botId),
              // Revision 42: the holder's `issueCount`; the router drops it for
              // every device that did not negotiate `bot:issues`.
              issues: {
                openCount: async (botId) => (await botIssues.list(botId, { open: true })).length,
              },
              healthBatch: async (botIds) => {
                if (botIds.length === 0) return new Map();
                await ensureBotApplicationStarted();
                const snapshot = await botCapabilityCatalog.snapshot({
                  audienceId: instanceId,
                });
                const fullReady = snapshot.resources.providers.some(
                  (provider) =>
                    provider.option.available &&
                    provider.models.some((model) => model.option.available),
                );
                const rows = await mapWithConcurrency(
                  botIds,
                  4,
                  async (botId) => [botId, await projectBotHealth(botId, fullReady)] as const,
                );
                return new Map(rows);
              },
              resolveProviderModel: async ({ audienceId, botId, providerId, modelId }) => {
                await ensureBotApplicationStarted();
                // A routine credential write during the snapshot must not fail
                // the phone's send; read again under a fresh lease instead.
                const {
                  lease: inventoryLease,
                  value: { defaultSelection, snapshot },
                } = await readUnderFreshBotRuntimeInventoryLease(
                  botRuntimeInventoryLeases,
                  async () => {
                    const defaultSelection =
                      providerId === undefined || modelId === undefined
                        ? await models.resolve()
                        : undefined;
                    const retained = await botCapabilityStore.getBotBinding(botId);
                    const snapshot = await botCapabilityCatalog.snapshot({
                      audienceId,
                      botId,
                      ...(retained ? { retainedBindings: [retained] } : {}),
                    });
                    return { defaultSelection, snapshot };
                  },
                );
                try {
                  const provider = snapshot.resources.providers.find((candidate) =>
                    providerId !== undefined
                      ? candidate.option.id === providerId
                      : candidate.sourceId === defaultSelection?.providerId,
                  );
                  const model = provider?.models.find((candidate) =>
                    modelId !== undefined
                      ? candidate.option.id === modelId
                      : candidate.sourceId === defaultSelection?.modelId,
                  );
                  if (
                    !provider ||
                    !model ||
                    !provider.option.available ||
                    !model.option.available
                  ) {
                    throw new AidenRemoteServiceError(
                      "operation_stale",
                      "Provider selection is unavailable. Refresh the Bot capability list.",
                      409,
                      true,
                    );
                  }
                  return {
                    providerId: provider.sourceId,
                    model: model.sourceId,
                    assertCurrent: () => {
                      try {
                        inventoryLease.assertCurrent();
                      } catch {
                        throw new AidenRemoteServiceError(
                          "operation_stale",
                          "Provider selection changed. Refresh the Bot capability list.",
                          409,
                          true,
                        );
                      }
                    },
                    release: () => inventoryLease.release(),
                  };
                } catch (error) {
                  inventoryLease.release();
                  throw error;
                }
              },
              chatActivity: true,
              messaging: {
                enabled: async () => botMessagingEnabled(await configStore.getSettings()),
                setEnabled: async (enabled) =>
                  botMessagingEnabled(await configStore.setSettings({ botMessaging: enabled })),
              },
              idempotency,
              persistIdempotency: (snapshot) => operationStore.save(snapshot),
              notifyBotsChanged: () => ipcMain.broadcast("bots:changed", {}),
              notifyChatsChanged: () => ipcMain.broadcast("chats:changed", {}),
            })
          : undefined;
        const files = new AidenRemoteFileService({
          instanceId,
          application: workspaceEnvironmentApplicationService,
          owners: workspaceOwners,
        });
        const botFiles = botsSupported
          ? new AidenRemoteBotFileService({
              instanceId,
              botAudienceId: BOT_DESKTOP_AUDIENCE_ID,
              authority: botRuntimeAuthority,
              chats: chatStore,
            })
          : undefined;
        const botAllowed = bots
          ? createAidenRemoteBotAllowList({
              allowed: {
                list: async (botId) => {
                  await ensureBotApplicationStarted();
                  return (await import("./bot-runtime/bot-session-main.js")).botAllowList.list(
                    botId,
                  );
                },
                remove: async (botId, entryId) => {
                  await ensureBotApplicationStarted();
                  return (await import("./bot-runtime/bot-session-main.js")).botAllowList.remove(
                    botId,
                    entryId,
                  );
                },
              },
              botExists: async (botId) => {
                const [bot, { botLifecycleJournal }] = await Promise.all([
                  remoteBotApplication!.get(botId),
                  import("./bot-capability-services-main.js"),
                ]);
                return (
                  bot !== null &&
                  !(await botLifecycleJournal.listPending()).some(
                    (operation) => operation.kind === "delete_bot" && operation.botId === botId,
                  )
                );
              },
            })
          : undefined;
        // A rebuilt API must not leave the previous one's watches and streams open.
        void activeBotSessions?.close();
        const botSessions = bots
          ? new AidenRemoteBotSessionService({
              bots,
              runtime: async () => {
                await ensureBotApplicationStarted();
                const { botSessionRuntime } = await import("./bot-runtime/bot-session-main.js");
                return botSessionRuntime();
              },
              routines: botRoutineService,
              questions: botQuestions,
              approvals: botApprovals,
              // Revision 61: held update_bot cards, suggestions and learning receipts,
              // answered through the desktop's own services (same serialization and checks).
              settingsChanges: {
                respond: async (botId, changeId, decision) =>
                  (
                    await import("./bot-settings-changes/service-main.js")
                  ).botSettingsChanges.respond(botId, changeId, decision),
              },
              suggestions: {
                respondSkill: async (botId, proposalId, decision) =>
                  (await import("./bot-skills/skill-proposals-main.js")).botSkillProposals.answer({
                    botId,
                    proposalId,
                    decision,
                  }),
                respondLesson: async (botId, lessonId, decision) =>
                  (await import("./bot-learning/learning-main.js")).respondToWaitingLesson(
                    botId,
                    lessonId,
                    decision,
                  ),
                removeLesson: async (botId, lessonId) =>
                  (await (
                    await import("./bot-learning/learning-main.js")
                  ).removeLesson(botId, lessonId))
                    ? { ok: true }
                    : { ok: false, code: "not_found" },
                undoLearning: async (botId, changeId) =>
                  (await import("./bot-learning/learning-main.js")).undoBotLearning(
                    botId,
                    changeId,
                  ),
              },
              // Revision 37: phones answer hand-offs through the desktop's own bridge.
              handoffs: botHandoffs,
              accessRequests: botAccessRequests,
              plans: botPlans,
              answerAccessRequest: answerBotAccessRequest,
              // Revision 42: the desktop's own issue service raises, settles and acts.
              issues: botIssues,
              openHandoffOnMac: async (botId, waitId) => {
                const { openBotHandoffById } =
                  await import("./bot-runtime/bot-handoff-open-main.js");
                return openBotHandoffById(botId, waitId, "phone");
              },
              // A pause or unpause on the Mac commits nothing to the conversation:
              // open phone streams hear it through the runtime's state bridge.
              stateChanges: (listener) => {
                let stopped = false;
                let unsubscribe: (() => void) | undefined;
                void import("./bot-runtime/bot-session-main.js")
                  .then(({ onBotSessionStateChange }) => {
                    if (!stopped) unsubscribe = onBotSessionStateChange((botId) => listener(botId));
                  })
                  .catch((error: unknown) =>
                    logger.warn(
                      "aiden-remote",
                      "Bot state changes are unavailable to phones.",
                      error,
                    ),
                  );
                return () => {
                  stopped = true;
                  unsubscribe?.();
                };
              },
              turnIntents: botTurnIntents,
              // The desktop feed's run start times: a phone opening mid-run sees the real elapsed time.
              runStarts: botRunStarts,
              onReport: (botId, error) =>
                logger.warn(
                  "aiden-remote",
                  `Bot ${botId} queued or placed messages could not be read for phones.`,
                  error,
                ),
              // Phone uploads share the workspace chats' one-shot store (revision 33).
              attachments: remoteAttachmentStore,
              presets: {
                list: () => BOT_PRESETS,
                // The one process-wide starter the desktop uses: a Mac tap and a
                // phone tap converge on one Bot, and only the creator sends the self-intro.
                create: async (presetId, { audienceId, version }) => {
                  await ensureBotApplicationStarted();
                  const { botStarter } = await import("./bot-runtime/bot-starter-main.js");
                  const result = await botStarter().startFromPreset(presetId, {
                    // Revision 61: a `bot:templates` phone names the version it was shown.
                    ...(version === undefined ? {} : { version }),
                    // Created for the phone's audience; the key is remembered by the shared starter.
                    createBot: (bot, botId, presetId) =>
                      botApplicationService.createBot({ audienceId, botId, bot, presetId }),
                  });
                  return { botId: result.bot.id, created: result.created };
                },
                presetBots: async () => {
                  await ensureBotApplicationStarted();
                  return (await import("./bot-runtime/bot-starter-main.js"))
                    .botStarter()
                    .presetBots();
                },
                introduce: async (botId) => {
                  await ensureBotApplicationStarted();
                  return (await import("./bot-runtime/bot-starter-main.js"))
                    .botStarter()
                    .introduce(botId);
                },
              },
              connectCardStatus: async (botId, card) => {
                const { connectCardStatus } = await import("./bot-runtime/bot-session-main.js");
                return connectCardStatus(botId, card);
              },
              connectionRequested: async ({ botId, pluginId }) => {
                // Already connected but left out of this Bot's access: the
                // Mac opens the Bot's chat, where the card offers "Add to this Bot".
                const { connectCardStatus } = await import("./bot-runtime/bot-session-main.js");
                const card = {
                  type: "connect_card",
                  pluginId,
                  reason: "",
                  status: "pending",
                } as const;
                if ((await connectCardStatus(botId, card)) === "needs_access") {
                  await requestAppPath(`/bots/${encodeURIComponent(botId)}/chat`);
                  return;
                }
                if (!openConnectionSetup(pluginId)) {
                  throw new AidenRemoteServiceError(
                    "not_found",
                    "Aiden can't connect that app.",
                    404,
                  );
                }
              },
              defaultTimezone: systemTimezone,
              notifyBotsChanged: (botId) => ipcMain.broadcast("bots:changed", { botId }),
              // Contract revision 27: the desktop's own memory and proposal services.
              memory: botMemoryService,
              proposals: botRoutineProposals,
              routineNotifications: createBotNotificationFeed({
                log: botDeliveryLog,
                issueKind: async (botId, issueId) =>
                  (await botIssues.list(botId)).find((issue) => issue.id === issueId)?.kind,
                botName: async (botId) => (await botStore.get(botId))?.name,
              }),
            })
          : undefined;
        activeBotSessions = botSessions;
        const git = new AidenRemoteGitService({
          application: workspaceEnvironmentApplicationService,
          owners: workspaceOwners,
          git: {
            review: gitReview,
            diff: gitDiff,
            branches: gitBranches,
            checkout: gitCheckout,
            createBranch: gitCreateBranch,
            commit: gitCommit,
            pushCapability: gitPushCapability,
            push: gitPush,
            compare: gitCompare,
            comparisonDiff: gitComparisonDiff,
            worktrees: gitWorktrees,
          },
          worktrees: workspaceWorktreeApplicationService,
          listWorkspaces: () => configStore.listWorkspaces(),
          idempotency,
          persistIdempotency: (snapshot) => operationStore.save(snapshot),
          onPushed: (result) => pullRequestBranchPushed(result.pullRequestRepository),
        });
        const { applyKeepAwakeEnabled, keepAwakeStatus } =
          await import("./keep-awake/keep-awake-main.js");
        const schedules = new AidenRemoteScheduleService({
          application: scheduledTaskApplicationService,
          models,
          idempotency,
          persistIdempotency: (snapshot) => operationStore.save(snapshot),
          testCodemode: (input) => scheduledTaskApplicationService.testCodemode(input),
          // Revision 71: the Scheduled tasks keep-awake switch on phones.
          keepAwake: {
            supported: hostPlatformCapabilities().keepAwake,
            holding: () => keepAwakeStatus().holding,
            apply: applyKeepAwakeEnabled,
          },
        });
        const hostRuns = new AidenRemoteHostRunService({
          registry: hostRunRegistry,
          now: Date.now,
          controls: {
            cancel: (runId) => llmClient.cancel(runId, "user_stop"),
            // A phone-owned approval settles through the stream service so its
            // device records stay consistent; everything else settles directly.
            approve: ({ chatId, approvalId, decision, scope }) =>
              streams.respondApprovalFromHost(chatId, approvalId, decision, scope) ||
              llmClient.approveAsHost(approvalId, decision, scope ? { scope } : undefined),
            answer: ({ promptId, response }) => {
              const outcome = llmClient.answerQuestionnaireAsHost(promptId, response);
              if (outcome !== "rejected") streams.retireQuestionSettledByHost(promptId);
              return outcome;
            },
            admitInput: (input) => llmClient.admitChatRunInput(input),
          },
        });
        activeHostRuns = hostRuns;
        detachHostFeed?.();
        activeHostFeed?.close();
        activeInboxHints?.close();
        activePushAbort?.abort();
        activePush?.dispose();
        setBotDeliveryPushSink(undefined);
        const buildPushService = (signal: AbortSignal): PushService =>
          createPushService({
            registry: state,
            sender: createPushSender({
              origin: AIDEN_PUSH_RELAY_ORIGIN,
              fetch: globalThis.fetch,
              env: process.env,
              signal,
            }),
            onLog: (phase) => logger.warn("aiden-remote", phase),
          });
        let pushAbort = new AbortController();
        let pushService = buildPushService(pushAbort.signal);
        let pushDisposed = false;
        activePushAbort = pushAbort;
        activePush = pushService;
        const pushFacade: Pick<
          PushService,
          | "isConfigured"
          | "sendTest"
          | "registerLiveActivity"
          | "removeLiveActivity"
          | "revokeDevice"
        > = {
          isConfigured: () => pushService.isConfigured(),
          sendTest: (deviceId, id) => pushService.sendTest(deviceId, id),
          registerLiveActivity: (deviceId, runId, token) =>
            pushService.registerLiveActivity(deviceId, runId, token),
          removeLiveActivity: (deviceId, runId) => pushService.removeLiveActivity(deviceId, runId),
          revokeDevice: (deviceId) => pushService.revokeDevice(deviceId),
        };
        const attachPushDeliverySink = () => {
          setBotDeliveryPushSink((row) => {
            if (row.quiet) return;
            void botStore
              .get(row.botId)
              .then((bot) => {
                if (!bot) return;
                if (row.class === "issue") {
                  const reminder = row.title.startsWith("Reminder:");
                  const event = eventForBotIssue({
                    id: row.id,
                    botId: row.botId,
                    botName: bot.name,
                    body: row.body,
                    asking: !row.quiet,
                    reminder,
                    ...(row.requiredCapability
                      ? { requiredCapability: row.requiredCapability }
                      : {}),
                    instanceId,
                  });
                  if (event) return pushService.notify(event);
                } else if (row.class === "routine_result" || row.class === "digest") {
                  const event = eventForBotRoutineDelivery({
                    id: row.id,
                    botId: row.botId,
                    botName: bot.name,
                    routineName: row.title,
                    body: row.body,
                    ...(row.status ? { status: row.status } : {}),
                    quiet: row.quiet,
                    instanceId,
                  });
                  if (event) return pushService.notify(event);
                }
                return undefined;
              })
              .catch(() => undefined);
          });
        };
        const resumePush = () => {
          if (pushDisposed) {
            pushAbort = new AbortController();
            pushService = buildPushService(pushAbort.signal);
            pushDisposed = false;
            activePushAbort = pushAbort;
            activePush = pushService;
          }
          attachPushDeliverySink();
        };
        resumeActivePush = resumePush;
        const isEphemeralOnlyNoWorkspace = async (workspace: {
          id: string;
          noWorkspace?: boolean;
        }): Promise<boolean> => {
          if (workspace.noWorkspace !== true || workspace.id === "default") return false;
          const wsChats = await chatStore.list(workspace.id);
          return wsChats.length > 0 && wsChats.every((meta) => meta.ephemeral === true);
        };
        const listRemoteVisibleWorkspaces = async () =>
          filterRemoteVisibleWorkspaces(await workspaceApplicationService.list(), () =>
            chatStore.list(),
          );
        const botSignalsCache = createHostFeedBotSignalsCache({
          summary: async (botId) => {
            const { botLiveProjection } = await import("./bot-runtime/bot-session-main.js");
            return botLiveProjection().summary(botId);
          },
        });
        const hostFeed = new AidenRemoteHostFeedService({
          now: Date.now,
          attentionSummary: (runId) => {
            const run = hostRunRegistry.summary(runId);
            return run ? liveRunAttention(run.chatId, hostRunRegistry)?.summary : undefined;
          },
          liveRuns: () => hostRunRegistry.list(),
          source: createAidenRemoteHostFeedSource({
            chats,
            listWorkspaces: listRemoteVisibleWorkspaces,
            approvalMode: async () => effectiveApprovalMode(await configStore.getSettings(), true),
            repositoryIdentity: gitCachedRepositoryIdentity,
            ...(bots ? { listBots: () => bots.list() } : {}),
            // The same summary this Mac's own Bots list reads (revision 66), kept per
            // Bot until that Bot's own `bots:changed` or `bots:attention` arrives, so
            // a chat or workspace change opens no Bot conversation.
            botSignals: (botRows) => botSignalsCache.signals(botRows),
          }),
        });
        activeHostFeed = hostFeed;
        const seedInboxHintBaselineRef: { current?: () => void } = {};
        const inboxHints = new AidenRemoteInboxHintService({
          onSubscribe: () => seedInboxHintBaselineRef.current?.(),
        });
        activeInboxHints = inboxHints;
        const inboxHintTracker = createAidenRemoteInboxHintTracker(inboxHints, chats);
        seedInboxHintBaselineRef.current = () => {
          void inboxHintTracker.seedBaseline();
        };
        const hostFeedChannels = new Set([
          "chats:changed",
          "chats:metadata-updated",
          "chats:activity-changed",
          "chats:read-markers-changed",
          "chats:triage-changed",
          "chats:fork-summary-changed",
          "workspaces:changed",
          "bots:changed",
          // A Bot's wait began or ended: its row's `needsYou` changed (revision 52).
          "bots:attention",
        ]);
        const chatHintChannels = new Set([
          "chats:changed",
          "chats:metadata-updated",
          "chats:activity-changed",
          "chats:read-markers-changed",
          "chats:triage-changed",
          "chats:fork-summary-changed",
        ]);
        const botHintChannels = new Set([
          "bots:changed",
          "bots:attention",
          "botComputers:changed",
          "bots:memory:changed",
        ]);
        const workspaceHintChannels = new Set([
          "workspaces:changed",
          "workspaces:artifacts-changed",
        ]);
        const modelHintChannels = new Set([
          "app:config-externally-changed",
          "providers:auth:done",
          "providers:auth:status-changed",
          "providers:harness:changed",
          "settings:new-chat-model-changed",
        ]);
        const detachers = [
          onBroadcast((channel, botId) => {
            if (channel === "bots:changed" || channel === "bots:attention")
              botSignalsCache.invalidate(botId);
            if (hostFeedChannels.has(channel)) hostFeed.invalidate();
            if (chatHintChannels.has(channel)) void inboxHintTracker.noteChatsChanged();
            if (botHintChannels.has(channel)) inboxHints.notify("bots");
            if (channel === "bots:changed" || channel === "bots:attention")
              inboxHints.notify("routine_feed");
            if (workspaceHintChannels.has(channel)) inboxHints.notify("workspaces");
            if (modelHintChannels.has(channel)) inboxHints.notify("models");
            if (channel === "schedule:updated") inboxHints.notify("schedules");
            if (channel === "schedule:keep-awake-changed") inboxHints.notify("keep_awake");
          }),
          chatStore.onIndexChanged(() => {
            hostFeed.invalidate();
            void inboxHintTracker.noteChatsChanged();
          }),
          configStore.onWorkspacesChanged(() => {
            hostFeed.invalidate();
            inboxHints.notify("workspaces");
          }),
          hostRunRegistry.onChange((summary, removed) => {
            hostFeed.noteRun(summary, removed);
            void inboxHintTracker.noteRunChanged(summary.chatId, removed);
            let cachedFeed:
              | Promise<{
                  summaries: { id: string; title: string }[];
                  botChatIds: ReadonlySet<string>;
                }>
              | undefined;
            const loadFeed = () => (cachedFeed ??= chats.hostFeedChats());
            void pushService
              .noteRunChange(summary, removed, {
                instanceId,
                chatAllowed: async (chatId) => {
                  const feed = await loadFeed();
                  if (feed.botChatIds.has(chatId)) return false;
                  return feed.summaries.some((entry) => entry.id === chatId);
                },
                chatTitle: async (chatId) => {
                  const feed = await loadFeed();
                  return feed.summaries.find((entry) => entry.id === chatId)?.title ?? "Aiden";
                },
                prompt: (id) => hostRunRegistry.pendingPrompt(id),
              })
              .catch(() => undefined);
          }),
          botHandoffs.onChange((botId) => {
            const pending = botHandoffs.pending(botId);
            if (pending.length === 0) return;
            void botStore
              .get(botId)
              .then(async (bot) => {
                if (!bot) return;
                for (const item of pending) {
                  await pushService.notify(
                    eventForBotHandoff({
                      botId,
                      botName: bot.name,
                      waitId: item.waitId,
                      instanceId,
                    }),
                  );
                }
              })
              .catch(() => undefined);
          }),
          () => setBotDeliveryPushSink(undefined),
        ];
        attachPushDeliverySink();
        detachHostFeed = () => {
          for (const detach of detachers) detach();
        };
        const providers = new AidenRemoteProviderService({
          get: (id) => configStore.getProvider(id),
          save: saveProviderWithCredentialRotation,
          recoverCredential: async (provider) => {
            await reconcilePendingProviderCredentialRotation();
            return Boolean(
              await secrets.getProviderKey(
                provider.id,
                JSON.stringify(providerConnectionSnapshot(provider)),
              ),
            );
          },
          changed: () => ipcMain.broadcast("app:config-externally-changed", {}),
        });
        const memorySettings = new AidenRemoteMemorySettingsService(
          configStore,
          publishAppControlsChanged,
        );
        // Revision 61 (`approvals:settings`): the desktop's own mode save path and rules page.
        const approvalSettings = new AidenRemoteApprovalSettingsService({
          readMode: async () => {
            const usable = (await listConfiguredProviders()).some(
              (provider) => provider.models.length > 0 && (provider.hasKey || !provider.needsKey),
            );
            return {
              mode: effectiveApprovalMode(await configStore.getSettings(), usable),
              autoAvailable: usable,
            };
          },
          writeMode: async (mode) => {
            const before = (await configStore.getSettings()).approvalMode;
            const patch = { approvalMode: mode };
            const saved = await configStore.setSettings(patch);
            await applySettingsEffects(saved, patch);
            reportApprovalModeChanged("global", before, saved.approvalMode);
            publishAppControlsChanged();
          },
          rules: {
            list: async () =>
              (await import("./approval-rules/rules-page-main.js")).approvalRulesPage().list(),
            picker: async () =>
              (await import("./approval-rules/rules-page-main.js")).approvalRulesPage().picker(),
            add: async (input) =>
              (await import("./approval-rules/rules-page-main.js")).approvalRulesPage().add(input),
            change: async (input) =>
              (await import("./approval-rules/rules-page-main.js"))
                .approvalRulesPage()
                .change(input),
            remove: async (ref) =>
              (await import("./approval-rules/rules-page-main.js")).approvalRulesPage().remove(ref),
          },
          log: (message, error) => logger.warn("aiden-remote", message, error),
        });
        const speech = new AidenRemoteSpeechService();
        activeReadAloud?.close();
        const readAloud = new AidenRemoteTtsService(ttsService);
        activeReadAloud = readAloud;
        // Revision 72: calls from a paired phone, held with this computer's Google key.
        activeLiveVoice?.close();
        const liveVoice = createDesktopLiveVoiceService() ?? undefined;
        activeLiveVoice = liveVoice;
        return {
          instanceId,
          workspaceBrowser,
          chats,
          models,
          streams,
          chatProgress,
          files,
          git,
          schedules,
          appControls: remoteAppControls,
          appProposals: remoteAppProposals,
          providers,
          memorySettings,
          approvalSettings,
          spending: new AidenRemoteSpendingService({
            spending,
            requireBot: async (botId) => {
              if (!bots)
                throw new AidenRemoteServiceError("not_found", "This Bot no longer exists.", 404);
              await bots.bot(botId);
            },
          }),
          // Background jobs run on the Mac and Linux desktop; phones list and stop them.
          ...(hostPlatformCapabilities().backgroundJobs
            ? {
                backgroundJobs: new AidenRemoteBackgroundJobService({
                  list: (chatId) => backgroundJobs.list(chatId),
                  stop: (chatId, jobId) => backgroundJobs.stop(chatId, jobId, "person"),
                }),
              }
            : {}),
          usage: usageStore,
          speech,
          readAloud,
          ...(liveVoice ? { liveVoice } : {}),
          ...(await electronConnectorWatchRemotePorts(
            { bots: botsSupported },
            async () => (await import("./bot-routine-events/sources-main.js")).botConnectorWatches,
          )),
          ...(botsSupported
            ? {
                botFiles,
                bots,
                botSessions,
                // Revision 68 (`bot:needs-you`): the same signal this Mac's own Bot rows, the host feed
                // and the Dock badge use, read without the transcript.
                botNeedsYou: async (botIds: readonly string[]) => {
                  if (botIds.length === 0) return new Set();
                  await ensureBotApplicationStarted();
                  const { botLiveProjection } = await import("./bot-runtime/bot-session-main.js");
                  const live = botLiveProjection();
                  const waiting = await mapWithConcurrency(botIds, 4, async (botId) =>
                    (await live.needsYou(botId).catch(() => false)) ? botId : null,
                  );
                  return new Set(waiting.filter((botId): botId is string => botId !== null));
                },
                // Revision 71 (`bot:last-active`): the sidebar row's recency, read from the same summary.
                botRecency: async (botIds: readonly string[]) => {
                  if (botIds.length === 0) return new Map();
                  await ensureBotApplicationStarted();
                  const { botLiveProjection } = await import("./bot-runtime/bot-session-main.js");
                  const live = botLiveProjection();
                  const rows = await mapWithConcurrency(botIds, 4, async (botId) => {
                    const summary = await live.summary(botId).catch(() => null);
                    if (!summary) return null;
                    const recency: AidenRemoteBotRecency = {
                      ...(summary.updatedAt !== null ? { lastActiveAt: summary.updatedAt } : {}),
                      ...(summary.lastTurnEnd ? { lastTurnEnd: summary.lastTurnEnd } : {}),
                    };
                    return [botId, recency] as const;
                  });
                  return new Map(
                    rows.filter(
                      (row): row is readonly [string, AidenRemoteBotRecency] => row !== null,
                    ),
                  );
                },
                botOpenWork: (await import("./bot-open-work/service-main.js")).botOpenWork,
                botRoutineModels: {
                  ...(await import("./bot-routine-models-main.js")).botRoutineModels,
                  resumeStatus: async (botId: string) => {
                    await ensureBotApplicationStarted();
                    return (
                      await (await import("./bot-runtime/bot-session-main.js")).botSessionRuntime()
                    ).executionResumeStatus(botId);
                  },
                },
                botPeers: (await import("./bot-peers/service-main.js")).botPeers,
                botAllowed,
              }
            : {}),
          hostFeed,
          inboxHints,
          push: pushFacade,
          hostRuns,
          // Revision 71: a workspace's saved pages, opened on phones as read-only snapshots.
          workspaceArtifacts: new AidenRemoteWorkspaceArtifactService({
            list: async (workspaceId) =>
              (await import("./workspace-artifacts/main.js")).workspaceArtifactStore.list(
                workspaceId,
              ),
            ...(visualViewerInstalled()
              ? {
                  render: async (source: VisualViewerSource, appearance: VisualViewerAppearance) =>
                    buildVisualViewerDocument(
                      source,
                      appearance,
                      await loadVisualViewerBundle(),
                      await loadVisualViewerLibraries(),
                    ),
                }
              : {}),
          }),
          settle: () => {
            readAloud.suspend();
            liveVoice?.endAll();
            inboxHints.disconnectAll();
            setBotDeliveryPushSink(undefined);
            pushDisposed = true;
            pushAbort.abort();
            pushService.dispose();
            return streams.settlePersistence();
          },
          workspaces: new AidenRemoteWorkspaceService({
            clone: workspaceIntakeService.clone,
            application: workspaceApplicationService,
            browser: workspaceBrowser,
            idempotency,
            persistIdempotency: (snapshot) => operationStore.save(snapshot),
            notifyChanged: () => ipcMain.broadcast("workspaces:changed", {}),
            approvalMode: async () => effectiveApprovalMode(await configStore.getSettings(), true),
            isWorkspaceHidden: isEphemeralOnlyNoWorkspace,
            filterVisibleWorkspaces: (workspaces) =>
              filterRemoteVisibleWorkspaces(workspaces, () => chatStore.list()),
            gitSummaries: new AidenRemoteWorkspaceGitCache({ read: gitWorkspaceSummary }),
          }),
        };
      });
      api.readAloud.resume();
      resumeActivePush?.();
      return api;
    }),
    loadTlsIdentity: () =>
      loadOrCreateAidenRemoteTlsIdentity({
        directory: path.join(userData, "aiden-remote-identity"),
        hostnames: lanHostnames.certificate,
      }),
    log: writeRemoteLog,
  });
  const mcpProvenance = aidenMcpProvenanceLog;
  const mcpTools = new AidenMcpToolRunner({
    services: async () => {
      const api = await remoteWorkspaceApi?.((await state.hostIdentity()).instanceId);
      if (!api) throw new Error("Aiden's chat services are unavailable.");
      return api;
    },
    acquireAuthorization: (appId, tracksMutationDrain) =>
      state.acquireDeviceAuthorization(appId, tracksMutationDrain),
    recordProvenance: (chatId, provenance) => mcpProvenance.record(chatId, provenance),
    appVersion: app.getVersion(),
    hostName: async () => (await state.hostIdentity()).displayName,
  });
  const mcp = new AidenMcpHost({
    state,
    tools: mcpTools,
    supported: () => hostPlatformCapabilities().mcpServer,
    defaultPort:
      runtimeProfile.id === "development" ? AIDEN_MCP_DEVELOPMENT_PORT : AIDEN_MCP_PRODUCTION_PORT,
    revokeDevice: (appId) => revokeDevice(appId, "when-available"),
    appVersion: app.getVersion(),
    // Category-only: never a credential, app name, chat or path.
    log: (event, details) => logger.info("aiden-mcp", event, details ?? {}),
  });
  const runtime: AidenRemoteRuntime = {
    service,
    state,
    approvedRoots: new AidenRemoteApprovedRootService(state),
    mcp,
    mcpProvenance,
    chatServices: async () => {
      const api = await remoteWorkspaceApi?.((await state.hostIdentity()).instanceId);
      if (!api) throw new Error("Aiden's chat services are unavailable.");
      return api;
    },
    revokeDevice,
    // A phone turn's card first, then the card of an owed turn no window owns.
    pendingApprovalForChat: (chatId) =>
      activeStreams?.pendingApprovalForChat(chatId) ?? llmClient.pendingOwedTurnApproval(chatId),
    pendingQuestionForChat: (chatId) =>
      activeStreams?.pendingQuestionForChat(chatId) ?? llmClient.pendingOwedTurnQuestion(chatId),
    respondQuestionFromHost: (chatId, promptId, response) =>
      activeStreams?.respondQuestionFromHost(chatId, promptId, response) ||
      llmClient.answerOwedTurnQuestion(chatId, promptId, response),
    respondApprovalFromHost: (chatId, approvalId, decision, scope) =>
      activeStreams?.respondApprovalFromHost(chatId, approvalId, decision, scope) ||
      llmClient.decideOwedTurnApproval(chatId, approvalId, decision, scope),
  };
  activeRuntime = runtime;
  return runtime;
}

export function getAidenRemoteService(): Promise<AidenRemoteService> {
  runtimePromise ??= createRuntime();
  return runtimePromise.then((runtime) => runtime.service);
}

export function getAidenRemoteRuntime(): Promise<AidenRemoteRuntime> {
  runtimePromise ??= createRuntime();
  return runtimePromise;
}

export function aidenRemoteServiceKeepsApplicationAlive(): boolean {
  return activeRuntime?.service.keepsApplicationAlive() === true;
}

export async function initializeAidenRemoteService(): Promise<void> {
  const runtime = await getAidenRemoteRuntime();
  // The MCP server is off by default and independent of Remote Access; a
  // failure to bind is reported in its status, never thrown into startup.
  void runtime.mcp.initialize().catch(() => logger.warn("aiden-mcp", "initialize-failed", {}));
  await runtime.service.initialize();
}

export async function stopAidenRemoteServiceAndSettle(): Promise<void> {
  const runtime = await runtimePromise;
  await runtime?.mcp.stop();
  await runtime?.service.stopAndSettle();
}

/** Main-process controls for Aiden's MCP server, behind Settings → Connections → Apps using Aiden. */
export async function aidenMcpServerStatus(): Promise<AidenMcpServerStatus> {
  return (await getAidenRemoteRuntime()).mcp.status();
}

export async function setAidenMcpServerEnabled(enabled: boolean): Promise<AidenMcpServerStatus> {
  return (await getAidenRemoteRuntime()).mcp.setEnabled(enabled);
}

export async function issueAidenMcpApp(input: {
  name: string;
  access: AidenRemoteAgentAccess;
}): Promise<{ credential: string; app: AidenRemoteAgentAppProjection }> {
  return (await getAidenRemoteRuntime()).mcp.issueApp(input);
}

export async function listAidenMcpApps(): Promise<AidenRemoteAgentAppProjection[]> {
  return (await getAidenRemoteRuntime()).mcp.listApps();
}

export async function revokeAidenMcpApp(appId: string): Promise<boolean> {
  return (await getAidenRemoteRuntime()).mcp.revokeApp(appId);
}

export { aidenMcpChatProvenance };

/** The chat and stream services `child_chats` runs started chats through. */
export async function aidenChatOrchestrationServices() {
  return (await getAidenRemoteRuntime()).chatServices();
}

/** This computer's name as the person sees it, for "approve in Aiden on …". */
export async function aidenHostDisplayName(): Promise<string> {
  return (await (await getAidenRemoteRuntime()).state.hostIdentity()).displayName;
}

import { registerLoadedSubsystem } from "../loaded-subsystems.js";
registerLoadedSubsystem("aidenRemote", {
  aidenRemoteServiceKeepsApplicationAlive,
  stopAidenRemoteServiceAndSettle,
});
