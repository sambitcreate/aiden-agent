import {
  parseBotRoutineModelDirectory,
  type BotRoutineModelDirectory,
} from "../../renderer/shared/bot-routine-model-directory.js";
import { isRecord } from "../shared/guards.js";
import { isChatAudience } from "./chat-orchestration/audience.js";
import {
  parseBotExecutionResumeStatus,
  type BotExecutionResumeStatus,
} from "../../renderer/shared/bot-execution-resume.js";
import {
  parseBotRoutineModelSettings,
  parseBotRoutineModelCatalog,
  parseBotRoutineModelResult,
  parseBotRoutineModelRuns,
  parseBotRoutineModelSave,
} from "../../renderer/shared/bot-routine-models.js";
import {
  BOT_PEER_LIMITS,
  parseBotPeerSettings,
  parseBotPeerCatalog,
  parseBotPeerMutation,
  parseBotPeerMutationResult,
  parseBotPeerExchangeList,
  parseBotPeerExchangeDetail,
  parseBotPeerStopMutation,
  parseBotPeerStopResult,
  parseBotPeerEvidence,
} from "../../renderer/shared/bot-peers.js";
import type { BotPeerOwnerService } from "./bot-peers/service-main.js";
import {
  projectRemoteBotOpenWork,
  projectRemoteBotOpenWorkResult,
  remoteBotOpenWorkMutationVisible,
} from "./aiden-remote-bot-open-work.js";
import type { createBotRoutineModelService } from "./bot-routine-models.js";
import {
  parseBotOpenWorkMutation,
  type BotOpenWorkMutation,
  type BotOpenWorkSnapshot,
  type BotOpenWorkResult,
  type BotOpenWorkEvidence,
} from "../../renderer/shared/bot-open-work.js";
import type { BotConnectorWatchService } from "./bot-routine-events/connector-service.js";
import { BotConnectorWatchError, connectorFields } from "./bot-routine-events/connector-service.js";
import type { AidenRemoteBotAllowList } from "./aiden-remote-bot-allowed.js";
import { PEER_PROJECT_CLONE_FEATURE } from "../../renderer/shared/peer-project-clone.js";
import type { remoteAppControls } from "./aiden-remote-app-controls.js";
import type { remoteAppProposals } from "./aiden-remote-app-proposals.js";
import type { AidenRemoteBotSessionService } from "./aiden-remote-bot-session.js";
import {
  projectBotDetailForAudience,
  projectBotSummaryForAudience,
} from "./aiden-remote-bot-handoffs.js";
import { projectBotSummaryIssuesForAudience } from "./aiden-remote-bot-issues.js";
import {
  AIDEN_REMOTE_PROVIDER_CREATE_FEATURE,
  type AidenRemoteProviderService,
} from "./aiden-remote-providers.js";
import { AidenRemoteTtsService, REMOTE_TTS_FEATURE } from "./aiden-remote-tts.js";
import { allowLongUpload } from "./http-server-guards.js";
import { createHash, randomBytes } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";
import type { Duplex } from "node:stream";
import { createGzip } from "node:zlib";
import {
  parseRemoteToolApprovalScope,
  type ToolApprovalScope,
} from "../../renderer/shared/tool-approval-scope.js";
import { VISUAL_VIEWER_CSP } from "../../renderer/shared/visual-viewer.js";
import {
  parseVisualViewerQuery,
  visualViewerDocumentEtag,
  type VisualViewerAppearance,
} from "./visual-viewer-document.js";
import {
  AIDEN_REMOTE_BASE_PATH,
  AIDEN_REMOTE_BOT_CAPABILITIES,
  AIDEN_REMOTE_LEGACY_CAPABILITIES,
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  AIDEN_REMOTE_PROGRESS_CAPABILITIES,
  AIDEN_REMOTE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_HOST_CAPABILITIES,
  AIDEN_REMOTE_PHONE_RUN_CAPABILITIES,
  AIDEN_REMOTE_PHONE_RUN_CONTROL_FEATURE,
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT,
  AIDEN_REMOTE_CHAT_SUMMARY_FEATURE,
  AIDEN_REMOTE_CHAT_READ_STATE_FEATURE,
  AIDEN_REMOTE_CHAT_TRIAGE_FEATURE,
  AIDEN_REMOTE_INBOX_SIGNALS_FEATURE,
  AIDEN_REMOTE_BOT_CONNECTION_REQUESTS_FEATURE,
  AIDEN_REMOTE_BOT_DELETE_FEATURE,
  AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE,
  AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES,
  AIDEN_REMOTE_BOT_PRESETS_FEATURE,
  AIDEN_REMOTE_BOT_ROUTINES_FEATURE,
  AIDEN_REMOTE_BOT_MEMORY_FEATURE,
  AIDEN_REMOTE_BOT_PROACTIVE_FEATURE,
  AIDEN_REMOTE_BOT_ACTIVITY_CAPABILITIES,
  AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES,
  parseAidenRemoteBotIdentityPatchRequest,
  parseAidenRemoteBotMessagingSettings,
  AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  AIDEN_REMOTE_BOT_ACCESS_REQUEST_CAPABILITIES,
  AIDEN_REMOTE_BOT_PLAN_CAPABILITIES,
  AIDEN_REMOTE_BOT_ALLOWED_CAPABILITIES,
  parseAidenRemoteBotAllowedCursor,
  AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
  AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  AIDEN_REMOTE_BOT_WATCH_CAPABILITIES,
  AIDEN_REMOTE_BOT_OPEN_WORK_CAPABILITIES,
  AIDEN_REMOTE_BOT_ROUTINE_MODEL_CAPABILITIES,
  AIDEN_REMOTE_BOT_PEER_CAPABILITIES,
  AIDEN_REMOTE_BOT_NEEDS_YOU_CAPABILITIES,
  AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
  AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
  aidenRemoteServerHost,
  type AidenRemoteBotRecency,
  type AidenRemoteServerHost,
  type AidenRemoteServerHostKind,
  AIDEN_REMOTE_BOT_ACTIVITY_FEATURE,
  AIDEN_REMOTE_BOT_ATTACHMENTS_FEATURE,
  AIDEN_REMOTE_BOT_CARD_CAPABILITIES,
  AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
  AIDEN_REMOTE_APPROVAL_CARD_CAPABILITIES,
  AIDEN_REMOTE_APPROVAL_SETTINGS_CAPABILITIES,
  AIDEN_REMOTE_BOT_SETTINGS_CHANGE_CAPABILITIES,
  AIDEN_REMOTE_BOT_SUGGESTION_CAPABILITIES,
  AIDEN_REMOTE_BOT_TEMPLATE_CAPABILITIES,
  AIDEN_REMOTE_CHAT_JOB_CAPABILITIES,
  AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES,
  AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES,
  AIDEN_REMOTE_MAX_ENCODED_ATTACHMENT_NAME,
  AIDEN_REMOTE_CHAT_NEW_WORKTREE_CAPABILITIES,
  AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES,
  AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES,
  AIDEN_REMOTE_APPROVAL_PLAIN_WORDS_CAPABILITIES,
  AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES,
  AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES,
  AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES,
  AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES,
  AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES,
  AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES,
  AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES,
  AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES,
  AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES,
  AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES,
  AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES,
  AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES,
  AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
  AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
  AIDEN_REMOTE_APP_PROPOSALS_CAPABILITIES,
  AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES,
  parseAidenRemotePushRegistration,
  parseAidenRemoteLiveActivityToken,
  parseAidenRemoteAgentSteerRequest,
  parseAidenRemoteAgentDiscardWorktreeRequest,
  parseAidenRemoteAgentQuestionAnswerRequest,
  AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH,
  AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT,
  AIDEN_REMOTE_CHAT_TASKS_FEATURE,
  AIDEN_REMOTE_CHAT_AGENTS_FEATURE,
  AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE,
  AIDEN_REMOTE_CHAT_RUN_INPUT_FEATURE,
  AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE,
  AIDEN_REMOTE_CHAT_SKILLS_FEATURE,
  AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_DEFAULT_LIMIT,
  AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_FEATURE,
  AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_METADATA_FEATURE,
  AIDEN_REMOTE_CHAT_FORK_FEATURE,
  AIDEN_REMOTE_CHAT_FORK_SUMMARY_FEATURE,
  AIDEN_REMOTE_CHAT_VISUALS_FEATURE,
  AIDEN_REMOTE_CHAT_VISUAL_VIEWER_FEATURE,
  AIDEN_REMOTE_CHAT_BROWSER_RECORDINGS_FEATURE,
  AIDEN_REMOTE_CHAT_CONTEXT_PRESSURE_FEATURE,
  AIDEN_REMOTE_CONTEXT_MODEL_ID,
  AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT,
  AIDEN_REMOTE_CONTRACT_REVISION,
  AIDEN_REMOTE_HOST_EVENTS_FEATURE,
  AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE,
  AIDEN_REMOTE_RUN_CONTROL_FEATURE,
  AIDEN_REMOTE_RUN_STREAMS_FEATURE,
  AIDEN_REMOTE_SPEECH_REQUEST_GZIP_FEATURE,
  AIDEN_REMOTE_SPENDING_LIMITS_FEATURE,
  parseAidenRemoteBotConversationQuery,
  parseAidenRemoteDeviceCapabilitiesUpdateRequest,
  parseAidenRemoteJson,
  parseAidenRemoteQuestionRespondRequest,
  type AidenRemoteBotDetail,
  type AidenRemoteBotSummary,
  type AidenRemoteCapability,
  type AidenRemoteProgressCapability,
  type AidenRemoteBotConversationQuery,
  type AidenRemoteChatAgentRoster,
  type AidenRemoteChatTaskProgress,
  type AidenRemoteErrorEnvelope,
  type AidenRemoteEventLoopStall,
  type AidenRemoteHostCapability,
  type AidenRemoteHostPlatform,
} from "./aiden-remote-protocol.js";
import type { PushService } from "./push/push-service.js";
import { pushPairingTag } from "./push/push-seal.js";
import type { AidenRemoteHostRunService } from "./aiden-remote-host-runs.js";
import type { AidenRemoteHostFeedService } from "./aiden-remote-host-feed.js";
import type { AidenRemoteInboxHintService } from "./aiden-remote-inbox-hints.js";
import { AidenRemoteServiceError, asAidenRemoteServiceError } from "./aiden-remote-errors.js";
import type { AidenRemotePairingService } from "./aiden-remote-pairing.js";
import type { AidenRemotePairingRequestService } from "./aiden-remote-pairing-requests.js";
import { AIDEN_PAIRING_REQUEST_ID_PATTERN } from "./aiden-remote-sealed-envelope.js";
import type {
  AidenRemoteAuthenticatedDevice,
  AidenRemoteConnectionMode,
  AidenRemoteStateRegistry,
} from "./aiden-remote-state.js";
import {
  mayHoldMobileSimulatorCapabilities,
  normalizeAidenRemoteDisplayName,
} from "./aiden-remote-state.js";
import type { AidenRemoteWorkspaceBrowserService } from "./aiden-remote-workspace-browser.js";
import type { AidenRemoteWorkspaceService } from "./aiden-remote-workspaces.js";
import type { AidenRemoteWorkspaceArtifactService } from "./aiden-remote-workspace-artifacts.js";
import {
  ifNoneMatchSatisfied,
  type AidenRemoteChatClassification,
  type AidenRemoteChatService,
} from "./aiden-remote-chats.js";
import type { AidenRemoteModelService } from "./aiden-remote-models.js";
import type { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import type { AidenRemoteFileService } from "./aiden-remote-files.js";
import type { AidenRemoteBotFileService } from "./aiden-remote-bot-files.js";
import type { AidenRemoteGitService } from "./aiden-remote-git.js";
import type { AidenRemoteScheduleService } from "./aiden-remote-schedules.js";
import type { AidenRemoteMemorySettingsService } from "./aiden-remote-memory-settings.js";
import type { AidenRemoteSpendingService } from "./aiden-remote-spending.js";
import type { AidenRemoteLiveVoiceService } from "./aiden-remote-live-voice.js";
import {
  AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES,
  AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES,
} from "./aiden-remote-live-voice-protocol.js";
import type { AidenRemoteBackgroundJobService } from "./aiden-remote-background-jobs.js";
import type { AidenRemoteBotService } from "./aiden-remote-bots.js";
import type { AidenRemoteApprovalSettingsService } from "./aiden-remote-approval-settings.js";
import type { UsageDateRange, UsageSummary } from "./types.js";
import { MAX_AIDEN_REMOTE_ATTACHMENT_REQUEST_BYTES } from "./aiden-remote-attachments.js";
import { MAX_IMAGE_BYTES } from "./attachments.js";
import type { AidenRemoteSpeechService } from "./aiden-remote-speech.js";
import {
  AIDEN_REMOTE_SIMULATOR_HUB_PREFIX,
  simulatorsUnavailable,
  type AidenRemoteSimulatorRelay,
} from "./aiden-remote-simulators.js";
import { refuseUpgrade } from "./devices/device-hub-proxy.js";
import {
  AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES,
  decodeAidenRemoteSpeechGzip,
} from "./aiden-remote-speech-codec.js";
import {} from "../../renderer/shared/bot-capabilities.js";
const MAX_REQUEST_BODY_BYTES = 1_048_576;
const MAX_FILE_REQUEST_BODY_BYTES = 6 * 1_048_576;
const MAX_REQUEST_URL_LENGTH = 2_048;
export interface AidenRemoteServerProjection {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  instanceId: string;
  name: string;
  appVersion: string;
  /** Authenticated device grants. This field is retained for strict v1 clients. */
  capabilities: AidenRemoteCapability[];
  /** Server-supported inventory, emitted only after an additive vocabulary opt-in. */
  serverCapabilities?: AidenRemoteCapability[];
  /** Presentation-only label currently stored for the authenticated device. */
  deviceName?: string;
  connectionMode: AidenRemoteConnectionMode;
  minimumClientVersion?: string;
  features: string[];
  serverTime: string;
  /** Revision 71: which operating system and which Aiden (the app or `aiden serve`) answers. */
  host: AidenRemoteServerHost;
  peerRoutes?: import("./peer-transport.js").PeerTrust[];
}

type AidenRemoteRouterAuthenticatedDevice = Omit<
  AidenRemoteAuthenticatedDevice,
  "acceptsBotCapabilities" | "acceptsProgressCapabilities" | "name" | "type"
> & {
  /** Omitted by legacy dependency adapters and treated as a non-desktop device. */
  type?: AidenRemoteAuthenticatedDevice["type"];
  /** Omitted by legacy dependency adapters and treated as not negotiated. */
  acceptsBotCapabilities?: boolean;
  /** Omitted by legacy dependency adapters and treated as not negotiated. */
  acceptsProgressCapabilities?: boolean;
  /** Omitted by legacy dependency adapters. */
  name?: string;
};

type AidenRemoteRouterDeviceRegistry = {
  authenticate(credential: string): Promise<AidenRemoteRouterAuthenticatedDevice | null>;
  getAuthenticatedDevice?(deviceId: string): Promise<AidenRemoteRouterAuthenticatedDevice | null>;
  acquireDeviceAuthorization: AidenRemoteStateRegistry["acquireDeviceAuthorization"];
  updateDeviceName?: AidenRemoteStateRegistry["updateDeviceName"];
  upgradeDeviceCapabilities?: AidenRemoteStateRegistry["upgradeDeviceCapabilities"];
  setDevicePush?: AidenRemoteStateRegistry["setDevicePush"];
  clearDevicePush?: AidenRemoteStateRegistry["clearDevicePush"];
  listPushDevices?: AidenRemoteStateRegistry["listPushDevices"];
};

export interface AidenRemoteRouterDependencies {
  /**
   * A Bot event routine's link (spec 2026-10-27 §6 P1). Unauthenticated
   * except for the token in the path; absent, the route is `not_found`.
   */
  botRoutineWebhook?(request: {
    token: string;
    contentType?: string;
    body: Uint8Array;
  }): Promise<{ status: number }>;
  /**
   * Chat tasks' links (`POST /hooks/tasks/{token}`): `admit` runs before the
   * body is read (404, 429, 415), `deliver` gets the body and the header the
   * link's signature comes in, and `tooLarge` answers a body over the limit
   * (413) so the call does not keep its place in the link's capacity.
   */
  taskTriggerWebhook?: {
    admit(request: {
      token: string;
      contentType?: string;
    }): Promise<
      { status: number } | { accept: true; admission?: string; signatureHeader?: string }
    >;
    tooLarge(request: { token: string; admission?: string }): Promise<{ status: number }>;
    deliver(request: {
      token: string;
      admission?: string;
      contentType?: string;
      signature?: string;
      body: Uint8Array;
    }): Promise<{ status: number }>;
  };
  instanceId: string;
  displayName(): string;
  appVersion: string;
  /** Trust material disclosed only after authentication by a paired desktop. */
  peerRoutes?(): Promise<import("./peer-transport.js").PeerTrust[]>;
  devices: AidenRemoteRouterDeviceRegistry;
  pairing: Pick<AidenRemotePairingService, "exchange"> &
    Partial<Pick<AidenRemotePairingService, "manualBootstrap">>;
  /**
   * Unauthenticated desktop connection requests (`pairing-requests-v1`).
   * Absent: `/pairing/requests*` is `not_found`, `/health?detail=host`
   * reports `pairingRequests: false` and `/server` omits the feature.
   */
  pairingRequests?: Pick<
    AidenRemotePairingRequestService,
    "accepting" | "create" | "reveal" | "poll" | "cancel"
  >;
  workspaces?: Pick<
    AidenRemoteWorkspaceService,
    "list" | "get" | "create" | "update" | "remove"
  > & { supportsClone?: boolean };
  workspaceBrowser?: Pick<
    AidenRemoteWorkspaceBrowserService,
    "listRoots" | "listChildren" | "createSelection"
  >;
  chats?: Pick<
    AidenRemoteChatService,
    | "list"
    | "classify"
    | "authorizeRetainedBotChat"
    | "runMutation"
    | "get"
    | "create"
    | "rename"
    | "move"
    | "remove"
    | "startTurn"
  > &
    Partial<
      Pick<
        AidenRemoteChatService,
        | "getConditional"
        | "listSummaries"
        | "uploadAttachment"
        | "removeAttachment"
        | "attachmentContent"
        | "visualDocument"
        | "supportsVisualViewer"
        | "browserRecording"
        | "supportsBrowserRecordings"
        | "chatSkillCatalog"
        | "supportsSkills"
        | "markRead"
        | "supportsReadMarkers"
        | "messagesWindow"
        | "messagesWindowConditional"
        | "fork"
        | "supportsForks"
        | "supportsForkSummaries"
        | "retryForkSummary"
        | "skipForkSummary"
        | "cancelForkSummary"
        | "contextPressure"
        | "supportsContextPressure"
        | "moveToNewWorktree"
        | "supportsNewWorktrees"
        | "supportsContinueInNewChat"
        | "supportsAgentSlider"
        | "setTriage"
        | "supportsTriage"
      >
    >;
  /**
   * Chat-scoped task/agent progress projections (Phase 2 runtime). When
   * absent, the contract routes return `not_found` and `/server` omits the
   * `chat-tasks-v1`/`chat-agents-v1` feature tokens.
   */
  chatProgress?: {
    /** Authoritative bounded task-progress snapshot for one chat. */
    taskSnapshot(deviceId: string, chatId: string): Promise<AidenRemoteChatTaskProgress>;
    /** Authoritative bounded delegated-agent roster for the chat's current turn. */
    agentRoster(
      deviceId: string,
      chatId: string,
      turnId?: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    /**
     * Stop one running delegated agent addressed by its public `agentId`
     * through the main-owned subagent control path and return the refreshed
     * current-turn roster. Absent (or `supportsAgentInterrupt === false`)
     * when the host does not wire subagent control; the route then returns
     * `not_found` and `/server` omits `chat-agent-interrupt-v1`.
     */
    interruptAgent?(
      deviceId: string,
      chatId: string,
      agentId: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    readonly supportsAgentInterrupt?: boolean;
    steerAgent?(
      deviceId: string,
      chatId: string,
      agentId: string,
      instruction: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    retryAgent?(
      deviceId: string,
      chatId: string,
      agentId: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    detachAgent?(
      deviceId: string,
      chatId: string,
      agentId: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    discardAgentWorktree?(
      deviceId: string,
      chatId: string,
      agentId: string,
      confirmed: true,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    readonly supportsAgentControl?: boolean;
    answerAgentQuestion?(
      deviceId: string,
      chatId: string,
      agentId: string,
      questionId: string,
      reply: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    readonly supportsAgentQuestions?: boolean;
    resumeWorkflow?(
      deviceId: string,
      chatId: string,
      workflowId: string,
      options?: {
        includeWorktrees?: boolean;
        includeBackground?: boolean;
        includeQuestions?: boolean;
        includeAcceptance?: boolean;
        includeCustomAgents?: boolean;
        includeUsage?: boolean;
        includeWatchdog?: boolean;
        includeWorkflows?: boolean;
        includeWorkflowResume?: boolean;
      },
    ): Promise<AidenRemoteChatAgentRoster>;
    readonly supportsWorkflowResume?: boolean;
    /**
     * Opens the resumable chat-scoped progress journal whose `streamId` is
     * the chat ID. The implementation must emit `task_update` events only
     * when `grants` contains `tasks:read` and `agents_update` events only
     * when it contains `agents:read`.
     */
    openEvents(
      deviceId: string,
      chatId: string,
      grants: ReadonlySet<AidenRemoteCapability>,
      after: number,
      response: ServerResponse,
      epoch?: string,
    ): void | Promise<void>;
  };
  models?: Pick<AidenRemoteModelService, "list">;
  streams?: Pick<
    AidenRemoteStreamService,
    | "streamChatId"
    | "status"
    | "pendingApproval"
    | "approvalRequiredCapability"
    | "cancel"
    | "respondApproval"
    | "openEvents"
  > &
    Partial<
      Pick<
        AidenRemoteStreamService,
        | "submitInput"
        | "supportsRunInput"
        | "pendingQuestion"
        | "respondQuestion"
        | "supportsQuestionPrompts"
      >
    >;
  files?: Pick<AidenRemoteFileService, "list" | "read" | "write"> &
    Partial<Pick<AidenRemoteFileService, "children" | "readByPath">>;
  botFiles?: Pick<AidenRemoteBotFileService, "list" | "read" | "write">;
  botRoutineModels?: Pick<
    ReturnType<typeof createBotRoutineModelService>,
    "read" | "catalog" | "save" | "readRuns"
  > & {
    resumeStatus(botId: string): Promise<BotExecutionResumeStatus>;
    listRoutines(botId: string): Promise<BotRoutineModelDirectory>;
  };
  botPeers?: BotPeerOwnerService & { isReady?(): boolean };
  botOpenWork?: {
    snapshot(botId: string): Promise<BotOpenWorkSnapshot>;
    mutateByPerson(botId: string, mutation: BotOpenWorkMutation): Promise<BotOpenWorkResult>;
    evidence(
      botId: string,
      id: string,
      kind: "source" | "result",
    ): Promise<BotOpenWorkEvidence | undefined>;
  };
  botWatches?: Pick<
    BotConnectorWatchService,
    | "list"
    | "discoverSources"
    | "create"
    | "update"
    | "setEnabled"
    | "remove"
    | "testCheck"
    | "runNow"
  >;
  git?: Pick<
    AidenRemoteGitService,
    | "review"
    | "diff"
    | "branches"
    | "checkout"
    | "createBranch"
    | "commit"
    | "pushCapability"
    | "push"
    | "compare"
    | "comparisonDiff"
    | "worktrees"
    | "createWorktree"
    | "deleteManagedWorktree"
  >;
  schedules?: Pick<
    AidenRemoteScheduleService,
    | "list"
    | "get"
    | "create"
    | "update"
    | "remove"
    | "pause"
    | "resume"
    | "run"
    | "runs"
    | "notifications"
    | "preview"
    | "scripts"
    | "mcpServers"
    | "settings"
    | "updateSettings"
  > &
    /** Revision 71: `/server/keep-awake`; `not_found` unless `supportsKeepAwake`. */
    Partial<
      Pick<
        AidenRemoteScheduleService,
        "keepAwake" | "updateKeepAwake" | "supportsKeepAwake" | "testCheck"
      >
    >;
  appControls?: typeof remoteAppControls;
  appProposals?: typeof remoteAppProposals;
  providers?: Pick<AidenRemoteProviderService, "create">;
  memorySettings?: Pick<AidenRemoteMemorySettingsService, "get" | "update">;
  /**
   * Spending limits (contract revision 47). Absent: the spending routes are
   * `not_found` and phones are not told `spending-limits-v1`.
   */
  spending?: Pick<AidenRemoteSpendingService, "chat" | "bot" | "allowMoreChat" | "allowMoreBot"> &
    /** Revision 71: `GET /spending/bots`; `not_found` unless `supportsBotList`. */
    Partial<Pick<AidenRemoteSpendingService, "bots" | "supportsBotList">>;
  /**
   * A chat's background jobs (contract revision 49). Absent: the job routes
   * are `not_found` and `chat:jobs` is neither offered nor negotiable.
   */
  backgroundJobs?: Pick<AidenRemoteBackgroundJobService, "list" | "stop">;
  usage?: { summary(range: UsageDateRange): Promise<UsageSummary> };
  readAloud?: Pick<AidenRemoteTtsService, "status" | "start" | "read" | "stop">;
  /**
   * Live voice calls held by the computer (contract revision 72). Absent: the
   * `/live` routes are `not_found` and `live:voice` is neither offered nor negotiable.
   */
  liveVoice?: Pick<
    AidenRemoteLiveVoiceService,
    "status" | "start" | "sendAudio" | "sendFrame" | "stop" | "serveEvents"
  >;
  speech?: Pick<
    AidenRemoteSpeechService,
    "status" | "select" | "startDownload" | "cancelDownload" | "deleteModel" | "transcribe"
  >;
  bots?: Pick<
    AidenRemoteBotService,
    | "list"
    | "get"
    | "create"
    | "updateIdentity"
    | "capabilityCatalog"
    | "updateAccess"
    | "createChat"
  > &
    Partial<
      Pick<
        AidenRemoteBotService,
        | "listConversations"
        | "putAvatar"
        | "deleteAvatar"
        | "avatarContent"
        | "delete"
        | "supportsChatActivity"
        | "supportsBotMessaging"
        | "updateMessaging"
      >
    >;
  /**
   * Contract revision 68 (`bot:needs-you`): which of these Bots wait on the
   * person (an approval, a question, a hand-off or an open issue). Absent: the
   * opt-in is never offered and `GET /bots` summaries never carry `needsYou`.
   */
  botNeedsYou?: (botIds: readonly string[]) => Promise<ReadonlySet<string>>;
  /**
   * Contract revision 71 (`bot:last-active`): each Bot's newest activity and
   * how its last turn ended. Absent: the opt-in is never offered and `GET
   * /bots` summaries never carry `lastActiveAt` or `lastTurnEnd`.
   */
  botRecency?: (botIds: readonly string[]) => Promise<ReadonlyMap<string, AidenRemoteBotRecency>>;
  /**
   * Contract revision 71: a workspace's saved pages. Absent: the artifact
   * routes are `not_found`.
   */
  workspaceArtifacts?: Pick<
    AidenRemoteWorkspaceArtifactService,
    "list" | "document" | "supportsDocuments"
  >;
  /**
   * Durable Bot sessions, routines, connection requests and starter presets
   * (contract revision 25). Absent: those routes are `not_found` and their
   * feature tokens are never advertised.
   */
  botAllowed?: AidenRemoteBotAllowList;
  /**
   * Contract revision 61 (`approvals:settings`): the Mac's approval mode and
   * rules page. Absent: the routes are `not_found` and the grant is never offered.
   */
  approvalSettings?: Pick<
    AidenRemoteApprovalSettingsService,
    "mode" | "setMode" | "rules" | "picker" | "addRule" | "changeRule" | "removeRule"
  >;
  botSessions?: Pick<
    AidenRemoteBotSessionService,
    | "session"
    | "openEvents"
    | "send"
    | "resume"
    | "dismiss"
    | "stop"
    | "answerQuestion"
    | "ownsApproval"
    | "respondApproval"
    | "listRoutines"
    | "createRoutine"
    | "updateRoutine"
    | "deleteRoutine"
    | "requestConnection"
    | "presets"
    | "createFromPreset"
    | "supportsRoutines"
    | "supportsPresets"
    | "supportsConnectionRequests"
  > &
    // Contract revision 27; a host without them answers not_found and never announces the features.
    Partial<
      Pick<
        AidenRemoteBotSessionService,
        | "memory"
        | "editMemory"
        | "respondRoutineProposal"
        | "routineSuggestions"
        | "routineNotificationFeed"
        | "supportsMemory"
        | "supportsProactive"
        | "supportsActivity"
        // Contract revision 33 (`bot-attachments-v1`).
        | "uploadAttachment"
        | "removeAttachment"
        | "supportsAttachments"
        // Contract revision 37 (`bot:handoffs`).
        | "answerHandoff"
        | "openHandoffOnMac"
        | "pause"
        | "unpause"
        | "supportsHandoffs"
        | "supportsPlans"
        | "respondPlan"
        | "supportsAccessRequests"
        | "answerAccessRequest"
        // Contract revision 67: older transcript pages and taking back a queued message.
        | "olderEntries"
        | "withdrawQueued"
        // Contract revision 45 (`bot:images`).
        | "sharedImage"
        | "supportsSharedImages"
        // Contract revision 42 (`bot:issues`).
        | "actIssue"
        | "supportsIssues"
        | "openIssueCount"
        // Contract revision 61 (`bot:settings-changes`, `bot:suggestions`, `bot:templates`).
        | "supportsSettingsChanges"
        | "respondSettingsChange"
        | "supportsSuggestions"
        | "respondSkillProposal"
        | "respondLesson"
        | "removeLesson"
        | "undoLearning"
        | "supportsTemplates"
        | "templates"
        | "introduceCreated"
      >
    >;
  /**
   * Simulator sharing with paired Macs (Simulator devices Phase 5). Absent
   * when the feature is off; `/simulators` routes then return `not_found`.
   */
  simulators?: AidenRemoteSimulatorRelay;
  /**
   * Host-wide feed for paired desktop controllers (`host:events`, contract
   * revision 19). Absent: `/host/events` is `not_found` and the grant and
   * `host-events-v1` are never advertised.
   */
  hostFeed?: Pick<AidenRemoteHostFeedService, "open">;
  /**
   * Phone-only invalidation hint feed (`inbox:events`, contract revision 73).
   * Absent: `/inbox/events` is `not_found` and `inbox:events` is neither
   * offered nor negotiable.
   */
  inboxHints?: Pick<AidenRemoteInboxHintService, "open">;
  /**
   * Mobile push notifications and Live Activity push token coordination
   * (`push:alerts`, contract revision 75).
   */
  push?: Pick<
    PushService,
    "sendTest" | "registerLiveActivity" | "removeLiveActivity" | "revokeDevice"
  > &
    Partial<Pick<PushService, "isConfigured">>;
  /**
   * Optional shared push mutation lock + idempotency cache so LAN and Tailscale
   * listeners serving the same host coordinate push writes and replays together.
   */
  pushCoordination?: AidenRemotePushCoordination;
  /**
   * Host-wide run streams (`runs:observe`) and controls (`runs:control`).
   * Absent: `/runs/*` is `not_found` and neither grant is advertised.
   */
  hostRuns?: Pick<
    AidenRemoteHostRunService,
    | "chatIdForRun"
    | "currentRunId"
    | "openRunEvents"
    | "cancel"
    | "respondApproval"
    | "respondQuestion"
    | "submitInput"
  > &
    Partial<Pick<AidenRemoteHostRunService, "currentPendingPrompt" | "isRunActive">>;
  /** The host platform published by the opt-in `/health?detail=host` descriptor. */
  platform?: AidenRemoteHostPlatform;
  /** Latest noticeable main-process stall (flushed on demand for reconnect diagnostics). */
  lastEventLoopStall?: () => AidenRemoteEventLoopStall | undefined;
  /** Revision 71: `GET /server`'s `host.kind`; the desktop app unless `aiden serve` says otherwise. */
  hostKind?: AidenRemoteServerHostKind;
  /** The operating system `host.platform` names; this process's by default (tests set it). */
  hostOs?: NodeJS.Platform;
  connectionMode(): AidenRemoteConnectionMode;
  now(): number;
  /** Tailscale Serve strips the public API prefix before loopback proxying. */
  acceptStrippedBasePath?: boolean;
  log(entry: {
    requestId: string;
    route: AidenRemoteRouteLabel;
    /** The request HTTP method (GET/POST/...). */
    method?: string;
    /**
     * The matched route template (for example `/chats/:id/turns`) without any
     * query string. Present only when the request resolved to a known route;
     * caller-controlled literal paths are never reflected here.
     */
    routePath?: string;
    status: number;
    latencyMs: number;
    deviceIdSuffix?: string;
    errorCode?: string;
  }): void;
}

export type AidenRemoteRouteLabel =
  | "health"
  | "pairingManualBootstrap"
  | "pairingExchange"
  | "pairingRequests"
  | "pairingRequest"
  | "pairingRequestReveal"
  | "server"
  | "deviceIdentity"
  | "deviceCapabilities"
  | "devicePush"
  | "devicePushTest"
  | "devicePushLiveActivity"
  | "bots"
  | "bot"
  | "botSession"
  | "botAttachment"
  | "botSessionEvents"
  | "botSessionEntries"
  | "botQueuedWithdraw"
  | "botSessionImage"
  | "botQuestionAnswer"
  | "botAllowed"
  | "botAllowedRemove"
  | "botSettingsChange"
  | "botSuggestion"
  | "approvalSettings"
  | "botPlanRespond"
  | "botAccessRequestAnswer"
  | "botHandoffAnswer"
  | "botHandoffOpenOnMac"
  | "botPause"
  | "botIssueAct"
  | "botWatches"
  | "botRoutineModels"
  | "botPeers"
  | "botOpenWork"
  | "botRoutines"
  | "botConnectionRequests"
  | "botMemory"
  | "botRoutineProposals"
  | "botRoutineSuggestions"
  | "botMessaging"
  | "botRoutineNotifications"
  | "botPresets"
  | "botCapabilities"
  | "botConversations"
  | "botAvatar"
  | "botFiles"
  | "botFile"
  | "botSpending"
  | "spendingBots"
  | "keepAwake"
  | "workspaces"
  | "workspace"
  | "workspaceArtifacts"
  | "workspaceArtifactDocument"
  | "workspaceBrowserRoots"
  | "workspaceBrowserChildren"
  | "workspaceBrowserSelection"
  | "workspaceFiles"
  | "workspaceFileByPath"
  | "workspaceFile"
  | "workspaceGit"
  | "scheduledTasks"
  | "appControls"
  | "appProposals"
  | "providers"
  | "memorySettings"
  | "usage"
  | "readAloud"
  | "liveVoice"
  | "speech"
  | "chats"
  | "chatSummaries"
  | "chat"
  | "chatMove"
  | "chatFork"
  | "chatForkSummary"
  | "chatRead"
  | "chatTriage"
  | "chatTasks"
  | "chatAgents"
  | "chatAgentInterrupt"
  | "chatAgentSteer"
  | "chatAgentRetry"
  | "chatAgentDetach"
  | "chatAgentDiscardWorktree"
  | "chatAgentQuestionAnswer"
  | "chatWorkflowResume"
  | "chatSkills"
  | "chatContext"
  | "chatProgressEvents"
  | "chatAttachment"
  | "chatVisualDocument"
  | "chatBrowserRecording"
  | "chatSpending"
  | "chatBackgroundJobs"
  | "chatNewWorktree"
  | "turns"
  | "models"
  | "stream"
  | "streamApproval"
  | "streamEvents"
  | "streamCancel"
  | "streamInputs"
  | "streamQuestion"
  | "approvalRespond"
  | "questionRespond"
  | "simulators"
  | "simulatorHub"
  | "hostEvents"
  | "inboxEvents"
  | "chatMessages"
  | "runEvents"
  | "chatCurrentRunEvents"
  | "chatCurrentRunPrompt"
  | "runCancel"
  | "runApprovalRespond"
  | "runQuestionRespond"
  | "runInputs"
  | "botRoutineWebhook"
  | "taskTriggerWebhook"
  | "unknown";

/** Canonical template(s) for every router route label. */
export const AIDEN_REMOTE_ROUTE_TEMPLATES: Readonly<
  Record<AidenRemoteRouteLabel, readonly string[]>
> = {
  health: ["/health"],
  botRoutineWebhook: ["/hooks/bot-routines/:token"],
  taskTriggerWebhook: ["/hooks/tasks/:token"],
  pairingManualBootstrap: ["/pairing/manual-bootstrap"],
  pairingExchange: ["/pairing/exchange"],
  pairingRequests: ["/pairing/requests"],
  pairingRequest: ["/pairing/requests/:requestId"],
  pairingRequestReveal: ["/pairing/requests/:requestId/reveal"],
  server: ["/server"],
  deviceIdentity: ["/device/identity"],
  deviceCapabilities: ["/device/capabilities"],
  devicePush: ["/device/push"],
  devicePushTest: ["/device/push/test"],
  devicePushLiveActivity: ["/device/push/live-activities/:runId"],
  bots: ["/bots", "/bots/:botId/chats", "/bots/from-preset"],
  bot: ["/bots/:botId"],
  botSession: [
    "/bots/:botId/session",
    "/bots/:botId/messages",
    "/bots/:botId/resume",
    "/bots/:botId/dismiss",
    "/bots/:botId/stop",
  ],
  botAttachment: ["/bots/:botId/attachments", "/bots/:botId/attachments/:attachmentId"],
  botSessionEvents: ["/bots/:botId/session/events"],
  botSessionEntries: ["/bots/:botId/session/entries"],
  botQueuedWithdraw: ["/bots/:botId/queued/:submissionId/withdraw"],
  botSessionImage: ["/bots/:botId/session/images/:entryId"],
  botQuestionAnswer: ["/bots/:botId/questions/:waitId/answer"],
  botAllowed: ["/bots/:botId/allowed"],
  botAllowedRemove: ["/bots/:botId/allowed/:entryId/remove"],
  botSettingsChange: ["/bots/:botId/settings-changes/:changeId/respond"],
  botSuggestion: [
    "/bots/:botId/skill-proposals/:proposalId/respond",
    "/bots/:botId/lessons/:lessonId/respond",
    "/bots/:botId/lessons/:lessonId/remove",
    "/bots/:botId/learning/:changeId/undo",
  ],
  approvalSettings: [
    "/approvals/mode",
    "/approvals/rules",
    "/approvals/rules/picker",
    "/approvals/rules/change",
    "/approvals/rules/remove",
  ],
  botPlanRespond: ["/bots/:botId/plans/:planId/respond"],
  botAccessRequestAnswer: ["/bots/:botId/access-requests/:waitId/answer"],
  botHandoffAnswer: ["/bots/:botId/handoffs/:waitId/answer"],
  botHandoffOpenOnMac: ["/bots/:botId/handoffs/:waitId/open-on-mac"],
  botPause: ["/bots/:botId/pause"],
  botIssueAct: ["/bots/:botId/issues/:issueId/act"],
  botRoutineModels: [
    "/bots/:botId/routine-models",
    "/bots/:botId/routine-resume-status",
    "/bots/:botId/routine-models/:routineId",
    "/bots/:botId/routine-models/:routineId/catalog",
    "/bots/:botId/routine-models/:routineId/runs",
  ],
  botPeers: [
    "/bots/:botId/peers",
    "/bots/:botId/peers/catalog",
    "/bots/:botId/peer-exchanges",
    "/bots/:botId/peer-exchanges/:exchangeId",
    "/bots/:botId/peer-exchanges/:exchangeId/stop",
    "/bots/:botId/peer-exchanges/:exchangeId/evidence/:kind",
  ],
  botOpenWork: ["/bots/:botId/open-work", "/bots/:botId/open-work/:itemId/evidence/:kind"],
  botWatches: [
    "/bots/:botId/watches",
    "/bots/:botId/watches/sources",
    "/bots/:botId/watches/test",
    "/bots/:botId/watches/:watchId",
    "/bots/:botId/watches/:watchId/enabled",
    "/bots/:botId/watches/:watchId/run",
  ],
  botRoutines: ["/bots/:botId/routines", "/bots/:botId/routines/:routineId"],
  botConnectionRequests: ["/bots/:botId/connection-requests"],
  botMemory: ["/bots/:botId/memory", "/bots/:botId/memory/edits"],
  botRoutineProposals: ["/bots/:botId/routine-proposals/:proposalId/respond"],
  botRoutineSuggestions: ["/bots/:botId/routine-suggestions"],
  botMessaging: ["/bots/messaging"],
  botRoutineNotifications: ["/bots/routine-notifications"],
  botPresets: ["/bot-presets"],
  botCapabilities: ["/bot-capabilities", "/bots/:botId/capabilities"],
  botConversations: ["/bot-conversations"],
  botFiles: ["/bot-conversations/:chatId/files"],
  botFile: ["/bot-conversations/:chatId/files/:fileId"],
  botAvatar: ["/bots/:botId/avatar", "/bots/:botId/avatar/:avatarRevision"],
  botSpending: ["/bots/:botId/spending", "/bots/:botId/spending/allow-more"],
  spendingBots: ["/spending/bots"],
  keepAwake: ["/server/keep-awake"],
  workspaces: ["/workspaces"],
  workspace: ["/workspaces/:id"],
  workspaceArtifacts: ["/workspaces/:id/artifacts"],
  workspaceArtifactDocument: ["/workspaces/:id/artifacts/:artifactId/document"],
  workspaceBrowserRoots: ["/workspace-browser/roots"],
  workspaceBrowserChildren: ["/workspace-browser/children"],
  workspaceBrowserSelection: ["/workspace-browser/selections"],
  workspaceFiles: ["/workspaces/:id/files"],
  workspaceFileByPath: ["/workspaces/:id/files/by-path"],
  workspaceFile: ["/workspaces/:id/files/:fileId"],
  workspaceGit: ["/workspaces/:id/git/managed-worktree", "/workspaces/:id/git/:action"],
  scheduledTasks: [
    "/scheduled-tasks",
    "/scheduled-tasks/preview",
    "/scheduled-tasks/scripts",
    "/scheduled-tasks/mcp-servers",
    "/scheduled-tasks/settings",
    "/scheduled-tasks/:id/runs",
    "/scheduled-tasks/:id/test-check",
    "/scheduled-tasks/:id/:action",
    "/scheduled-tasks/:id",
  ],
  appControls: ["/chats/:chatId/controls/:panelId"],
  appProposals: ["/chats/:chatId/proposals/:proposalId"],
  providers: ["/providers"],
  memorySettings: ["/memory/settings"],
  usage: ["/usage"],
  readAloud: [
    "/read-aloud",
    "/chats/:id/read-aloud",
    "/chats/:id/read-aloud/stop",
    "/chats/:id/read-aloud/audio/:jobId/:segment/:offset",
  ],
  liveVoice: ["/live", "/live/sessions", "/live/sessions/:id", "/live/sessions/:id/:action"],
  speech: [
    "/speech",
    "/speech/transcriptions",
    "/speech/models/:modelId/download",
    "/speech/models/:modelId",
  ],
  chats: ["/chats"],
  chatSummaries: ["/chat-summaries"],
  chat: ["/chats/:id"],
  chatMove: ["/chats/:id/move"],
  chatFork: ["/chats/:id/fork"],
  chatForkSummary: ["/chats/:id/fork-summary/:action"],
  chatRead: ["/chats/:id/read"],
  chatTriage: ["/chats/:id/triage"],
  chatTasks: ["/chats/:id/tasks"],
  chatAgents: ["/chats/:id/agents"],
  chatAgentInterrupt: ["/chats/:id/agents/:agentId/interrupt"],
  chatAgentSteer: ["/chats/:id/agents/:agentId/steer"],
  chatAgentRetry: ["/chats/:id/agents/:agentId/retry"],
  chatAgentDetach: ["/chats/:id/agents/:agentId/detach"],
  chatAgentDiscardWorktree: ["/chats/:id/agents/:agentId/discard-worktree"],
  chatAgentQuestionAnswer: ["/chats/:id/agents/:agentId/questions/:questionId/answer"],
  chatWorkflowResume: ["/chats/:id/workflows/:workflowId/resume"],
  chatSkills: ["/chats/:id/skills"],
  chatContext: ["/chats/:id/context"],
  chatProgressEvents: ["/chats/:id/progress/events"],
  chatAttachment: [
    "/chats/:id/attachments",
    "/chats/:id/attachments/:attachmentId",
    "/chats/:id/attachments/:attachmentName/content",
  ],
  chatVisualDocument: ["/chats/:id/visuals/:visualId/document"],
  chatBrowserRecording: ["/chats/:id/recordings/:recordingId"],
  chatSpending: ["/chats/:id/spending", "/chats/:id/spending/allow-more"],
  chatBackgroundJobs: ["/chats/:id/jobs", "/chats/:id/jobs/:jobId/stop"],
  chatNewWorktree: ["/chats/:id/worktree"],
  turns: ["/chats/:id/turns"],
  models: ["/models"],
  stream: ["/streams/:streamId"],
  streamApproval: ["/streams/:streamId/approval"],
  streamQuestion: ["/streams/:streamId/question"],
  streamEvents: ["/streams/:streamId/events"],
  streamCancel: ["/streams/:streamId/cancel"],
  streamInputs: ["/streams/:streamId/inputs"],
  approvalRespond: ["/approvals/:approvalId/respond"],
  questionRespond: ["/questions/:promptId/respond"],
  simulators: ["/simulators", "/simulators/:action"],
  simulatorHub: ["/simulators/hub/:path"],
  hostEvents: ["/host/events"],
  inboxEvents: ["/inbox/events"],
  chatMessages: ["/chats/:id/messages"],
  runEvents: ["/runs/:runId/events"],
  chatCurrentRunEvents: ["/chats/:id/runs/current/events"],
  chatCurrentRunPrompt: ["/chats/:id/runs/current/prompt"],
  runCancel: ["/runs/:runId/cancel"],
  runApprovalRespond: ["/runs/:runId/approvals/:approvalId/respond"],
  runQuestionRespond: ["/runs/:runId/questions/:promptId/respond"],
  runInputs: ["/runs/:runId/inputs"],
  unknown: [],
};

/** Resolve the canonical route template for a classified route and concrete request path. */
export function remoteRouteTemplate(
  route: AidenRemoteRouteLabel,
  requestPath: string,
): string | undefined {
  const candidates = AIDEN_REMOTE_ROUTE_TEMPLATES[route];
  if (candidates.length === 0) return undefined;
  const requestSegments = requestPath.split("/");
  let best: { template: string; parameterSegments: number } | undefined;
  for (const template of candidates) {
    const templateSegments = template.split("/");
    if (templateSegments.length !== requestSegments.length) continue;
    let parameterSegments = 0;
    let matched = true;
    for (let index = 0; index < requestSegments.length; index += 1) {
      const expected = templateSegments[index];
      if (expected === undefined) {
        matched = false;
        break;
      }
      if (expected.startsWith(":")) {
        parameterSegments += 1;
        continue;
      }
      if (expected !== requestSegments[index]) {
        matched = false;
        break;
      }
    }
    if (!matched) continue;
    // Prefer the most specific template (fewest parameter segments), so static
    // endpoints such as `/scheduled-tasks/scripts` never resolve to a `:id`.
    if (!best || parameterSegments < best.parameterSegments) {
      best = { template, parameterSegments };
    }
  }
  return best?.template;
}

function requestId(): string {
  return `req_${randomBytes(18).toString("base64url")}`;
}

function parseDeviceIdentityRequest(value: unknown): { name: string } {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The device identity must contain one valid name.",
      400,
    );
  }
  const record = value as Record<string, unknown>;
  if (Object.keys(record).length !== 1 || !("name" in record)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The device identity must contain one valid name.",
      400,
    );
  }
  try {
    return { name: normalizeAidenRemoteDisplayName(record.name) };
  } catch {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The device identity name must be 1–80 visible characters.",
      400,
    );
  }
}

function hasAsciiControl(value: string): boolean {
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

function responseHeaders(contentType = "application/json; charset=utf-8") {
  return {
    "aiden-protocol-version": String(AIDEN_REMOTE_PROTOCOL_VERSION),
    "cache-control": "no-store",
    "content-type": contentType,
    "cross-origin-resource-policy": "same-site",
    "referrer-policy": "no-referrer",
    "x-content-type-options": "nosniff",
  };
}

/**
 * The request behind each in-flight response, so successful JSON reads can
 * negotiate compression and conditional revalidation without threading the
 * request through every route.
 */
const negotiatedRequests = new WeakMap<ServerResponse, IncomingMessage>();
/** Smaller bodies gain little from gzip and pay its fixed framing cost. */
const GZIP_MIN_RESPONSE_BYTES = 1024;

/** Members of a comma-separated header list such as `Accept-Encoding`. */
function listMembers(header: string | string[] | undefined): string[] {
  const value = Array.isArray(header) ? header.join(",") : header;
  return value
    ? value
        .split(",")
        .map((member) => member.trim())
        .filter(Boolean)
    : [];
}

/** True only when the client explicitly accepts gzip (or `*`) with a non-zero weight. */
function acceptsGzipEncoding(header: string | string[] | undefined): boolean {
  let gzip: number | undefined;
  let wildcard: number | undefined;
  for (const member of listMembers(header)) {
    const [coding = "", ...params] = member.split(";").map((part) => part.trim());
    const qParam = params.find((param) => /^q=/iu.test(param));
    const q = qParam === undefined ? 1 : Number(qParam.slice(2));
    const weight = Number.isFinite(q) ? q : 0;
    const name = coding.toLowerCase();
    if (name === "gzip" || name === "x-gzip") gzip = weight;
    else if (name === "*") wildcard = weight;
  }
  return (gzip ?? wildcard ?? 0) > 0;
}

function writeNotModified(response: ServerResponse, etag: string): void {
  const { "content-type": _contentType, ...headers } = responseHeaders();
  response.writeHead(304, { ...headers, etag, vary: "accept-encoding" });
  response.end();
}

function writeJson(
  response: ServerResponse,
  status: number,
  value: unknown,
  precomputedEtag?: string,
): void {
  const body = JSON.stringify(value);
  const length = body === undefined ? 0 : Buffer.byteLength(body, "utf8");
  if (body === undefined || length > AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES) {
    throw new AidenRemoteServiceError(
      "payload_too_large",
      "This response exceeds the Aiden Remote JSON limit.",
      413,
    );
  }
  const request = status === 200 ? negotiatedRequests.get(response) : undefined;
  if (request?.method !== "GET") {
    response.writeHead(status, {
      ...responseHeaders(),
      "content-length": String(length),
    });
    response.end(body);
    return;
  }
  // Successful reads are revalidatable and compressible. Both are opt-in:
  // a client that sends neither `If-None-Match` nor a gzip-accepting
  // `Accept-Encoding` receives the same identity body as before.
  const etag = precomputedEtag ?? `W/"${createHash("sha256").update(body).digest("base64url")}"`;
  if (ifNoneMatchSatisfied(request.headers["if-none-match"], etag)) {
    writeNotModified(response, etag);
    return;
  }
  const headers = { ...responseHeaders(), etag, vary: "accept-encoding" };
  if (
    length >= GZIP_MIN_RESPONSE_BYTES &&
    acceptsGzipEncoding(request.headers["accept-encoding"])
  ) {
    // Stream through zlib's thread pool rather than blocking main on a
    // multi-megabyte transcript; the body is chunked without a length.
    response.writeHead(200, { ...headers, "content-encoding": "gzip" });
    const gzip = createGzip();
    gzip.on("error", () => response.destroy());
    gzip.pipe(response);
    gzip.end(body);
    return;
  }
  response.writeHead(200, { ...headers, "content-length": String(length) });
  response.end(body);
}

/**
 * The phone viewer document (revision 35). Never cached by the transport, but
 * revalidatable by its strong ETag and gzip-compressed when the client asks,
 * since a document inlines its whole viewer.
 */
function writeVisualDocument(
  response: ServerResponse,
  request: IncomingMessage,
  document: string,
): void {
  const body = Buffer.from(document, "utf8");
  const etag = visualViewerDocumentEtag(document);
  const headers = {
    ...responseHeaders("text/html; charset=utf-8"),
    "content-security-policy": VISUAL_VIEWER_CSP,
    etag,
    vary: "accept-encoding",
  };
  if (ifNoneMatchSatisfied(request.headers["if-none-match"], etag)) {
    const { "content-type": _contentType, ...notModified } = headers;
    response.writeHead(304, notModified);
    response.end();
    return;
  }
  if (acceptsGzipEncoding(request.headers["accept-encoding"])) {
    response.writeHead(200, { ...headers, "content-encoding": "gzip" });
    const gzip = createGzip();
    gzip.on("error", () => response.destroy());
    gzip.pipe(response);
    gzip.end(body);
    return;
  }
  response.writeHead(200, { ...headers, "content-length": String(body.length) });
  response.end(body);
}

/**
 * Raw attachment bytes. A stored chat image carries its SHA-256, sent as a
 * strong ETag: the bytes never change for a hash, so a client that kept its
 * own copy can revalidate with `If-None-Match` and receive an empty 304.
 */
function writeAttachmentContent(
  response: ServerResponse,
  content: { bytes: Buffer; mimeType: string; sha256?: string },
): void {
  const headers = {
    ...responseHeaders(content.mimeType),
    "content-security-policy": "default-src 'none'; sandbox",
    ...(content.sha256 ? { etag: `"${content.sha256}"` } : {}),
  };
  const request = negotiatedRequests.get(response);
  if (
    headers.etag &&
    request?.method === "GET" &&
    ifNoneMatchSatisfied(request.headers["if-none-match"], headers.etag)
  ) {
    const { "content-type": _contentType, ...notModified } = headers;
    response.writeHead(304, notModified);
    response.end();
    return;
  }
  response.writeHead(200, { ...headers, "content-length": String(content.bytes.length) });
  response.end(content.bytes);
}

function writeError(response: ServerResponse, id: string, error: AidenRemoteServiceError): void {
  const envelope: AidenRemoteErrorEnvelope = {
    error: {
      code: error.code,
      message: error.message,
      requestId: id,
      retryable: error.retryable,
      ...(error.details ? { details: error.details } : {}),
    },
  };
  // The envelope carries the wait for Aiden clients; the standard header lets
  // generic HTTP stacks honor it too.
  const retryAfter = error.details?.retryAfterSeconds;
  if (retryAfter !== undefined && Number.isFinite(retryAfter) && retryAfter > 0) {
    response.setHeader("retry-after", String(Math.ceil(retryAfter)));
  }
  writeJson(response, error.status, envelope);
}

function requireEmptyJsonObject(body: unknown): void {
  if (
    body === null ||
    typeof body !== "object" ||
    Array.isArray(body) ||
    Object.keys(body).length > 0
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "This request takes an empty JSON object.",
      400,
    );
  }
}

const BOT_ROUTINE_WEBHOOK_MAX_BYTES = 16_384;
/** A chat task link accepts bodies up to 256 KB (SCHEDULED_TASK_LINK_LIMITS.bodyBytes). */
const TASK_TRIGGER_WEBHOOK_MAX_BYTES = 256 * 1024;

/** The raw body, or undefined once it passes `maximumBytes`. */
async function readRawBody(
  request: IncomingMessage,
  maximumBytes: number,
): Promise<Uint8Array | undefined> {
  const declared = request.headers["content-length"];
  if (typeof declared === "string" && (!/^\d+$/u.test(declared) || Number(declared) > maximumBytes))
    return undefined;
  const chunks: Buffer[] = [];
  let bytes = 0;
  for await (const chunk of request) {
    const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    bytes += buffer.length;
    if (bytes > maximumBytes) return undefined;
    chunks.push(buffer);
  }
  return Buffer.concat(chunks);
}

/**
 * An attachment upload body (revision 50): the JSON envelope, or one picture's
 * raw bytes with its name in `Aiden-Attachment-Name`, turned into the same
 * envelope so the upload services validate both alike. `raw` uploads need
 * `attachments:raw`, which the caller checks once the device is known.
 */
async function readAttachmentUploadBody(
  request: IncomingMessage,
): Promise<{ body: unknown; raw: boolean }> {
  const contentType = request.headers["content-type"];
  const mimeType =
    typeof contentType === "string"
      ? contentType.toLowerCase().split(";", 1)[0]?.trim()
      : undefined;
  if (!mimeType || !AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES.has(mimeType)) {
    return {
      body: await readJsonBody(request, MAX_AIDEN_REMOTE_ATTACHMENT_REQUEST_BYTES),
      raw: false,
    };
  }
  const declared = request.headers["content-length"];
  if (typeof declared !== "string" || !/^\d{1,10}$/u.test(declared)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "A picture upload needs its exact Content-Length.",
      411,
    );
  }
  const declaredBytes = Number(declared);
  if (declaredBytes > MAX_IMAGE_BYTES) {
    throw new AidenRemoteServiceError("payload_too_large", "The picture is too large.", 413);
  }
  if (declaredBytes === 0) {
    throw new AidenRemoteServiceError("invalid_request", "The request body is required.", 400);
  }
  const encodedName = request.headers["aiden-attachment-name"];
  let name: string;
  try {
    if (
      typeof encodedName !== "string" ||
      encodedName.length === 0 ||
      encodedName.length > AIDEN_REMOTE_MAX_ENCODED_ATTACHMENT_NAME
    ) {
      throw new Error("missing name");
    }
    name = decodeURIComponent(encodedName);
  } catch {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "Aiden-Attachment-Name is required and must be the percent-encoded UTF-8 file name.",
      400,
    );
  }
  const bytes = await readRawBody(request, MAX_IMAGE_BYTES);
  if (!bytes)
    throw new AidenRemoteServiceError("payload_too_large", "The picture is too large.", 413);
  if (bytes.length !== declaredBytes) {
    throw new AidenRemoteServiceError("invalid_request", "The picture upload ended early.", 400);
  }
  return {
    body: { name, mimeType, kind: "image", data: Buffer.from(bytes).toString("base64") },
    raw: true,
  };
}

async function readJsonBody(
  request: IncomingMessage,
  maximumBytes = MAX_REQUEST_BODY_BYTES,
  encoding: "identity" | "gzip" = "identity",
): Promise<unknown> {
  const contentType = request.headers["content-type"];
  if (
    typeof contentType !== "string" ||
    contentType.toLowerCase().split(";", 1)[0]?.trim() !== "application/json"
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "This endpoint requires an application/json request body.",
      415,
    );
  }
  const declaredLength = request.headers["content-length"];
  if (
    typeof declaredLength === "string" &&
    (!/^\d+$/u.test(declaredLength) || Number(declaredLength) > maximumBytes)
  ) {
    throw new AidenRemoteServiceError("payload_too_large", "The request body is too large.", 413);
  }
  const chunks: Buffer[] = [];
  let bytes = 0;
  for await (const chunk of request) {
    const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    bytes += buffer.length;
    if (bytes > maximumBytes) {
      throw new AidenRemoteServiceError("payload_too_large", "The request body is too large.", 413);
    }
    chunks.push(buffer);
  }
  if (bytes === 0) {
    throw new AidenRemoteServiceError("invalid_request", "The request body is required.", 400);
  }
  let serialized: string;
  const body = Buffer.concat(chunks);
  const decoded = encoding === "gzip" ? await decodeAidenRemoteSpeechGzip(body) : body;
  try {
    serialized = new TextDecoder("utf-8", { fatal: true }).decode(decoded);
  } catch {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The request body must be valid UTF-8 JSON.",
      400,
    );
  }
  try {
    return parseAidenRemoteJson(serialized, "request JSON data");
  } catch {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The request body must be valid JSON with unique safe fields.",
      400,
    );
  }
}

function speechRequestEncoding(request: IncomingMessage): "identity" | "gzip" {
  const encoding = request.headers["content-encoding"];
  if (encoding === undefined || encoding === "identity") return "identity";
  if (encoding === "gzip") return "gzip";
  throw new AidenRemoteServiceError(
    "invalid_request",
    "Speech transcription supports only identity or gzip Content-Encoding.",
    415,
  );
}

function bearerCredential(request: IncomingMessage): string | null {
  const authorization = request.headers.authorization;
  if (typeof authorization !== "string") return null;
  const match = /^Bearer ([A-Za-z0-9_-]{43})$/u.exec(authorization);
  return match?.[1] ?? null;
}

function negotiatedDeviceCapabilities(
  device: AidenRemoteRouterAuthenticatedDevice,
): ReadonlySet<AidenRemoteCapability> {
  return new Set(
    [...device.capabilities].filter(
      (capability) =>
        ((capability !== "bot:read" && capability !== "bot:write") ||
          device.acceptsBotCapabilities === true) &&
        (!(AIDEN_REMOTE_PROGRESS_CAPABILITIES as readonly string[]).includes(capability) ||
          device.acceptsProgressCapabilities === true) &&
        ((capability !== "simulators:control" &&
          !(AIDEN_REMOTE_HOST_CAPABILITIES as readonly string[]).includes(capability)) ||
          device.type === "mac" ||
          device.type === "linux" ||
          (AIDEN_REMOTE_PHONE_RUN_CAPABILITIES as readonly string[]).includes(capability)) &&
        (!(AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES as readonly string[]).includes(capability) ||
          mayHoldMobileSimulatorCapabilities(device.type)),
    ),
  );
}

/** Grants that reach `/simulators*`: a desktop's control grant or a phone's viewer grant. */
const SIMULATOR_ROUTE_CAPABILITIES = [
  "simulators:control",
  ...AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
] as const satisfies readonly AidenRemoteCapability[];

/** A desktop holding `simulators:control`, or a phone holding `simulators:mobile`. */
function simulatorAudience(
  device: Pick<AidenRemoteRouterAuthenticatedDevice, "type">,
): "desktop" | "mobile" {
  return device.type === "mac" || device.type === "linux" ? "desktop" : "mobile";
}

interface MemoizedRequestCredential {
  devices: Pick<AidenRemoteRouterDeviceRegistry, "authenticate" | "getAuthenticatedDevice">;
  credential: string;
  deviceId: string;
}

// Device ids are never rebound: pairing creates one device record with one
// opaque id and credential, credentials cannot be rotated onto another record,
// and records are append-only except for name/capability/revocation updates.
// Rechecking by id for the same request credential therefore re-verifies the
// same credential's live revocation state and grants without repeating the
// credential match; getAuthenticatedDevice rebuilds both from the live document.
const verifiedRequestCredentials = new WeakMap<IncomingMessage, MemoizedRequestCredential>();

async function authenticateCredential(
  request: IncomingMessage,
  devices: Pick<AidenRemoteRouterDeviceRegistry, "authenticate" | "getAuthenticatedDevice">,
  /** One required grant, or a list of which the device must hold at least one. */
  capability: AidenRemoteCapability | readonly AidenRemoteCapability[],
): Promise<AidenRemoteRouterAuthenticatedDevice> {
  if (request.headers["aiden-protocol-version"] !== "1") {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "Aiden-Protocol-Version must be 1.",
      400,
      false,
      { minimumClientVersion: "1" },
    );
  }
  const credential = bearerCredential(request);
  if (!credential) {
    throw new AidenRemoteServiceError(
      "authentication_required",
      "Pair this device in Aiden Settings before connecting.",
      401,
    );
  }
  const memoized = verifiedRequestCredentials.get(request);
  const canRecheckLive =
    memoized !== undefined &&
    memoized.devices === devices &&
    memoized.credential === credential &&
    typeof devices.getAuthenticatedDevice === "function";
  const device = canRecheckLive
    ? await devices.getAuthenticatedDevice!(memoized.deviceId)
    : await devices.authenticate(credential);
  // An outside app's credential belongs to the loopback MCP server only. It
  // reads here exactly like an unknown credential, so this API never confirms
  // that an app token exists.
  // A lead chat's internal audience (`chat:<id>`) has no device record and is
  // never reachable over HTTP; a record claiming one reads as unknown too.
  if (!device || device.type === "agent" || isChatAudience(device.id)) {
    throw new AidenRemoteServiceError(
      "authentication_required",
      "This device credential is not valid for this Aiden installation.",
      401,
    );
  }
  if (device.revoked) {
    throw new AidenRemoteServiceError(
      "credential_revoked",
      "This device was revoked in Aiden Settings.",
      403,
    );
  }
  if (!canRecheckLive) {
    verifiedRequestCredentials.set(request, { devices, credential, deviceId: device.id });
  }
  const capabilities = negotiatedDeviceCapabilities(device);
  const required: readonly AidenRemoteCapability[] =
    typeof capability === "string" ? [capability] : capability;
  if (!required.some((candidate) => capabilities.has(candidate))) {
    throw new AidenRemoteServiceError(
      "capability_denied",
      "This device does not have access to that Aiden capability.",
      403,
    );
  }
  return { ...device, capabilities };
}

type BotChatResource = "chat" | "stream" | "approval" | "question";

function unavailableBotChatResource(resource: BotChatResource): AidenRemoteServiceError {
  if (resource === "approval") {
    return new AidenRemoteServiceError(
      "approval_expired",
      "This approval is no longer available.",
      409,
    );
  }
  if (resource === "question") {
    return new AidenRemoteServiceError(
      "question_expired",
      "This question prompt is no longer available.",
      409,
    );
  }
  return new AidenRemoteServiceError(
    "not_found",
    resource === "stream"
      ? "This Aiden stream is unavailable."
      : "This Aiden chat no longer exists.",
    404,
  );
}

function requireBotChatAccess(
  device: AidenRemoteRouterAuthenticatedDevice,
  chat: AidenRemoteChatClassification,
  access: "read" | "write",
  resource: BotChatResource = "chat",
): void {
  if (!chat.botId) return;
  const allowed =
    device.capabilities.has("bot:read") &&
    (access === "read" || device.capabilities.has("bot:write"));
  if (allowed) return;
  throw unavailableBotChatResource(resource);
}

function clampUnicodeScalars(value: string, maxScalars: number): string {
  if (value.length <= maxScalars) return value;
  let count = 0;
  let index = 0;
  while (index < value.length) {
    const code = value.codePointAt(index)!;
    const step = code > 0xffff ? 2 : 1;
    if (count >= maxScalars) return value.slice(0, index);
    count += 1;
    index += step;
  }
  return value;
}

/**
 * Devices that did not negotiate `app-controls:read` receive each panel's plain text
 * fallback; devices that did not negotiate `app-proposals:read` (including rev 32–74
 * clients holding only `app-controls:read`) receive each proposal's plain text fallback
 * appended to the message text instead of the structured card reference.
 */
function withAppPanelFallback<
  T extends {
    messages: {
      text: string;
      appPanels?: { fallback: string }[];
      appProposals?: { fallback: string }[];
    }[];
  },
>(device: AidenRemoteRouterAuthenticatedDevice, value: T): T {
  const stripPanels = !device.capabilities.has("app-controls:read");
  const stripProposals = !device.capabilities.has("app-proposals:read");
  if (!stripPanels && !stripProposals) return value;
  if (
    !value.messages.some(
      (m) =>
        (stripPanels && m.appPanels !== undefined) ||
        (stripProposals && m.appProposals !== undefined),
    )
  ) {
    return value;
  }
  const messages = value.messages.map((entry) => {
    const hasPanels = stripPanels && entry.appPanels !== undefined;
    const hasProposals = stripProposals && entry.appProposals !== undefined;
    if (!hasPanels && !hasProposals) return entry;
    const message = { ...entry };
    const fallbacks: string[] = [];
    if (hasPanels) {
      fallbacks.push(...(entry.appPanels?.map((panel) => panel.fallback) ?? []));
      delete message.appPanels;
    }
    if (hasProposals) {
      fallbacks.push(...(entry.appProposals?.map((proposal) => proposal.fallback) ?? []));
      delete message.appProposals;
    }
    return {
      ...message,
      text: fallbacks.length
        ? clampUnicodeScalars([message.text, ...fallbacks].filter(Boolean).join("\n\n"), 200_000)
        : message.text,
    };
  });
  return { ...value, messages };
}

async function requireChatAccess(
  chats: Pick<AidenRemoteChatService, "classify" | "authorizeRetainedBotChat">,
  device: AidenRemoteRouterAuthenticatedDevice,
  chatId: string,
  access: "read" | "write",
  resource: BotChatResource = "chat",
): Promise<AidenRemoteChatClassification> {
  let classification: AidenRemoteChatClassification;
  try {
    classification = await chats.classify(chatId);
  } catch {
    // Classification must not expose reconciliation, deleted-payload, or
    // storage state through a retained chat/stream/approval identifier.
    throw unavailableBotChatResource(resource);
  }
  requireBotChatAccess(device, classification, access, resource);
  if (classification.botId) {
    let authorized = false;
    try {
      authorized = await chats.authorizeRetainedBotChat({
        deviceId: device.id,
        chatId,
        botId: classification.botId,
        access,
        // A desktop controller reading host-wide sees Bot chats as the host
        // owner does. Writes and every other caller keep the device audience.
        ...(access === "read" && device.capabilities.has("host:events")
          ? { audience: "host-owner" as const }
          : {}),
      });
    } catch {
      authorized = false;
    }
    if (!authorized) throw unavailableBotChatResource(resource);
  }
  return classification;
}

async function runChatMutation<T>(
  chats: Pick<AidenRemoteChatService, "classify" | "authorizeRetainedBotChat" | "runMutation">,
  device: AidenRemoteRouterAuthenticatedDevice,
  chatId: string,
  resource: BotChatResource,
  action: () => Promise<T>,
): Promise<T> {
  const classification = await requireChatAccess(chats, device, chatId, "write", resource);
  let actionStarted = false;
  try {
    return await chats.runMutation(device.id, chatId, classification, async () => {
      actionStarted = true;
      return action();
    });
  } catch (error) {
    if (
      !actionStarted &&
      !(error instanceof AidenRemoteServiceError && error.code === "bot_archived")
    ) {
      throw unavailableBotChatResource(resource);
    }
    throw error;
  }
}

/** Every `%` starts a hex escape, the escapes decode as UTF-8, and none is a control character. */
export function isSafeEncodedQuery(query: string): boolean {
  if (!query.includes("%")) return true;
  if (/%(?![0-9A-Fa-f]{2})/u.test(query)) return false;
  let decoded: string;
  try {
    decoded = decodeURIComponent(query.replace(/\+/gu, " "));
  } catch {
    return false;
  }
  return !hasAsciiControl(decoded);
}

function requestTarget(
  request: IncomingMessage,
  acceptStrippedBasePath: boolean,
): { path: string; query: string } {
  const raw = request.url;
  if (
    !raw ||
    raw.length > MAX_REQUEST_URL_LENGTH ||
    raw.includes("#") ||
    raw.includes("\\") ||
    hasAsciiControl(raw)
  ) {
    throw new AidenRemoteServiceError("invalid_request", "The request URL is invalid.", 400);
  }
  const query = raw.indexOf("?");
  const path = query < 0 ? raw : raw.slice(0, query);
  // Paths are never percent-decoded, so an encoded segment can't hide a
  // traversal. Query values may be encoded (a search with spaces or accents),
  // but only as well-formed UTF-8 escapes that decode to no control character.
  if (path.includes("%") || (query >= 0 && !isSafeEncodedQuery(raw.slice(query + 1)))) {
    throw new AidenRemoteServiceError("invalid_request", "The request URL is invalid.", 400);
  }
  if (
    !path.startsWith("/") ||
    path.includes("//") ||
    path.split("/").some((segment) => segment === "." || segment === "..")
  ) {
    throw new AidenRemoteServiceError("invalid_request", "The request URL is invalid.", 400);
  }
  const queryString = query < 0 ? "" : raw.slice(query + 1);
  if (path.startsWith(`${AIDEN_REMOTE_BASE_PATH}/`)) {
    return { path: path.slice(AIDEN_REMOTE_BASE_PATH.length), query: queryString };
  }
  if (acceptStrippedBasePath) {
    return { path, query: queryString };
  }
  return { path: "", query: queryString };
}

function botSessionsOrNotFound(
  dependencies: AidenRemoteRouterDependencies,
): NonNullable<AidenRemoteRouterDependencies["botSessions"]> {
  if (!dependencies.botSessions) {
    throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
  }
  return dependencies.botSessions;
}

type BotSessionFeature =
  | "memory"
  | "editMemory"
  | "respondRoutineProposal"
  | "routineSuggestions"
  | "routineNotificationFeed";

/** A revision-27 Bot session method, bound, or not_found when this host does not serve it. */
function botSessionFeature<Name extends BotSessionFeature>(
  dependencies: AidenRemoteRouterDependencies,
  name: Name,
): NonNullable<NonNullable<AidenRemoteRouterDependencies["botSessions"]>[Name]> {
  const sessions = botSessionsOrNotFound(dependencies);
  const method = sessions[name];
  if (typeof method !== "function") {
    throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
  }
  return (method as (...args: never[]) => unknown).bind(sessions) as NonNullable<
    NonNullable<AidenRemoteRouterDependencies["botSessions"]>[Name]
  >;
}

function requireNoQuery(query: string): void {
  if (query) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "This endpoint does not accept query parameters.",
      400,
    );
  }
}

function browserQuery(query: string): { location: string; cursor?: string } {
  const values = new Map<string, string>();
  for (const component of query.split("&")) {
    const separator = component.indexOf("=");
    if (separator <= 0) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The folder-browser query is invalid.",
        400,
      );
    }
    const key = component.slice(0, separator);
    const value = component.slice(separator + 1);
    if (values.has(key) || (key !== "location" && key !== "cursor")) {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The folder-browser query is invalid.",
        400,
      );
    }
    values.set(key, value);
  }
  const location = values.get("location");
  const cursor = values.get("cursor");
  if (
    !location ||
    !/^loc_[A-Za-z0-9_-]{43}$/u.test(location) ||
    (cursor !== undefined && !/^cur_[A-Za-z0-9_-]{43}$/u.test(cursor))
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The folder-browser query is invalid.",
      400,
    );
  }
  return { location, ...(cursor ? { cursor } : {}) };
}

/** The raw value of a query that is empty or exactly one `key=value` pair. */
function singleRawQueryValue(query: string, key: string, message: string): string | undefined {
  if (!query) return undefined;
  const separator = query.indexOf("=");
  if (separator <= 0 || query.slice(0, separator) !== key || query.indexOf("&") >= 0) {
    throw new AidenRemoteServiceError("invalid_request", message, 400);
  }
  return query.slice(separator + 1);
}

/** Parsed query whose keys are all allowed and each appear once. */
function strictQueryParams(
  query: string,
  allowedKeys: readonly string[],
  message: string,
): URLSearchParams {
  const params = new URLSearchParams(query);
  const allowed = new Set(allowedKeys);
  for (const key of params.keys()) {
    if (!allowed.has(key) || params.getAll(key).length !== 1) {
      throw new AidenRemoteServiceError("invalid_request", message, 400);
    }
  }
  return params;
}

function chatsQuery(query: string): { workspaceId?: string } {
  const workspaceId = singleRawQueryValue(query, "workspaceId", "The chats query is invalid.");
  if (workspaceId === undefined) return {};
  if (!/^[A-Za-z0-9._:-]{1,128}$/u.test(workspaceId)) {
    throw new AidenRemoteServiceError("invalid_request", "The chats query is invalid.", 400);
  }
  return { workspaceId };
}

function chatAgentsQuery(query: string): { turnId?: string } {
  if (!query) return {};
  const params = new URLSearchParams(query);
  if (
    params.size !== 1 ||
    params.getAll("turnId").length !== 1 ||
    params.keys().next().value !== "turnId"
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The chat agent roster query is invalid.",
      400,
    );
  }
  const turnId = params.get("turnId");
  if (!turnId || !/^[A-Za-z0-9._:-]{1,128}$/u.test(turnId)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The chat agent roster query is invalid.",
      400,
    );
  }
  return { turnId };
}

/**
 * `GET /chats/{chatId}/context` takes no query (the chat's own model), or
 * exactly `providerId` and `modelId` together (contract revision 41).
 */
function chatContextQuery(query: string): { providerId: string; modelId: string } | undefined {
  if (!query) return undefined;
  const invalid = () =>
    new AidenRemoteServiceError("invalid_request", "The chat context query is invalid.", 400);
  const params = new URLSearchParams(query);
  if (
    params.size !== 2 ||
    params.getAll("providerId").length !== 1 ||
    params.getAll("modelId").length !== 1
  ) {
    throw invalid();
  }
  const providerId = params.get("providerId")!;
  const modelId = params.get("modelId")!;
  // A selection is limited to the characters model ids use
  // (`org/model:tag@version` included), whether sent literally or encoded.
  if (
    !AIDEN_REMOTE_CONTEXT_MODEL_ID.test(providerId) ||
    !AIDEN_REMOTE_CONTEXT_MODEL_ID.test(modelId)
  )
    throw invalid();
  return { providerId, modelId };
}

function chatSummariesQuery(query: string): { limit: number; cursor?: string } {
  if (!query) return { limit: AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT };
  const params = strictQueryParams(
    query,
    ["limit", "cursor"],
    "The chat summaries query is invalid.",
  );
  const rawLimit = params.get("limit");
  const limit =
    rawLimit === null
      ? AIDEN_REMOTE_CHAT_SUMMARY_DEFAULT_LIMIT
      : /^\d{1,3}$/u.test(rawLimit)
        ? Number(rawLimit)
        : Number.NaN;
  const cursor = params.get("cursor");
  if (
    !Number.isInteger(limit) ||
    limit < 1 ||
    limit > AIDEN_REMOTE_CHAT_SUMMARY_MAX_LIMIT ||
    (cursor !== null &&
      (cursor.length === 0 ||
        cursor.length > AIDEN_REMOTE_CHAT_SUMMARY_MAX_CURSOR_LENGTH ||
        !/^[\x21-\x7e]+$/u.test(cursor)))
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The chat summaries query is invalid.",
      400,
    );
  }
  return { limit, ...(cursor !== null ? { cursor } : {}) };
}

function usageQuery(query: string): UsageDateRange {
  const params = new URLSearchParams(query);
  const range = params.get("range") ?? "30d";
  if (params.size !== 1 || !["7d", "30d", "90d", "1y", "all", "month"].includes(range)) {
    throw new AidenRemoteServiceError("invalid_request", "The usage range is invalid.", 400);
  }
  return range as UsageDateRange;
}

function scheduledNotificationsQuery(query: string): { since?: number } {
  const raw = singleRawQueryValue(query, "since", "The scheduled-notification query is invalid.");
  if (raw === undefined) return {};
  if (!/^(?:0|[1-9]\d{0,15})$/u.test(raw)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The scheduled-notification query is invalid.",
      400,
    );
  }
  const parsed = Number(raw);
  if (!Number.isSafeInteger(parsed)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The scheduled-notification query is invalid.",
      400,
    );
  }
  return { since: parsed };
}

function scheduledScriptsQuery(query: string): { workspaceId?: string } {
  const workspaceId = singleRawQueryValue(
    query,
    "workspaceId",
    "The scheduled-script query is invalid.",
  );
  if (workspaceId === undefined) return {};
  if (!/^[A-Za-z0-9_-]{1,128}$/u.test(workspaceId)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The scheduled-script query is invalid.",
      400,
    );
  }
  return { workspaceId };
}

function scheduledTriggersQuery(query: string): { includeTriggers: boolean } {
  const raw = singleRawQueryValue(query, "includeTriggers", "The scheduled-task query is invalid.");
  if (raw === undefined) return { includeTriggers: false };
  if (raw === "1" || raw === "true") return { includeTriggers: true };
  if (raw === "0" || raw === "false") return { includeTriggers: false };
  throw new AidenRemoteServiceError("invalid_request", "The scheduled-task query is invalid.", 400);
}

function streamAfter(request: IncomingMessage, query: string): number {
  const after = singleRawQueryValue(query, "after", "The stream cursor is invalid.");
  const lastEventId = request.headers["last-event-id"];
  if (
    Array.isArray(lastEventId) ||
    (lastEventId !== undefined && typeof lastEventId !== "string")
  ) {
    throw new AidenRemoteServiceError("invalid_request", "Last-Event-ID is invalid.", 400);
  }
  if (after !== undefined && lastEventId !== undefined && after !== lastEventId) {
    throw new AidenRemoteServiceError("invalid_request", "Stream cursors disagree.", 400);
  }
  const value = after ?? lastEventId ?? "0";
  if (!/^(?:0|[1-9]\d{0,15})$/u.test(value)) {
    throw new AidenRemoteServiceError("invalid_request", "The stream cursor is invalid.", 400);
  }
  const parsed = Number(value);
  if (!Number.isSafeInteger(parsed)) {
    throw new AidenRemoteServiceError("invalid_request", "The stream cursor is invalid.", 400);
  }
  return parsed;
}

function approvalDecision(value: unknown): {
  decision: "allow" | "deny";
  scope?: ToolApprovalScope;
} {
  const record =
    value && typeof value === "object" && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : null;
  const keys = record ? Object.keys(record) : [];
  // "workspace" is desktop-only: a Remote answer naming it is invalid.
  const scope =
    record && "scope" in record ? parseRemoteToolApprovalScope(record.scope) : undefined;
  if (
    !record ||
    keys.some((key) => key !== "decision" && key !== "scope") ||
    (record.decision !== "allow" && record.decision !== "deny") ||
    // A scope is optional, must be known, and only widens an allow.
    ("scope" in record && (!scope || record.decision !== "allow"))
  ) {
    throw new AidenRemoteServiceError("invalid_request", "The approval response is invalid.", 400);
  }
  return scope ? { decision: record.decision, scope } : { decision: record.decision };
}

function pairingSecretHeader(request: IncomingMessage): string | undefined {
  const value = request.headers["aiden-pairing-secret"];
  return typeof value === "string" ? value : undefined;
}

function requiredHeader(
  request: IncomingMessage,
  name: "if-match" | "idempotency-key",
  pattern: RegExp,
): string {
  const value = request.headers[name];
  if (typeof value !== "string" || !pattern.test(value)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      `${name === "if-match" ? "If-Match" : "Idempotency-Key"} is required and invalid.`,
      400,
    );
  }
  return value;
}

function selectionLocation(value: unknown): string {
  if (
    !value ||
    typeof value !== "object" ||
    Array.isArray(value) ||
    Object.keys(value).length !== 1 ||
    typeof (value as { location?: unknown }).location !== "string" ||
    !/^loc_[A-Za-z0-9_-]{43}$/u.test((value as { location: string }).location)
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The folder selection request is invalid.",
      400,
    );
  }
  return (value as { location: string }).location;
}

function isLoopbackAddress(address: string | undefined): boolean {
  return address === "127.0.0.1" || address === "::1" || address === "::ffff:127.0.0.1";
}

function singleHeader(request: IncomingMessage, name: string): string | undefined {
  const value = request.headers[name];
  return typeof value === "string" ? value : undefined;
}

/**
 * The key for per-source pairing budgets. Tailscale Serve proxies every
 * tailnet peer through one loopback socket, so on that listener the peer is
 * named by the headers tailscaled sets (it replaces any client-sent copies):
 * the forwarded tailnet address, else the tailnet login. Pairing secrets are
 * high-entropy, so these budgets only keep one device from crowding out
 * others; they are not what protects the secret.
 */
function sourceIdentity(request: IncomingMessage, tailscale: boolean): string {
  const address = request.socket.remoteAddress ?? "unknown";
  if (tailscale && isLoopbackAddress(address)) {
    const forwarded = singleHeader(request, "x-forwarded-for")?.split(",").pop()?.trim();
    if (forwarded && /^[0-9A-Fa-f:.]{2,45}$/u.test(forwarded)) return `tailscale:${forwarded}`;
    const login = singleHeader(request, "tailscale-user-login")?.trim();
    if (login && /^[\x21-\x7e]{1,128}$/u.test(login)) return `tailscale-user:${login}`;
  }
  return address.length <= 128 ? address : "unknown";
}

function requireEmptyObject(value: unknown): void {
  if (
    !value ||
    typeof value !== "object" ||
    Array.isArray(value) ||
    Object.keys(value).length !== 0
  ) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "This request body must be an empty JSON object.",
      400,
    );
  }
}

/** Revision 53: whether phones can put an empty chat in a new worktree. */
function newWorktreesWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.chats?.supportsNewWorktrees === true &&
    dependencies.chats.moveToNewWorktree !== undefined
  );
}

function continueInNewChatWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.chats?.supportsContinueInNewChat === true && dependencies.chats.fork !== undefined
  );
}

function streamSnapshotReasonsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(dependencies.streams && dependencies.chats);
}

/** Revision 72: whether this host holds Live voice calls for phones (`live:voice`). */
function liveVoiceWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(dependencies.liveVoice);
}

/** Revision 73: whether this host serves the phone-only invalidation hint stream (`inbox:events`). */
function inboxEventsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(dependencies.inboxHints);
}

/** Revision 73: whether this host serves direct pending prompt snapshots for phones (`runs:prompt-snapshot`). */
function runPromptSnapshotWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(dependencies.hostRuns?.currentPendingPrompt && dependencies.chats);
}

/** Revision 70: whether a turn can save its selection as the chat's own (`chat:agent-slider`). */
function agentSliderWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return dependencies.chats?.supportsAgentSlider === true;
}

function requireDeviceCapabilities(
  device: AidenRemoteRouterAuthenticatedDevice,
  capabilities: readonly AidenRemoteCapability[],
): void {
  if (capabilities.every((capability) => device.capabilities.has(capability))) return;
  throw new AidenRemoteServiceError(
    "capability_denied",
    "This device does not have access to that Aiden capability.",
    403,
  );
}

/** A held read must not publish projections authorized by grants lost while it waited. */
function requireRetainedBotProjectionGrants(
  previous: AidenRemoteRouterAuthenticatedDevice,
  current: AidenRemoteRouterAuthenticatedDevice,
  projections: readonly AidenRemoteCapability[],
): void {
  requireDeviceCapabilities(
    current,
    projections.filter((capability) => previous.capabilities.has(capability)),
  );
}

function requireNegotiatedProgressCapability(
  device: AidenRemoteRouterAuthenticatedDevice,
  capability: AidenRemoteProgressCapability,
): void {
  if (device.acceptsProgressCapabilities === true && device.capabilities.has(capability)) {
    return;
  }
  throw new AidenRemoteServiceError(
    "capability_denied",
    "This device does not have access to that Aiden capability.",
    403,
  );
}

/**
 * Whether this host serves a progress capability. `/server.serverCapabilities`,
 * the progress features, `POST /device/capabilities` and the pairing grants all
 * use this one predicate, so a host never grants what it does not offer.
 */
export function progressCapabilitySupported(
  dependencies: AidenRemoteRouterDependencies,
  capability: AidenRemoteProgressCapability,
): boolean {
  if (capability === "questions:respond") {
    return dependencies.streams?.supportsQuestionPrompts?.() === true;
  }
  if (capability === "app-controls:read" || capability === "app-controls:respond")
    return Boolean(dependencies.appControls);
  if (capability === "skills:invoke") {
    return (
      dependencies.chats?.supportsSkills === true &&
      typeof dependencies.chats.chatSkillCatalog === "function"
    );
  }
  if (!dependencies.chats || !dependencies.chatProgress?.openEvents) return false;
  return capability === "tasks:read"
    ? Boolean(dependencies.chatProgress.taskSnapshot)
    : Boolean(dependencies.chatProgress.agentRoster);
}

/**
 * Bot opt-ins: `serverCapabilities` lists each only for a Bot-aware device
 * while its routes are wired, so negotiation and the grant projection check
 * them against that same list rather than predicates of their own.
 */
const AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES: readonly string[] = [
  ...AIDEN_REMOTE_BOT_CARD_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ACTIVITY_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ALLOWED_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_PLAN_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ACCESS_REQUEST_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ROUTINE_MODEL_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_PEER_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_NEEDS_YOU_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_OPEN_WORK_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_WATCH_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_SETTINGS_CHANGE_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_SUGGESTION_CAPABILITIES,
  ...AIDEN_REMOTE_BOT_TEMPLATE_CAPABILITIES,
];

/** True when `/server` sends this device the additive `serverCapabilities` inventory. */
function receivesServerCapabilities(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "acceptsBotCapabilities" | "acceptsProgressCapabilities"
  >,
): boolean {
  return device.acceptsBotCapabilities === true || device.acceptsProgressCapabilities === true;
}

/**
 * A device's grants as this host projects them. Only the projection changes:
 * the stored grants stay, so one comes back when the host serves it again.
 *
 * A device sent `serverCapabilities` sees only grants that list holds for it,
 * because iOS and Android reject a `/server` whose `capabilities` reach
 * outside it: a negotiated grant the host stopped advertising (background
 * jobs turned off, a simulator host gone, a Bot route unwired) is left out.
 * A legacy device is sent no inventory and no client checks it, so it keeps
 * its grants, less a progress grant or Bot opt-in this host does not serve.
 * Routes still check the stored grant and refuse what is not served.
 */
function servedDeviceCapabilities(
  device: AidenRemoteRouterAuthenticatedDevice,
  capabilities: Iterable<AidenRemoteCapability>,
  dependencies: AidenRemoteRouterDependencies,
): AidenRemoteCapability[] {
  const advertised = new Set<string>(advertisedServerCapabilities(device, dependencies));
  if (receivesServerCapabilities(device)) {
    return [...capabilities].filter((capability) => advertised.has(capability));
  }
  return [...capabilities].filter(
    (capability) =>
      ((AIDEN_REMOTE_PROGRESS_CAPABILITIES as readonly string[]).includes(capability)
        ? progressCapabilitySupported(dependencies, capability as AidenRemoteProgressCapability)
        : true) &&
      (!AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES.includes(capability) || advertised.has(capability)),
  );
}

function hostCapabilitySupported(
  dependencies: AidenRemoteRouterDependencies,
  capability: AidenRemoteHostCapability,
): boolean {
  return capability === "host:events"
    ? Boolean(dependencies.hostFeed)
    : Boolean(dependencies.hostRuns && dependencies.chats);
}

function isDesktopDevice(device: Pick<AidenRemoteRouterAuthenticatedDevice, "type">): boolean {
  return device.type === "mac" || device.type === "linux";
}

function isPhoneDevice(device: Pick<AidenRemoteRouterAuthenticatedDevice, "type">): boolean {
  return device.type !== "mac" && device.type !== "linux" && device.type !== "agent";
}

function pushAlertsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(
    dependencies.devices.setDevicePush &&
    dependencies.devices.clearDevicePush &&
    dependencies.push &&
    dependencies.push.isConfigured?.() !== false,
  );
}

/** What this host has wired, one flag per `/server.features` token it can announce. */
export interface AidenRemoteServerFeatureSupport {
  appControlsEnabled: boolean;
  peerRoutes: boolean;
  providers: boolean;
  readAloud: boolean;
  speech: boolean;
  chatSummaries: boolean;
  readState: boolean;
  /** `POST /chats/{chatId}/triage`, announced to desktops and phones. */
  triage: boolean;
  /**
   * Revision 52 Inbox signals on summaries, `run.state` and Bot rows
   * (desktop-only token; phones decode the additive fields without it).
   */
  inboxSignals: boolean;
  tasks: boolean;
  agents: boolean;
  agentInterrupt: boolean;
  runInput: boolean;
  questionPrompts: boolean;
  skills: boolean;
  messagesWindow: boolean;
  visuals: boolean;
  visualViewer: boolean;
  browserRecordings: boolean;
  fork: boolean;
  forkSummary: boolean;
  contextPressure: boolean;
  hostEvents: boolean;
  runs: boolean;
  pairingRequests: boolean;
  botDelete: boolean;
  botSessions: boolean;
  botRoutines: boolean;
  botConnectionRequests: boolean;
  botPresets: boolean;
  botMemory: boolean;
  botProactive: boolean;
  botActivity: boolean;
  botAttachments: boolean;
  spending: boolean;
  mobileSimulators: boolean;
  workspaceClone?: boolean;
}

/**
 * The `/server.features` one device is told about. Every client, shipped
 * phones and desktops alike, refuses a list longer than
 * `AIDEN_REMOTE_MAX_SERVER_FEATURES`, so each audience hears only the tokens
 * its clients can use: app controls, read aloud, speech upload and provider
 * creation are phone surfaces, and the host-wide run vocabulary is desktop-only.
 */
export function aidenRemoteServerFeatures(
  device: Pick<AidenRemoteRouterAuthenticatedDevice, "type">,
  support: AidenRemoteServerFeatureSupport,
): string[] {
  const desktop = isDesktopDevice(device);
  const phone = !desktop;
  return [
    // `chat-ui-panels-v1` (revision 32) is retired: no shipped client read it,
    // and its slot in the phones' 32-token list went to `chat-triage-v1`.
    ...(phone && support.appControlsEnabled ? ["chat-ui-panels-enabled-v1"] : []),
    ...(desktop && support.workspaceClone ? [PEER_PROJECT_CLONE_FEATURE] : []),
    ...(desktop && support.peerRoutes ? ["peer-routes-v1"] : []),
    ...(phone && support.providers ? [AIDEN_REMOTE_PROVIDER_CREATE_FEATURE] : []),
    ...(phone && support.readAloud ? [REMOTE_TTS_FEATURE] : []),
    ...(phone && support.speech ? [AIDEN_REMOTE_SPEECH_REQUEST_GZIP_FEATURE] : []),
    ...(support.chatSummaries ? [AIDEN_REMOTE_CHAT_SUMMARY_FEATURE] : []),
    ...(support.readState ? [AIDEN_REMOTE_CHAT_READ_STATE_FEATURE] : []),
    // Inbox triage (revision 52): every device type; the route still needs `chat:write`.
    ...(support.triage ? [AIDEN_REMOTE_CHAT_TRIAGE_FEATURE] : []),
    ...(desktop && support.inboxSignals ? [AIDEN_REMOTE_INBOX_SIGNALS_FEATURE] : []),
    ...(support.tasks ? [AIDEN_REMOTE_CHAT_TASKS_FEATURE] : []),
    ...(support.agents ? [AIDEN_REMOTE_CHAT_AGENTS_FEATURE] : []),
    ...(support.agentInterrupt ? [AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE] : []),
    ...(support.runInput ? [AIDEN_REMOTE_CHAT_RUN_INPUT_FEATURE] : []),
    ...(support.questionPrompts ? [AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE] : []),
    ...(support.skills ? [AIDEN_REMOTE_CHAT_SKILLS_FEATURE] : []),
    ...(support.messagesWindow
      ? [
          AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_FEATURE,
          AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_METADATA_FEATURE,
        ]
      : []),
    ...(support.visuals ? [AIDEN_REMOTE_CHAT_VISUALS_FEATURE] : []),
    ...(support.visualViewer ? [AIDEN_REMOTE_CHAT_VISUAL_VIEWER_FEATURE] : []),
    ...(support.browserRecordings ? [AIDEN_REMOTE_CHAT_BROWSER_RECORDINGS_FEATURE] : []),
    ...(support.fork ? [AIDEN_REMOTE_CHAT_FORK_FEATURE] : []),
    ...(support.forkSummary ? [AIDEN_REMOTE_CHAT_FORK_SUMMARY_FEATURE] : []),
    // Host-wide features are announced to desktops only.
    ...(desktop && support.hostEvents ? [AIDEN_REMOTE_HOST_EVENTS_FEATURE] : []),
    ...(desktop && support.runs
      ? [AIDEN_REMOTE_RUN_STREAMS_FEATURE, AIDEN_REMOTE_RUN_CONTROL_FEATURE]
      : []),
    ...(desktop && support.pairingRequests ? [AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE] : []),
    // The composer context meter for a paired Mac's chat (contract revision 41).
    ...(desktop && support.contextPressure ? [AIDEN_REMOTE_CHAT_CONTEXT_PRESSURE_FEATURE] : []),
    // Phones get only the phone-scoped run subset (contract revision 24).
    ...(phone && support.runs ? [AIDEN_REMOTE_PHONE_RUN_CONTROL_FEATURE] : []),
    // Bots rework (contract revision 25): each token is announced only
    // while the route it gates is wired.
    ...(support.botDelete ? [AIDEN_REMOTE_BOT_DELETE_FEATURE] : []),
    ...(support.botSessions ? [AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE] : []),
    ...(support.botRoutines ? [AIDEN_REMOTE_BOT_ROUTINES_FEATURE] : []),
    ...(support.botConnectionRequests ? [AIDEN_REMOTE_BOT_CONNECTION_REQUESTS_FEATURE] : []),
    // Bot presets fill a phone's empty Bots home; desktops never read the
    // presets routes, so they are not told (contract revision 51, which keeps
    // a fully wired host's desktop list within the 32 tokens shipped clients accept).
    ...(phone && support.botPresets ? [AIDEN_REMOTE_BOT_PRESETS_FEATURE] : []),
    // Bot memory and proactivity (contract revision 27).
    ...(support.botMemory ? [AIDEN_REMOTE_BOT_MEMORY_FEATURE] : []),
    ...(support.botProactive ? [AIDEN_REMOTE_BOT_PROACTIVE_FEATURE] : []),
    // Bot chat activity on phones (contract revision 30).
    ...(support.botActivity ? [AIDEN_REMOTE_BOT_ACTIVITY_FEATURE] : []),
    // Bot message attachments (contract revision 33).
    ...(support.botAttachments ? [AIDEN_REMOTE_BOT_ATTACHMENTS_FEATURE] : []),
    // Spending limits (contract revision 47): the Mac shows its own notices.
    ...(phone && support.spending ? [AIDEN_REMOTE_SPENDING_LIMITS_FEATURE] : []),
    // The phone simulator viewer (contract revision 26); sharing consent is reported by `/simulators`.
    ...(phone && support.mobileSimulators ? [AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE] : []),
  ];
}

/**
 * A phone's run grants never widen what it may already do in a chat (contract
 * revision 24): each run route also requires the phone's own per-chat grant.
 * Desktops keep the host-wide authority their run grant carries.
 */
function requirePhoneRunGrant(
  device: AidenRemoteRouterAuthenticatedDevice,
  capability: AidenRemoteCapability,
): void {
  if (isDesktopDevice(device) || device.capabilities.has(capability)) return;
  throw new AidenRemoteServiceError(
    "capability_denied",
    "This device does not have access to that Aiden capability.",
    403,
  );
}

/**
 * `GET /simulators` takes no query, or exactly `chatId=<id>` (contract
 * revision 25). Anything else is refused rather than ignored.
 */
function simulatorListChatId(query: string): string | undefined {
  if (!query) return undefined;
  const match = /^chatId=([A-Za-z0-9._:-]{1,128})$/u.exec(query);
  if (!match) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The simulator list query is invalid.",
      400,
    );
  }
  return match[1]!;
}

/** `/health` takes no query, or exactly `detail=host` for the desktop descriptor. */
function healthDetailQuery(query: string): boolean {
  if (!query) return false;
  if (query === "detail=host") return true;
  throw new AidenRemoteServiceError("invalid_request", "The health query is invalid.", 400);
}

function readLastEventLoopStall(
  dependencies: AidenRemoteRouterDependencies,
): AidenRemoteEventLoopStall | undefined {
  if (!dependencies.lastEventLoopStall) return undefined;
  try {
    return dependencies.lastEventLoopStall();
  } catch {
    return undefined;
  }
}

function chatMessagesQuery(query: string): { before?: string; limit: number } {
  let before: string | undefined;
  let limit: number | undefined;
  for (const component of query ? query.split("&") : []) {
    const separator = component.indexOf("=");
    const name = separator < 0 ? component : component.slice(0, separator);
    const value = separator < 0 ? "" : component.slice(separator + 1);
    if (name === "before" && before === undefined && /^[A-Za-z0-9._:-]{1,128}$/u.test(value)) {
      before = value;
    } else if (name === "limit" && limit === undefined && /^[1-9]\d{0,3}$/u.test(value)) {
      limit = Number(value);
      if (limit > AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT) {
        throw new AidenRemoteServiceError(
          "invalid_request",
          `The message window limit must be between 1 and ${AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT}.`,
          400,
        );
      }
    } else {
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The message window query is invalid.",
        400,
      );
    }
  }
  return {
    ...(before === undefined ? {} : { before }),
    limit: limit ?? AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_DEFAULT_LIMIT,
  };
}

/** `GET /bots/{botId}/session/entries`: `before` is required, `limit` optional (1 to 200). */
function botSessionPageQuery(query: string): { before: string; limit?: number } {
  let before: string | undefined;
  let limit: number | undefined;
  for (const component of query ? query.split("&") : []) {
    const separator = component.indexOf("=");
    const name = separator < 0 ? component : component.slice(0, separator);
    const value = separator < 0 ? "" : component.slice(separator + 1);
    if (name === "before" && before === undefined && /^[A-Za-z0-9._:-]{1,128}$/u.test(value))
      before = value;
    else if (
      name === "limit" &&
      limit === undefined &&
      /^[1-9]\d{0,2}$/u.test(value) &&
      Number(value) <= AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
    )
      limit = Number(value);
    else
      throw new AidenRemoteServiceError(
        "invalid_request",
        "The session page query is invalid.",
        400,
      );
  }
  if (before === undefined)
    throw new AidenRemoteServiceError("invalid_request", "The session page query is invalid.", 400);
  return { before, ...(limit === undefined ? {} : { limit }) };
}

/**
 * The host-feed cursor from `?after=` or `Last-Event-ID`. The value is opaque
 * here; the feed answers anything it does not recognise with a snapshot.
 */
function hostFeedCursor(request: IncomingMessage, query: string): string | undefined {
  let after: string | undefined;
  if (query) {
    if (!query.startsWith("after=") || query.includes("&")) {
      throw new AidenRemoteServiceError("invalid_request", "The feed cursor is invalid.", 400);
    }
    after = decodeURIComponent(query.slice("after=".length));
  }
  const lastEventId = request.headers["last-event-id"];
  if (Array.isArray(lastEventId)) {
    throw new AidenRemoteServiceError("invalid_request", "Last-Event-ID is invalid.", 400);
  }
  if (after !== undefined && lastEventId !== undefined && after !== lastEventId) {
    throw new AidenRemoteServiceError("invalid_request", "Stream cursors disagree.", 400);
  }
  const value = after ?? lastEventId;
  if (value === undefined || value === "") return undefined;
  if (!/^[\x21-\x7e]{1,128}$/u.test(value)) {
    throw new AidenRemoteServiceError("invalid_request", "The feed cursor is invalid.", 400);
  }
  return value;
}

function hostRunsUnavailable(): AidenRemoteServiceError {
  return new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
}

function agentInterruptSupported(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    progressCapabilitySupported(dependencies, "agents:read") &&
    typeof dependencies.chatProgress?.interruptAgent === "function" &&
    dependencies.chatProgress.supportsAgentInterrupt !== false
  );
}

function agentControlSupported(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    progressCapabilitySupported(dependencies, "agents:read") &&
    dependencies.chatProgress?.supportsAgentControl === true &&
    (typeof dependencies.chatProgress.steerAgent === "function" ||
      typeof dependencies.chatProgress.retryAgent === "function" ||
      typeof dependencies.chatProgress.detachAgent === "function" ||
      typeof dependencies.chatProgress.discardAgentWorktree === "function")
  );
}

function agentQuestionsSupported(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    progressCapabilitySupported(dependencies, "agents:read") &&
    dependencies.chatProgress?.supportsAgentQuestions === true &&
    typeof dependencies.chatProgress.answerAgentQuestion === "function"
  );
}

function agentWorkflowResumeSupported(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    progressCapabilitySupported(dependencies, "agents:read") &&
    dependencies.chatProgress?.supportsWorkflowResume === true &&
    typeof dependencies.chatProgress.resumeWorkflow === "function"
  );
}

/** Revision 30: the activity frames and the Chat activity field ship together, or not at all. */
function botActivityWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.botSessions?.supportsActivity === true &&
    dependencies.bots?.supportsChatActivity === true
  );
}

function botMessagingWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.bots?.supportsBotMessaging === true &&
    typeof dependencies.bots.updateMessaging === "function"
  );
}

function holdsBotMessaging(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:messaging") && botMessagingWired(dependencies);
}

/** Revision 39: schedule cards ride on stream approvals and phone run approvals. */
function scheduleCardsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(dependencies.streams || dependencies.hostRuns);
}

/** Revision 61: typed cards ride on stream approvals, phone run approvals and Bot approvals. */
function approvalCardsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return Boolean(dependencies.streams || dependencies.hostRuns || dependencies.botSessions);
}
function holdsApprovalCards(
  device: Pick<AidenRemoteRouterAuthenticatedDevice, "capabilities">,
): boolean {
  return device.capabilities.has("approval:cards");
}
/** Revision 69: a card holder that also reads a shell card's plain words. */
function holdsApprovalPlainWords(
  device: Pick<AidenRemoteRouterAuthenticatedDevice, "capabilities">,
): boolean {
  return holdsApprovalCards(device) && device.capabilities.has("approval:plain-words");
}
/** Revision 71: a roster reader that also accepts sanitized agent worktree summaries. */
function holdsAgentWorktrees(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:worktrees") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 72: a roster reader that also accepts background execution metadata. */
function holdsAgentBackground(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:background-v1") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 74: a roster reader that also accepts pending helper questions. */
function holdsAgentQuestions(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:questions-v1") &&
    agentQuestionsSupported(dependencies)
  );
}
/** Revision 75: a roster reader that also accepts verifying milestone and closed-enum acceptance status. */
function holdsAgentAcceptance(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:acceptance-v1") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 76: a roster reader that also accepts sanitized custom agent display names. */
function holdsAgentCustom(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:custom-v1") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 77: a roster reader that also accepts sanitized modelLabel, effort, and numeric usage. */
function holdsAgentUsage(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:usage-v1") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 78: a roster reader that also accepts closed watchdogStatus enum values. */
function holdsAgentWatchdog(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:watchdog-v1") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 79: a roster reader that also accepts closed workflow metadata and workflow milestones. */
function holdsAgentWorkflows(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsProgressCapabilities === true &&
    device.capabilities.has("agents:read") &&
    device.capabilities.has("agents:workflows-v1") &&
    progressCapabilitySupported(dependencies, "agents:read")
  );
}
/** Revision 80: a roster reader that also accepts `"stage_reused"` milestone and `canResumeWorkflow`. */
function holdsAgentWorkflowResume(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    holdsAgentWorkflows(device, dependencies) &&
    device.capabilities.has("agents:workflow-resume-v1")
  );
}
function agentRosterOptions(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "capabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
):
  | {
      includeWorktrees?: boolean;
      includeBackground?: boolean;
      includeQuestions?: boolean;
      includeAcceptance?: boolean;
      includeCustomAgents?: boolean;
      includeUsage?: boolean;
      includeWatchdog?: boolean;
      includeWorkflows?: boolean;
      includeWorkflowResume?: boolean;
    }
  | undefined {
  const includeWorktrees = holdsAgentWorktrees(device, dependencies);
  const includeBackground = holdsAgentBackground(device, dependencies);
  const includeQuestions = holdsAgentQuestions(device, dependencies);
  const includeAcceptance = holdsAgentAcceptance(device, dependencies);
  const includeCustomAgents = holdsAgentCustom(device, dependencies);
  const includeUsage = holdsAgentUsage(device, dependencies);
  const includeWatchdog = holdsAgentWatchdog(device, dependencies);
  const includeWorkflows = holdsAgentWorkflows(device, dependencies);
  const includeWorkflowResume = holdsAgentWorkflowResume(device, dependencies);
  if (
    !includeWorktrees &&
    !includeBackground &&
    !includeQuestions &&
    !includeAcceptance &&
    !includeCustomAgents &&
    !includeUsage &&
    !includeWatchdog &&
    !includeWorkflows &&
    !includeWorkflowResume
  ) {
    return undefined;
  }
  return {
    ...(includeWorktrees ? { includeWorktrees: true } : {}),
    ...(includeBackground ? { includeBackground: true } : {}),
    ...(includeQuestions ? { includeQuestions: true } : {}),
    ...(includeAcceptance ? { includeAcceptance: true } : {}),
    ...(includeCustomAgents ? { includeCustomAgents: true } : {}),
    ...(includeUsage ? { includeUsage: true } : {}),
    ...(includeWatchdog ? { includeWatchdog: true } : {}),
    ...(includeWorkflows ? { includeWorkflows: true } : {}),
    ...(includeWorkflowResume ? { includeWorkflowResume: true } : {}),
  };
}
/** Revision 61: the Mac's approval mode and rules page. */
function approvalSettingsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return dependencies.approvalSettings !== undefined;
}
function botSettingsChangesWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.botSessions?.supportsSettingsChanges === true &&
    typeof dependencies.botSessions.respondSettingsChange === "function"
  );
}
function holdsBotSettingsChanges(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:settings-changes") && botSettingsChangesWired(dependencies);
}
function botSuggestionsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.botSessions?.supportsSuggestions === true &&
    typeof dependencies.botSessions.respondLesson === "function"
  );
}
function holdsBotSuggestions(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:suggestions") && botSuggestionsWired(dependencies);
}
function botTemplatesWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.botSessions?.supportsTemplates === true &&
    typeof dependencies.botSessions.templates === "function"
  );
}
function holdsBotTemplates(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:templates") && botTemplatesWired(dependencies);
}

/** The `schedule` card is sent only to a device that opted in and may read schedules. */
function holdsScheduleCards(
  device: Pick<AidenRemoteRouterAuthenticatedDevice, "capabilities">,
): boolean {
  return device.capabilities.has("schedule:cards") && device.capabilities.has("schedule:read");
}

function botAllowedWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    typeof dependencies.botAllowed?.list === "function" &&
    typeof dependencies.botAllowed.remove === "function"
  );
}
function holdsBotAllowed(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:allowed") && botAllowedWired(dependencies);
}
function botAllowedCursorQuery(query: string): string | undefined {
  const cursor = strictQueryParams(query, ["cursor"], "The allow list query is invalid.").get(
    "cursor",
  );
  if (cursor === null) return undefined;
  try {
    return parseAidenRemoteBotAllowedCursor(cursor);
  } catch {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The allow list cursor is invalid. Refresh the list.",
      400,
      true,
    );
  }
}

/** Revision 56: plan projection and response ship together. */
function botPlansWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.botSessions?.supportsPlans === true &&
    typeof dependencies.botSessions.respondPlan === "function"
  );
}
function holdsBotPlans(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:plans") && botPlansWired(dependencies);
}

/** Revision 55: the request bridge and answer route ship together. */
function botAccessRequestsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    dependencies.botSessions?.supportsAccessRequests === true &&
    typeof dependencies.botSessions.answerAccessRequest === "function"
  );
}
function holdsBotAccessRequests(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:access-requests") && botAccessRequestsWired(dependencies);
}

/** Revision 37: hand-off, pause and holder projection ship together. */
function botHandoffsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const sessions = dependencies.botSessions;
  return (
    sessions?.supportsHandoffs === true &&
    typeof sessions.answerHandoff === "function" &&
    typeof sessions.openHandoffOnMac === "function" &&
    typeof sessions.pause === "function" &&
    typeof sessions.unpause === "function"
  );
}

/** Whether this device is sent revision-37 hand-off and pause shapes. */
function holdsBotHandoffs(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:handoffs") && botHandoffsWired(dependencies);
}

/** Whether this device is also told when a hand-off card takes no note (revision 40). */
function holdsBotHandoffNotes(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:handoff-notes") && holdsBotHandoffs(device, dependencies);
}

/** Whether this device is also told when a hand-off step is on the Bot's own screen (revision 43). */
function holdsBotHandoffOnMac(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:handoff-on-mac") && holdsBotHandoffs(device, dependencies);
}

/** Revision 45: shared-image entries and their byte route ship together, or not at all. */
function botImagesWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const sessions = dependencies.botSessions;
  return sessions?.supportsSharedImages === true && typeof sessions.sharedImage === "function";
}

/** Whether this device is sent `shared_image` entries (revision 45). */
function holdsBotImages(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:images") && botImagesWired(dependencies);
}

/** A revision-37 route: not_found where unwired, capability_denied without `bot:handoffs`. */
function requireBotHandoffs(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): NonNullable<AidenRemoteRouterDependencies["botSessions"]> {
  if (!botHandoffsWired(dependencies)) {
    throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
  }
  requireDeviceCapabilities(device, ["bot:read", "bot:handoffs"]);
  return dependencies.botSessions!;
}

/**
 * Revision 42: the issue act route and the holder projection ship together,
 * or not at all.
 */
function botIssuesWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const sessions = dependencies.botSessions;
  return sessions?.supportsIssues === true && typeof sessions.actIssue === "function";
}

/** Whether this device is sent revision-42 issue shapes. */
function holdsBotIssues(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:issues") && botIssuesWired(dependencies);
}

/** A revision-42 route: not_found where unwired, capability_denied without `bot:issues`. */
function requireBotIssues(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): NonNullable<AidenRemoteRouterDependencies["botSessions"]> {
  if (!botIssuesWired(dependencies)) {
    throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
  }
  requireDeviceCapabilities(device, ["bot:read", "bot:issues"]);
  return dependencies.botSessions!;
}

/** One Bot summary as this device reads it: `paused` (revision 37) and `issueCount` (revision 42). */
async function botSummaryForAudience(
  summary: AidenRemoteBotSummary,
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): Promise<AidenRemoteBotSummary> {
  summary = await issueCountForAudience(summary, device, dependencies);
  return projectBotSummaryIssuesForAudience(
    projectBotSummaryForAudience(summary, { handoffs: holdsBotHandoffs(device, dependencies) }),
    { issues: holdsBotIssues(device, dependencies) },
  );
}

async function issueCountForAudience<T extends { id: string; issueCount?: number }>(
  summary: T,
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): Promise<T> {
  if (
    !holdsBotIssues(device, dependencies) ||
    holdsBotAccessRequests(device, dependencies) ||
    !dependencies.botSessions?.openIssueCount
  )
    return summary;
  const { issueCount: _hidden, ...rest } = summary;
  const count = await dependencies.botSessions.openIssueCount(summary.id, {
    accessRequests: false,
  });
  return { ...rest, ...(count > 0 ? { issueCount: count } : {}) } as T;
}

/** Revision 50: raw picture uploads ride the chat and Bot upload routes. */
function rawUploadsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    typeof dependencies.chats?.uploadAttachment === "function" || botAttachmentsWired(dependencies)
  );
}

/** Revision 33: uploads, removals and `attachmentIds` ship together, or not at all. */
function botAttachmentsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const sessions = dependencies.botSessions;
  return (
    sessions?.supportsAttachments === true &&
    typeof sessions.uploadAttachment === "function" &&
    typeof sessions.removeAttachment === "function"
  );
}

/**
 * The one place a Bot detail leaves the router (create, get, PATCH, avatar
 * DELETE): `chatActivity` only for `bot:activity` holders, and `paused` (with
 * the `paused` session state) only for `bot:handoffs` holders, so an older
 * phone never sees either field whichever route returned the detail.
 */
async function writeBotDetail(
  response: ServerResponse,
  status: number,
  detail: AidenRemoteBotDetail,
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): Promise<void> {
  detail = await issueCountForAudience(detail, device, dependencies);
  const projected = projectBotSummaryIssuesForAudience(
    projectBotDetailForAudience(detail, { handoffs: holdsBotHandoffs(device, dependencies) }),
    { issues: holdsBotIssues(device, dependencies) },
  );
  const { chatActivity, botMessaging, ...visible } = projected;
  writeJson(response, status, {
    ...visible,
    ...(device.capabilities.has("bot:activity") && chatActivity ? { chatActivity } : {}),
    ...(holdsBotMessaging(device, dependencies) && botMessaging ? { botMessaging } : {}),
  });
}

function botRoutineModelsWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const port = dependencies.botRoutineModels;
  return (
    !!port &&
    (["read", "catalog", "save", "readRuns", "resumeStatus", "listRoutines"] as const).every(
      (method) => typeof port[method] === "function",
    )
  );
}
function botPeersWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const port = dependencies.botPeers;
  return (
    !!port &&
    (port.isReady === undefined ||
      (typeof port.isReady === "function" && port.isReady() === true)) &&
    (["settings", "catalog", "mutate", "exchanges", "exchange", "stop", "evidence"] as const).every(
      (method) => typeof port[method] === "function",
    )
  );
}
/** Revision 68: the `needsYou` signal ships only where the host can compute it. */
function botNeedsYouWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return typeof dependencies.botNeedsYou === "function" && dependencies.bots !== undefined;
}
function holdsBotNeedsYou(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:needs-you") && botNeedsYouWired(dependencies);
}
/** Revision 68: `needsYou: true` on the summaries of Bots waiting on the person, for holders only. */
async function withBotNeedsYou(
  summaries: readonly AidenRemoteBotSummary[],
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): Promise<AidenRemoteBotSummary[]> {
  const visible = summaries.map(({ needsYou: _hidden, ...summary }) => summary);
  if (!holdsBotNeedsYou(device, dependencies) || visible.length === 0) return visible;
  // A failed read leaves the list as it was, without the signal.
  const waiting = await dependencies.botNeedsYou!(visible.map(({ id }) => id)).catch(
    () => new Set<string>(),
  );
  return visible.map((summary) =>
    waiting.has(summary.id) ? { ...summary, needsYou: true as const } : summary,
  );
}
/** Revision 71: recency ships only where the host can read each Bot's live summary. */
function botLastActiveWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return typeof dependencies.botRecency === "function" && dependencies.bots !== undefined;
}
function holdsBotLastActive(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return device.capabilities.has("bot:last-active") && botLastActiveWired(dependencies);
}
/** Revision 71: `lastActiveAt` and `lastTurnEnd` on Bot summaries, for holders only. */
async function withBotRecency(
  summaries: readonly AidenRemoteBotSummary[],
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): Promise<AidenRemoteBotSummary[]> {
  const visible = summaries.map(({ lastActiveAt: _at, lastTurnEnd: _end, ...summary }) => summary);
  if (!holdsBotLastActive(device, dependencies) || visible.length === 0) return visible;
  // A failed read leaves the list as it was, without recency.
  const recency = await dependencies.botRecency!(visible.map(({ id }) => id)).catch(
    () => new Map<string, AidenRemoteBotRecency>(),
  );
  return visible.map((summary) => {
    const entry = recency.get(summary.id);
    if (!entry) return summary;
    const at = entry.lastActiveAt;
    const lastActiveAt =
      typeof at === "number" && Number.isFinite(at) && at > 0
        ? new Date(at).toISOString()
        : undefined;
    return {
      ...summary,
      ...(lastActiveAt ? { lastActiveAt } : {}),
      ...(entry.lastTurnEnd ? { lastTurnEnd: entry.lastTurnEnd } : {}),
    };
  });
}
/** Revision 71: the saved text on `memory_update` entries, beside `bot:cards`. */
function botMemoryTextWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return dependencies.botSessions !== undefined;
}
function holdsBotMemoryText(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.capabilities.has("bot:memory-text") &&
    device.capabilities.has("bot:cards") &&
    botMemoryTextWired(dependencies)
  );
}
function holdsBotPeers(
  device: AidenRemoteRouterAuthenticatedDevice,
  dependencies: AidenRemoteRouterDependencies,
): boolean {
  return (
    device.acceptsBotCapabilities === true &&
    device.capabilities.has("bot:peers") &&
    botPeersWired(dependencies)
  );
}
function botOpenWorkWired(dependencies: AidenRemoteRouterDependencies): boolean {
  return (
    typeof dependencies.botOpenWork?.snapshot === "function" &&
    typeof dependencies.botOpenWork?.mutateByPerson === "function" &&
    typeof dependencies.botOpenWork?.evidence === "function"
  );
}
function botWatchesWired(dependencies: AidenRemoteRouterDependencies): boolean {
  const port = dependencies.botWatches;
  return (
    !!port &&
    (
      [
        "list",
        "discoverSources",
        "create",
        "update",
        "setEnabled",
        "remove",
        "testCheck",
        "runNow",
      ] as const
    ).every((key) => typeof port[key] === "function")
  );
}
async function callBotWatch<T>(operation: () => Promise<T>): Promise<T> {
  try {
    return await operation();
  } catch (error) {
    if (!(error instanceof BotConnectorWatchError)) throw error;
    const code = error.code === "unavailable" ? "capability_denied" : error.code;
    const status =
      code === "not_found"
        ? 404
        : code === "invalid_request"
          ? 400
          : code === "capability_denied"
            ? 403
            : code === "idempotency_capacity"
              ? 429
              : 409;
    throw new AidenRemoteServiceError(
      code,
      error.message,
      status,
      code === "idempotency_capacity",
      typeof error.details?.currentRevision === "string"
        ? { currentRevision: error.details.currentRevision }
        : undefined,
    );
  }
}

interface OptInCapabilityGroup {
  readonly capabilities: readonly AidenRemoteCapability[];
  /** Offered only to a device paired with Bot capabilities. */
  readonly requiresBot?: true;
  readonly wired: (dependencies: AidenRemoteRouterDependencies) => boolean;
  /**
   * The 404 text `POST /device/capabilities` sends while the group is not
   * wired. Omitted for routine models, peers, open work and watches, which
   * negotiation checks only against the advertised list.
   */
  readonly unavailable?: string;
}

/**
 * Opt-in capability groups in `/server` advertisement order, which is
 * wire-visible. Each is offered only while `wired` holds. Live voice keeps
 * its own phone-only rule beside this table.
 */
const OPT_IN_CAPABILITY_GROUPS: readonly OptInCapabilityGroup[] = [
  // Revision 27: the card opt-in is offered wherever Bot sessions are served.
  {
    capabilities: AIDEN_REMOTE_BOT_CARD_CAPABILITIES,
    requiresBot: true,
    wired: (d) => Boolean(d.botSessions),
    unavailable: "Bot sessions are unavailable on this Aiden installation.",
  },
  // Revision 30: activity frames and the detail field.
  {
    capabilities: AIDEN_REMOTE_BOT_ACTIVITY_CAPABILITIES,
    requiresBot: true,
    wired: botActivityWired,
    unavailable: "Bot chat activity is unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES,
    requiresBot: true,
    wired: botMessagingWired,
    unavailable: "Bot messaging is unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_ALLOWED_CAPABILITIES,
    requiresBot: true,
    wired: botAllowedWired,
    unavailable: "Bot allow lists are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_PLAN_CAPABILITIES,
    requiresBot: true,
    wired: botPlansWired,
    unavailable: "Bot plans are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_ACCESS_REQUEST_CAPABILITIES,
    requiresBot: true,
    wired: botAccessRequestsWired,
    unavailable: "Bot access requests are unavailable on this Aiden installation.",
  },
  // Revision 37: hand-off and pause shapes, while their routes are wired.
  {
    capabilities: AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
    requiresBot: true,
    wired: botHandoffsWired,
    unavailable: "Bot hand-offs are unavailable on this Aiden installation.",
  },
  // Revision 45: shared-image entries, while their route is wired.
  {
    capabilities: AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
    requiresBot: true,
    wired: botImagesWired,
    unavailable: "Bot images are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_ROUTINE_MODEL_CAPABILITIES,
    requiresBot: true,
    wired: botRoutineModelsWired,
  },
  { capabilities: AIDEN_REMOTE_BOT_PEER_CAPABILITIES, requiresBot: true, wired: botPeersWired },
  // Revision 68: which Bots wait on the person.
  {
    capabilities: AIDEN_REMOTE_BOT_NEEDS_YOU_CAPABILITIES,
    requiresBot: true,
    wired: botNeedsYouWired,
    unavailable: "Bot attention is unavailable on this Aiden installation.",
  },
  // Revision 71: display opt-ins; the memory text is read only with bot:cards.
  {
    capabilities: AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
    requiresBot: true,
    wired: botLastActiveWired,
    unavailable: "Bot recency is unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
    requiresBot: true,
    wired: botMemoryTextWired,
    unavailable: "Bot sessions are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_OPEN_WORK_CAPABILITIES,
    requiresBot: true,
    wired: botOpenWorkWired,
  },
  { capabilities: AIDEN_REMOTE_BOT_WATCH_CAPABILITIES, requiresBot: true, wired: botWatchesWired },
  // Revision 42: issue cards, while the issue act route is wired.
  {
    capabilities: AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
    requiresBot: true,
    wired: botIssuesWired,
    unavailable: "Bot issues are unavailable on this Aiden installation.",
  },
  // Revision 39: a display opt-in for any device type; it never changes canAllow.
  {
    capabilities: AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
    wired: scheduleCardsWired,
    unavailable: "Schedule cards are unavailable on this Aiden installation.",
  },
  // Revision 61: typed approval cards; answers still need approval:respond.
  {
    capabilities: AIDEN_REMOTE_APPROVAL_CARD_CAPABILITIES,
    wired: approvalCardsWired,
    unavailable: "Approval cards are unavailable on this Aiden installation.",
  },
  // Revision 69: display-only plain words on shell cards, beside the typed cards.
  {
    capabilities: AIDEN_REMOTE_APPROVAL_PLAIN_WORDS_CAPABILITIES,
    wired: approvalCardsWired,
    unavailable: "Approval cards are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_APPROVAL_SETTINGS_CAPABILITIES,
    wired: approvalSettingsWired,
    unavailable: "Approval settings are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_SETTINGS_CHANGE_CAPABILITIES,
    requiresBot: true,
    wired: botSettingsChangesWired,
    unavailable: "Bot settings changes are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_SUGGESTION_CAPABILITIES,
    requiresBot: true,
    wired: botSuggestionsWired,
    unavailable: "Bot suggestions are unavailable on this Aiden installation.",
  },
  {
    capabilities: AIDEN_REMOTE_BOT_TEMPLATE_CAPABILITIES,
    requiresBot: true,
    wired: botTemplatesWired,
    unavailable: "Bot templates are unavailable on this Aiden installation.",
  },
  // Revision 49: while the host runs background jobs.
  {
    capabilities: AIDEN_REMOTE_CHAT_JOB_CAPABILITIES,
    wired: (d) => Boolean(d.backgroundJobs),
    unavailable: "Background jobs are unavailable on this Aiden installation.",
  },
  // Revision 50: raw picture uploads, while chat or Bot uploads are served.
  {
    capabilities: AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES,
    wired: rawUploadsWired,
    unavailable: "Picture uploads are unavailable on this Aiden installation.",
  },
  // Revision 53: while the host makes worktrees for phones.
  {
    capabilities: AIDEN_REMOTE_CHAT_NEW_WORKTREE_CAPABILITIES,
    wired: newWorktreesWired,
    unavailable: "New worktrees are unavailable on this Aiden installation.",
  },
  // Revision 64: while the host can continue a chat elsewhere.
  {
    capabilities: AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES,
    wired: continueInNewChatWired,
    unavailable: "Continuing in a new chat is unavailable on this Aiden installation.",
  },
  // Revision 65: while stream event replay is served.
  {
    capabilities: AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES,
    wired: streamSnapshotReasonsWired,
    unavailable: "Stream snapshot reasons are unavailable on this Aiden installation.",
  },
  // Revision 70: while turns can save the chat's own model selection.
  {
    capabilities: AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES,
    wired: agentSliderWired,
    unavailable: "The Agent Slider is unavailable on this Aiden installation.",
  },
];

/** Negotiation lookup: each capability of a group that carries its own 404 text. */
const OPT_IN_CAPABILITY_GROUP_BY_CAPABILITY = new Map<
  string,
  OptInCapabilityGroup & { readonly unavailable: string }
>(
  OPT_IN_CAPABILITY_GROUPS.flatMap((group) => {
    const { unavailable } = group;
    return unavailable === undefined
      ? []
      : group.capabilities.map((capability) => [capability, { ...group, unavailable }] as const);
  }),
);

/**
 * Revision 73 phone-oriented delegated-agent opt-ins. Desktops never negotiate
 * or read these capabilities, and omitting them for desktop audiences keeps
 * `/server.serverCapabilities` within `AIDEN_REMOTE_MAX_DESKTOP_SERVER_CAPABILITIES`
 * (64) so already-shipped `<= 0.73.0` desktop builds can still connect.
 */
const AIDEN_REMOTE_PHONE_AGENT_OPT_IN_CAPABILITIES: readonly string[] = [
  ...AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES,
  ...AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES,
];

export function advertisedServerCapabilities(
  device: Pick<
    AidenRemoteRouterAuthenticatedDevice,
    "type" | "acceptsBotCapabilities" | "acceptsProgressCapabilities"
  >,
  dependencies: AidenRemoteRouterDependencies,
): AidenRemoteCapability[] {
  const phoneAgentOptIns = !isDesktopDevice(device) && device.acceptsProgressCapabilities === true;
  return [
    ...AIDEN_REMOTE_LEGACY_CAPABILITIES,
    ...(device.acceptsBotCapabilities === true ? AIDEN_REMOTE_BOT_CAPABILITIES : []),
    ...OPT_IN_CAPABILITY_GROUPS.flatMap((group) =>
      (!group.requiresBot || device.acceptsBotCapabilities === true) && group.wired(dependencies)
        ? group.capabilities
        : [],
    ),
    // Revision 72: offered to phones while Live is wired on this computer.
    ...(liveVoiceWired(dependencies) && !isDesktopDevice(device)
      ? AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES
      : []),
    // Revision 73: offered to phones while inbox hints or direct prompt snapshots are wired.
    ...(inboxEventsWired(dependencies) && !isDesktopDevice(device)
      ? AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES
      : []),
    ...(runPromptSnapshotWired(dependencies) && !isDesktopDevice(device)
      ? AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES
      : []),
    // Revision 75: offered to phones while host App Proposals are wired on this computer.
    ...(dependencies.appProposals !== undefined && !isDesktopDevice(device)
      ? AIDEN_REMOTE_APP_PROPOSALS_CAPABILITIES
      : []),
    // Revision 76: offered to phones only while device push registration and relay are wired.
    ...(pushAlertsWired(dependencies) && isPhoneDevice(device)
      ? AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES
      : []),
    ...(device.acceptsProgressCapabilities === true
      ? AIDEN_REMOTE_PROGRESS_CAPABILITIES.filter((capability) =>
          progressCapabilitySupported(dependencies, capability),
        )
      : []),
    // Revision 71: display-only worktree metadata on agent roster entries; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES
      : []),
    // Revision 72: background subagent execution metadata on agent roster entries; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES
      : []),
    // Revision 73: live delegated agent controls (steer, retry, detach, discard-worktree); pairs with agents:read & chat:write.
    ...(phoneAgentOptIns && agentControlSupported(dependencies)
      ? AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES
      : []),
    // Revision 74: pending delegated agent questions and answers; pairs with agents:read & chat:write.
    ...(phoneAgentOptIns && agentQuestionsSupported(dependencies)
      ? AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES
      : []),
    // Revision 75: display-only verifying milestone and closed-enum acceptance status; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES
      : []),
    // Revision 76: display-only sanitized custom agent slug; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES
      : []),
    // Revision 77: display-only modelLabel, effort, and numeric usage; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES
      : []),
    // Revision 78: display-only closed watchdogStatus enum; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES
      : []),
    // Revision 79: display-only closed workflow summary & workflow milestones; pairs with agents:read.
    ...(phoneAgentOptIns && progressCapabilitySupported(dependencies, "agents:read")
      ? AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES
      : []),
    // Revision 80: workflow resume & stage_reused milestone; pairs with agents:read, agents:workflows-v1, and chat:write.
    ...(phoneAgentOptIns && agentWorkflowResumeSupported(dependencies)
      ? AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES
      : []),
    // Desktop-only: phones and tablets are never told this vocabulary exists.
    ...((device.type === "mac" || device.type === "linux") && dependencies.simulators?.host()
      ? AIDEN_REMOTE_SIMULATOR_CAPABILITIES
      : []),
    ...(isDesktopDevice(device) && device.acceptsProgressCapabilities === true
      ? AIDEN_REMOTE_HOST_CAPABILITIES.filter((capability) =>
          hostCapabilitySupported(dependencies, capability),
        )
      : []),
    // Phones are offered only the phone-scoped run subset (contract revision 24).
    ...(!isDesktopDevice(device)
      ? AIDEN_REMOTE_PHONE_RUN_CAPABILITIES.filter((capability) =>
          hostCapabilitySupported(dependencies, capability),
        )
      : []),
    // And the phone simulator viewer grant (contract revision 26).
    ...(!isDesktopDevice(device) && dependencies.simulators?.host("mobile")
      ? AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES
      : []),
  ];
}

function botCapabilityCatalogQuery(query: string): string | undefined {
  const botId = singleRawQueryValue(query, "botId", "The Bot capability catalog query is invalid.");
  if (botId === undefined) return undefined;
  if (!/^[A-Za-z0-9._:-]{1,160}$/u.test(botId)) {
    throw new AidenRemoteServiceError(
      "invalid_request",
      "The Bot capability catalog query is invalid.",
      400,
    );
  }
  return botId;
}

function botConversationsQuery(query: string): AidenRemoteBotConversationQuery {
  if (!query) return {};
  const params = strictQueryParams(
    query,
    ["cursor", "query", "botId", "limit"],
    "The Bot inbox query is invalid.",
  );
  const value: Record<string, unknown> = {};
  const cursor = params.get("cursor");
  const search = params.get("query");
  const botId = params.get("botId");
  const limit = params.get("limit");
  if (cursor !== null) value.cursor = cursor;
  if (search !== null) value.query = search;
  if (botId !== null) value.botId = botId;
  if (limit !== null) {
    if (!/^(?:[1-9]|[1-4][0-9]|50)$/u.test(limit)) {
      throw new AidenRemoteServiceError("invalid_request", "The Bot inbox query is invalid.", 400);
    }
    value.limit = Number(limit);
  }
  try {
    return parseAidenRemoteBotConversationQuery(value);
  } catch {
    throw new AidenRemoteServiceError("invalid_request", "The Bot inbox query is invalid.", 400);
  }
}

export interface AidenRemotePushCoordination {
  readonly devicePushLocks: Map<string, Promise<void>>;
  readonly pushIdempotency: Map<string, { fingerprint: string; status: number; body?: unknown }>;
  readonly pushIdempotencyInFlight: Map<
    string,
    { fingerprint: string; promise: Promise<{ status: number; body?: unknown }> }
  >;
}

export function createAidenRemotePushCoordination(): AidenRemotePushCoordination {
  return {
    devicePushLocks: new Map(),
    pushIdempotency: new Map(),
    pushIdempotencyInFlight: new Map(),
  };
}

export function createAidenRemoteRequestHandler(
  dependencies: AidenRemoteRouterDependencies,
): (request: IncomingMessage, response: ServerResponse) => void {
  /**
   * Revocation fence for a long-lived subscription, crossed synchronously at
   * registration. Like the simulator relay, it does not join the mutation
   * drain: revocation closes registered subscriptions through `revokeDevice`,
   * and this check refuses one whose admission was still awaiting.
   */
  const admitDevice = (deviceId: string) => () => {
    dependencies.devices.acquireDeviceAuthorization(deviceId, false)();
  };
  const pushCoordination = dependencies.pushCoordination ?? createAidenRemotePushCoordination();
  const { devicePushLocks, pushIdempotency, pushIdempotencyInFlight } = pushCoordination;
  const withDevicePushLock = async <T>(deviceId: string, fn: () => Promise<T>): Promise<T> => {
    const previous = devicePushLocks.get(deviceId) ?? Promise.resolve();
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const tail = previous.catch(() => undefined).then(() => gate);
    devicePushLocks.set(deviceId, tail);
    await previous.catch(() => undefined);
    try {
      return await fn();
    } finally {
      release?.();
      if (devicePushLocks.get(deviceId) === tail) {
        devicePushLocks.delete(deviceId);
      }
    }
  };
  const MAX_PUSH_IDEMPOTENCY_ENTRIES = 512;
  const runPushIdempotent = async (
    deviceId: string,
    scope: string,
    key: string,
    payload: unknown,
    execute: () => Promise<{ status: number; body?: unknown }>,
  ): Promise<{ status: number; body?: unknown }> => {
    const cacheKey = `${deviceId}\0${scope}\0${key}`;
    const fingerprint = createHash("sha256")
      .update(JSON.stringify(payload ?? null))
      .digest("hex");
    const cached = pushIdempotency.get(cacheKey);
    if (cached) {
      if (cached.fingerprint !== fingerprint) {
        throw new AidenRemoteServiceError(
          "idempotency_conflict",
          "This Idempotency-Key was already used with a different request.",
          409,
        );
      }
      return { status: cached.status, ...(cached.body !== undefined ? { body: cached.body } : {}) };
    }
    const inFlight = pushIdempotencyInFlight.get(cacheKey);
    if (inFlight) {
      if (inFlight.fingerprint !== fingerprint) {
        throw new AidenRemoteServiceError(
          "idempotency_conflict",
          "This Idempotency-Key was already used with a different request.",
          409,
        );
      }
      return inFlight.promise;
    }
    const promise = (async () => {
      const result = await execute();
      pushIdempotency.set(cacheKey, {
        fingerprint,
        status: result.status,
        ...(result.body !== undefined ? { body: result.body } : {}),
      });
      while (pushIdempotency.size > MAX_PUSH_IDEMPOTENCY_ENTRIES) {
        const oldest = pushIdempotency.keys().next().value;
        if (oldest === undefined) break;
        pushIdempotency.delete(oldest);
      }
      return result;
    })();
    pushIdempotencyInFlight.set(cacheKey, { fingerprint, promise });
    try {
      return await promise;
    } finally {
      if (pushIdempotencyInFlight.get(cacheKey)?.promise === promise) {
        pushIdempotencyInFlight.delete(cacheKey);
      }
    }
  };
  const writeNoContent = (res: ServerResponse): void => {
    const { "content-type": _contentType, ...headers } = responseHeaders();
    res.writeHead(204, headers);
    res.end();
  };
  return (request, response) => {
    negotiatedRequests.set(response, request);
    const id = requestId();
    const startedAt = dependencies.now();
    let route: Parameters<AidenRemoteRouterDependencies["log"]>[0]["route"] = "unknown";
    let deviceIdSuffix: string | undefined;
    let releaseDeviceAuthorization: (() => void) | undefined;
    let requestPath: string | undefined;
    const logRequest = (status: number, options: { errorCode?: string } = {}) => {
      const routePath =
        requestPath === undefined ? undefined : remoteRouteTemplate(route, requestPath);
      dependencies.log({
        requestId: id,
        route,
        method: request.method,
        ...(routePath !== undefined ? { routePath } : {}),
        status,
        latencyMs: Math.max(0, dependencies.now() - startedAt),
        ...(deviceIdSuffix ? { deviceIdSuffix } : {}),
        ...(options.errorCode ? { errorCode: options.errorCode } : {}),
      });
    };
    void (async () => {
      if (request.headers.origin !== undefined) {
        throw new AidenRemoteServiceError(
          "invalid_request",
          "Browser-origin requests are not accepted by Aiden Remote.",
          403,
        );
      }
      const target = requestTarget(request, dependencies.acceptStrippedBasePath === true);
      const { path, query } = target;
      requestPath = path;
      const authenticate = async (
        _request: IncomingMessage,
        _devices: Pick<AidenRemoteRouterDeviceRegistry, "authenticate">,
        capability: AidenRemoteCapability | readonly AidenRemoteCapability[],
      ): Promise<AidenRemoteRouterAuthenticatedDevice> => {
        const device = await authenticateCredential(request, dependencies.devices, capability);
        // Every authenticated operation crosses the synchronous revocation
        // fence. Only mutations participate in the drain; SSE/read lifetimes
        // must not postpone durable revocation or cleanup. Simulator controls
        // can wait minutes on a boot and are closed by `revokeDevice` instead.
        releaseDeviceAuthorization = dependencies.devices.acquireDeviceAuthorization(
          device.id,
          request.method !== "GET" &&
            path !== "/simulators" &&
            !path.startsWith("/simulators/") &&
            !/^\/bots\/[^/]+\/watches\/sources$/u.test(path),
        );
        deviceIdSuffix = device.id.slice(-8);
        return device;
      };
      const webhookMatch = /^\/hooks\/bot-routines\/([A-Za-z0-9_-]{20,100})$/u.exec(path);
      if (webhookMatch) {
        route = "botRoutineWebhook";
        // No body says whether a link exists: an unwired host is a plain 404.
        if (!dependencies.botRoutineWebhook) {
          response.writeHead(404, { "cache-control": "no-store" }).end();
          return;
        }
        if (request.method !== "POST") {
          response.writeHead(405, { allow: "POST" }).end();
          return;
        }
        requireNoQuery(query);
        const body = await readRawBody(request, BOT_ROUTINE_WEBHOOK_MAX_BYTES);
        const answer =
          body === undefined
            ? { status: 413 }
            : await dependencies.botRoutineWebhook({
                token: webhookMatch[1]!,
                ...(typeof request.headers["content-type"] === "string"
                  ? { contentType: request.headers["content-type"] }
                  : {}),
                body,
              });
        response.writeHead(answer.status, { "cache-control": "no-store" }).end();
        return;
      }
      const taskHookMatch = /^\/hooks\/tasks\/([A-Za-z0-9_-]{20,100})$/u.exec(path);
      if (taskHookMatch) {
        route = "taskTriggerWebhook";
        if (!dependencies.taskTriggerWebhook) {
          response.writeHead(404, { "cache-control": "no-store" }).end();
          return;
        }
        if (request.method !== "POST") {
          response.writeHead(405, { allow: "POST" }).end();
          return;
        }
        requireNoQuery(query);
        const token = taskHookMatch[1]!;
        const contentType =
          typeof request.headers["content-type"] === "string"
            ? request.headers["content-type"]
            : undefined;
        // An unknown link, too many calls or the wrong type is answered before any body is read.
        const admitted = await dependencies.taskTriggerWebhook.admit({
          token,
          ...(contentType ? { contentType } : {}),
        });
        if ("status" in admitted) {
          response.writeHead(admitted.status, { "cache-control": "no-store" }).end();
          return;
        }
        const body = await readRawBody(request, TASK_TRIGGER_WEBHOOK_MAX_BYTES);
        const signatureValue = admitted.signatureHeader
          ? request.headers[admitted.signatureHeader]
          : undefined;
        const answer =
          body === undefined
            ? await dependencies.taskTriggerWebhook.tooLarge({
                token,
                ...(admitted.admission ? { admission: admitted.admission } : {}),
              })
            : await dependencies.taskTriggerWebhook.deliver({
                token,
                ...(admitted.admission ? { admission: admitted.admission } : {}),
                ...(contentType ? { contentType } : {}),
                ...(typeof signatureValue === "string" ? { signature: signatureValue } : {}),
                body,
              });
        response.writeHead(answer.status, { "cache-control": "no-store" }).end();
        return;
      }
      if (request.method === "GET" && path === "/health") {
        route = "health";
        const detail = healthDetailQuery(query);
        const lastEventLoopStall = detail ? readLastEventLoopStall(dependencies) : undefined;
        // The default body stays exactly `{ok, protocolVersion}`; the
        // non-secret host descriptor is opt-in so strict decoders are unaffected.
        writeJson(response, 200, {
          ok: true,
          protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
          ...(detail
            ? {
                instanceId: dependencies.instanceId,
                displayName: dependencies.displayName(),
                ...(dependencies.platform ? { platform: dependencies.platform } : {}),
                contractRevision: AIDEN_REMOTE_CONTRACT_REVISION,
                pairingRequests: dependencies.pairingRequests?.accepting() === true,
                ...(lastEventLoopStall ? { lastEventLoopStall } : {}),
              }
            : {}),
        });
        return;
      }
      if (request.method === "POST" && path === "/pairing/exchange") {
        requireNoQuery(query);
        route = "pairingExchange";
        const result = await dependencies.pairing.exchange(
          await readJsonBody(request),
          sourceIdentity(request, dependencies.acceptStrippedBasePath === true),
        );
        writeJson(response, 200, result);
        return;
      }
      const pairingRequestMatch = /^\/pairing\/requests\/([A-Za-z0-9_-]{1,64})$/u.exec(path);
      const pairingRequestRevealMatch =
        /^\/pairing\/requests\/([A-Za-z0-9_-]{1,64})\/reveal$/u.exec(path);
      if (path === "/pairing/requests" || pairingRequestMatch || pairingRequestRevealMatch) {
        const requestIdSegment = pairingRequestMatch?.[1] ?? pairingRequestRevealMatch?.[1];
        route = pairingRequestMatch
          ? "pairingRequest"
          : pairingRequestRevealMatch
            ? "pairingRequestReveal"
            : "pairingRequests";
        const service = dependencies.pairingRequests;
        if (
          !service ||
          (requestIdSegment !== undefined &&
            !AIDEN_PAIRING_REQUEST_ID_PATTERN.test(requestIdSegment))
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNoQuery(query);
        // The poll secret travels only in a header so it never reaches a URL.
        const secret = pairingSecretHeader(request);
        if (route === "pairingRequests" && request.method === "POST") {
          const created = await service.create(await readJsonBody(request, 2_048), {
            source: sourceIdentity(request, dependencies.acceptStrippedBasePath === true),
            transport: dependencies.acceptStrippedBasePath === true ? "tailscale" : "lan",
          });
          writeJson(response, 201, created);
          return;
        }
        if (route === "pairingRequestReveal" && request.method === "POST") {
          writeJson(
            response,
            200,
            service.reveal(requestIdSegment!, secret, await readJsonBody(request, 256)),
          );
          return;
        }
        if (route === "pairingRequest" && request.method === "GET") {
          const controller = new AbortController();
          const abort = () => controller.abort();
          response.once("close", abort);
          try {
            const status = await service.poll(requestIdSegment!, secret, controller.signal);
            if (controller.signal.aborted) return;
            writeJson(response, 200, status);
          } finally {
            response.off("close", abort);
          }
          return;
        }
        if (route === "pairingRequest" && request.method === "DELETE") {
          writeJson(response, 200, await service.cancel(requestIdSegment!, secret));
          return;
        }
        throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
      }
      if (request.method === "POST" && path === "/pairing/manual-bootstrap") {
        requireNoQuery(query);
        route = "pairingManualBootstrap";
        requireEmptyObject(await readJsonBody(request, 64));
        if (!dependencies.pairing.manualBootstrap) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        writeJson(response, 200, dependencies.pairing.manualBootstrap());
        return;
      }
      if (request.method === "GET" && path === "/server") {
        requireNoQuery(query);
        route = "server";
        const device = await authenticate(request, dependencies.devices, "server:read");
        const peerRoutes =
          (device.type === "mac" || device.type === "linux") && dependencies.peerRoutes
            ? await dependencies.peerRoutes()
            : undefined;
        const projection: AidenRemoteServerProjection = {
          protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
          instanceId: dependencies.instanceId,
          name: dependencies.displayName(),
          appVersion: dependencies.appVersion,
          ...(peerRoutes === undefined ? {} : { peerRoutes }),
          capabilities: servedDeviceCapabilities(device, device.capabilities, dependencies),
          ...(device.name ? { deviceName: device.name } : {}),
          ...(receivesServerCapabilities(device)
            ? {
                serverCapabilities: advertisedServerCapabilities(device, dependencies),
              }
            : {}),
          connectionMode: dependencies.connectionMode(),
          features: aidenRemoteServerFeatures(device, {
            workspaceClone: dependencies.workspaces?.supportsClone === true,
            appControlsEnabled: (await dependencies.appControls?.enabled()) === true,
            peerRoutes: peerRoutes !== undefined,
            providers: Boolean(dependencies.providers),
            readAloud: Boolean(dependencies.readAloud),
            speech: Boolean(dependencies.speech),
            chatSummaries: Boolean(dependencies.chats?.listSummaries),
            readState:
              Boolean(dependencies.chats?.markRead) &&
              dependencies.chats?.supportsReadMarkers === true,
            triage:
              Boolean(dependencies.chats?.setTriage) && dependencies.chats?.supportsTriage === true,
            inboxSignals: Boolean(dependencies.chats?.listSummaries),
            tasks: progressCapabilitySupported(dependencies, "tasks:read"),
            agents: progressCapabilitySupported(dependencies, "agents:read"),
            agentInterrupt: agentInterruptSupported(dependencies),
            runInput: dependencies.streams?.supportsRunInput?.() === true,
            questionPrompts: dependencies.streams?.supportsQuestionPrompts?.() === true,
            skills: progressCapabilitySupported(dependencies, "skills:invoke"),
            messagesWindow: Boolean(dependencies.chats?.messagesWindow),
            visuals: Boolean(dependencies.chats),
            visualViewer:
              Boolean(dependencies.chats?.visualDocument) &&
              dependencies.chats?.supportsVisualViewer === true,
            browserRecordings:
              Boolean(dependencies.chats?.browserRecording) &&
              dependencies.chats?.supportsBrowserRecordings === true,
            fork: Boolean(dependencies.chats?.fork) && dependencies.chats?.supportsForks === true,
            forkSummary:
              Boolean(dependencies.chats?.fork) &&
              dependencies.chats?.supportsForkSummaries === true,
            contextPressure:
              Boolean(dependencies.chats?.contextPressure) &&
              dependencies.chats?.supportsContextPressure === true,
            hostEvents: hostCapabilitySupported(dependencies, "host:events"),
            runs: hostCapabilitySupported(dependencies, "runs:observe"),
            pairingRequests: Boolean(dependencies.pairingRequests),
            botDelete: Boolean(dependencies.bots?.delete),
            botSessions: Boolean(dependencies.botSessions),
            botRoutines: dependencies.botSessions?.supportsRoutines === true,
            botConnectionRequests: dependencies.botSessions?.supportsConnectionRequests === true,
            botPresets: dependencies.botSessions?.supportsPresets === true,
            botMemory: dependencies.botSessions?.supportsMemory === true,
            botProactive: dependencies.botSessions?.supportsProactive === true,
            botActivity: botActivityWired(dependencies),
            botAttachments: botAttachmentsWired(dependencies),
            spending: Boolean(dependencies.spending),
            mobileSimulators: Boolean(dependencies.simulators?.host("mobile")),
          }),
          serverTime: new Date(dependencies.now()).toISOString(),
          host: aidenRemoteServerHost(
            dependencies.hostOs ?? process.platform,
            dependencies.hostKind ?? "desktop",
          ),
        };
        writeJson(response, 200, projection);
        return;
      }
      if (request.method === "PATCH" && path === "/device/identity") {
        requireNoQuery(query);
        route = "deviceIdentity";
        const device = await authenticate(request, dependencies.devices, "server:read");
        if (!dependencies.devices.updateDeviceName) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const input = parseDeviceIdentityRequest(await readJsonBody(request, 1_024));
        const updated = await dependencies.devices.updateDeviceName(device.id, input.name);
        if (!updated) {
          throw new AidenRemoteServiceError(
            "credential_revoked",
            "This device is no longer available.",
            403,
          );
        }
        writeJson(response, 200, { name: updated.name });
        return;
      }
      if (request.method === "PUT" && path === "/device/push") {
        requireNoQuery(query);
        route = "devicePush";
        const device = await authenticate(request, dependencies.devices, "push:alerts");
        if (!isPhoneDevice(device)) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Mobile push alerts are for paired phones.",
            403,
          );
        }
        if (!pushAlertsWired(dependencies)) {
          throw new AidenRemoteServiceError(
            "not_found",
            "Mobile push alerts are unavailable on this Aiden installation.",
            404,
          );
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const body = await readJsonBody(request, 8_192);
        let parsed: ReturnType<typeof parseAidenRemotePushRegistration>;
        try {
          parsed = parseAidenRemotePushRegistration(body);
        } catch (error) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            error instanceof Error ? error.message : "Invalid push registration.",
            400,
          );
        }
        const outcome = await runPushIdempotent(device.id, "PUT:/device/push", key, parsed, () =>
          withDevicePushLock(device.id, async () => {
            const previous = (await dependencies.devices.listPushDevices?.())?.find(
              (entry) => entry.deviceId === device.id,
            );
            const stored = await dependencies.devices.setDevicePush!(device.id, parsed);
            if (
              previous &&
              (previous.push.token !== stored.token || previous.push.platform !== stored.platform)
            ) {
              dependencies.push!.revokeDevice(device.id);
            }
            const pairing = pushPairingTag(Buffer.from(stored.previewKey, "base64"));
            return {
              status: 200,
              body: {
                enabled: true,
                pairing,
                updatedAt: stored.updatedAt,
              },
            };
          }),
        );
        writeJson(response, outcome.status, outcome.body);
        return;
      }
      if (request.method === "DELETE" && path === "/device/push") {
        requireNoQuery(query);
        route = "devicePush";
        const device = await authenticate(request, dependencies.devices, "push:alerts");
        if (!isPhoneDevice(device)) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Mobile push alerts are for paired phones.",
            403,
          );
        }
        if (!pushAlertsWired(dependencies)) {
          throw new AidenRemoteServiceError(
            "not_found",
            "Mobile push alerts are unavailable on this Aiden installation.",
            404,
          );
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const outcome = await runPushIdempotent(device.id, "DELETE:/device/push", key, null, () =>
          withDevicePushLock(device.id, async () => {
            await dependencies.devices.clearDevicePush!(device.id);
            dependencies.push!.revokeDevice(device.id);
            return { status: 200, body: { enabled: false } };
          }),
        );
        writeJson(response, outcome.status, outcome.body);
        return;
      }
      if (request.method === "POST" && path === "/device/push/test") {
        requireNoQuery(query);
        route = "devicePushTest";
        const device = await authenticate(request, dependencies.devices, "push:alerts");
        if (!isPhoneDevice(device)) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Mobile push alerts are for paired phones.",
            403,
          );
        }
        if (!pushAlertsWired(dependencies)) {
          throw new AidenRemoteServiceError(
            "not_found",
            "Mobile push alerts are unavailable on this Aiden installation.",
            404,
          );
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const outcome = await runPushIdempotent(
          device.id,
          "POST:/device/push/test",
          key,
          null,
          async () => {
            const registered = (await dependencies.devices.listPushDevices?.())?.some(
              (entry) => entry.deviceId === device.id,
            );
            if (!registered) {
              throw new AidenRemoteServiceError(
                "push_not_enabled",
                "Turn on push notifications for this device before sending a test alert.",
                409,
              );
            }
            void dependencies
              .push!.sendTest(device.id, dependencies.instanceId)
              .catch(() => undefined);
            return { status: 202, body: { queued: true } };
          },
        );
        writeJson(response, outcome.status, outcome.body);
        return;
      }
      const liveActivityMatch = /^\/device\/push\/live-activities\/([A-Za-z0-9._:-]{1,128})$/u.exec(
        path,
      );
      if (liveActivityMatch && (request.method === "PUT" || request.method === "DELETE")) {
        requireNoQuery(query);
        route = "devicePushLiveActivity";
        const device = await authenticate(request, dependencies.devices, "push:alerts");
        if (!isPhoneDevice(device)) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Live Activity push updates are for paired phones.",
            403,
          );
        }
        if (!pushAlertsWired(dependencies)) {
          throw new AidenRemoteServiceError(
            "not_found",
            "Mobile push alerts are unavailable on this Aiden installation.",
            404,
          );
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const runId = decodeURIComponent(liveActivityMatch[1]!);
        if (!runId || runId.length > 128) {
          throw new AidenRemoteServiceError("invalid_request", "Invalid run id.", 400);
        }
        if (request.method === "PUT") {
          requireDeviceCapabilities(device, ["chat:read", "runs:observe"]);
          if (!dependencies.hostRuns || !dependencies.chats) throw hostRunsUnavailable();
          const chatId = dependencies.hostRuns.chatIdForRun(runId);
          await requireChatAccess(dependencies.chats, device, chatId, "read", "stream");
          const body = await readJsonBody(request, 2_048);
          let parsed: ReturnType<typeof parseAidenRemoteLiveActivityToken>;
          try {
            parsed = parseAidenRemoteLiveActivityToken(body);
          } catch (error) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              error instanceof Error ? error.message : "Invalid Live Activity token.",
              400,
            );
          }
          await runPushIdempotent(
            device.id,
            `PUT:/device/push/live-activities/${runId}`,
            key,
            parsed,
            () =>
              withDevicePushLock(device.id, async () => {
                if (
                  dependencies.hostRuns!.isRunActive &&
                  !dependencies.hostRuns!.isRunActive(runId)
                ) {
                  throw new AidenRemoteServiceError(
                    "run_gone",
                    "This run is no longer active on this computer.",
                    404,
                  );
                }
                const registration = (await dependencies.devices.listPushDevices?.())?.find(
                  (entry) => entry.deviceId === device.id,
                );
                if (!registration) {
                  throw new AidenRemoteServiceError(
                    "push_not_enabled",
                    "Turn on push notifications for this iOS device before registering a Live Activity.",
                    409,
                  );
                }
                if (registration.push.platform !== "ios") {
                  throw new AidenRemoteServiceError(
                    "invalid_request",
                    "Live Activity push updates are only supported on iOS devices.",
                    400,
                  );
                }
                dependencies.push!.registerLiveActivity(device.id, runId, parsed.token);
                return { status: 204 };
              }),
          );
        } else {
          await runPushIdempotent(
            device.id,
            `DELETE:/device/push/live-activities/${runId}`,
            key,
            null,
            () =>
              withDevicePushLock(device.id, async () => {
                dependencies.push!.removeLiveActivity(device.id, runId);
                return { status: 204 };
              }),
          );
        }
        writeNoContent(response);
        return;
      }
      if (request.method === "POST" && path === "/device/capabilities") {
        requireNoQuery(query);
        route = "deviceCapabilities";
        const device = await authenticate(request, dependencies.devices, "server:read");
        if (!dependencies.devices.upgradeDeviceCapabilities) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const body = await readJsonBody(request, 1_024);
        let input;
        try {
          input = parseAidenRemoteDeviceCapabilitiesUpdateRequest(body);
        } catch {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The requested capabilities are not negotiable.",
            400,
          );
        }
        const advertised = new Set<string>(advertisedServerCapabilities(device, dependencies));
        for (const capability of input.accepts) {
          if (
            capability.startsWith("app-controls:") &&
            !(await dependencies.appControls?.enabled())
          )
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Allow paired-device chat controls in Aiden Agent on your computer first.",
              403,
            );
          const optInGroup = OPT_IN_CAPABILITY_GROUP_BY_CAPABILITY.get(capability);
          if (optInGroup) {
            // The advertised check after this chain also requires a Bot
            // opt-in's device to be paired with Bot capabilities.
            if (!optInGroup.wired(dependencies)) {
              throw new AidenRemoteServiceError("not_found", optInGroup.unavailable, 404);
            }
          } else if (
            (AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 72: phones only, and only while Live is wired on this computer.
            if (isDesktopDevice(device)) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Live voice calls are made from a paired phone.",
                403,
              );
            }
            if (!liveVoiceWired(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Live voice is unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            AIDEN_REMOTE_PHONE_AGENT_OPT_IN_CAPABILITIES.includes(capability) &&
            isDesktopDevice(device)
          ) {
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Delegated agent mobile opt-in capabilities are for paired phones.",
              403,
            );
          } else if (
            (AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: display-only worktree metadata on agent roster entries; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Agent worktree metadata is unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: background subagent execution metadata; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Background agent progress is unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: live delegated agent controls; pairs with agents:read and chat:write.
            if (!agentControlSupported(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated agent controls are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: delegated agent questions & answers; pairs with agents:read and chat:write.
            if (!agentQuestionsSupported(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated agent questions are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: display-only verifying milestone and acceptance status; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated agent acceptance status is unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: display-only sanitized custom agent slug; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated custom agent names are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: display-only modelLabel, effort, and numeric usage; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated agent usage summaries are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: display-only closed watchdogStatus enum; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated agent watchdog status is unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 73: display-only closed workflow lane/stage summary & milestones; pairs with agents:read.
            if (!progressCapabilitySupported(dependencies, "agents:read")) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated agent workflow summaries are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES as readonly string[]).includes(
              capability,
            )
          ) {
            // Revision 73: workflow resume route, stage_reused milestone, and canResumeWorkflow flag.
            if (!agentWorkflowResumeSupported(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Delegated workflow resume is unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 74: phones only, and only while inbox hints are wired on this computer.
            if (isDesktopDevice(device)) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Inbox hint streams are for paired phones.",
                403,
              );
            }
            if (!inboxEventsWired(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Inbox hints are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES as readonly string[]).includes(
              capability,
            )
          ) {
            // Revision 74: phones only, and only while host runs and chats are wired on this computer.
            if (isDesktopDevice(device)) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Run prompt snapshots are for paired phones.",
                403,
              );
            }
            if (!runPromptSnapshotWired(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Run prompt snapshots are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (
            (AIDEN_REMOTE_APP_PROPOSALS_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 75: phones only, requires host proposals wired and paired-device chat controls enabled.
            if (isDesktopDevice(device)) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "App proposals are for paired phones.",
                403,
              );
            }
            if (!dependencies.appProposals) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Chat proposals are unavailable on this Aiden installation.",
                404,
              );
            }
            if (!(await dependencies.appControls?.enabled())) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Allow paired-device chat controls in Aiden Agent on your computer first.",
                403,
              );
            }
          } else if (
            (AIDEN_REMOTE_PUSH_ALERTS_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Revision 76: phones only, and only while push registration and relay are wired.
            if (!isPhoneDevice(device)) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Mobile push alerts are for paired phones.",
                403,
              );
            }
            if (!pushAlertsWired(dependencies)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Mobile push alerts are unavailable on this Aiden installation.",
                404,
              );
            }
          } else if (capability === "simulators:control") {
            // Refuse non-desktops first so they never learn whether this Mac has simulators.
            if (device.type !== "mac" && device.type !== "linux") {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Only paired computers may control this Mac's simulators.",
                403,
              );
            }
            if (!dependencies.simulators?.host()) throw simulatorsUnavailable();
          } else if (
            (AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES as readonly string[]).includes(capability)
          ) {
            // Desktops use simulators:control; refuse them before revealing the feature.
            if (isDesktopDevice(device)) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Paired computers control simulators with simulators:control.",
                403,
              );
            }
            if (!dependencies.simulators?.host("mobile")) throw simulatorsUnavailable();
          } else if ((AIDEN_REMOTE_HOST_CAPABILITIES as readonly string[]).includes(capability)) {
            // Refuse non-desktops first so they never learn whether host control
            // exists; phones may hold only the phone-scoped run subset.
            if (
              !isDesktopDevice(device) &&
              !(AIDEN_REMOTE_PHONE_RUN_CAPABILITIES as readonly string[]).includes(capability)
            ) {
              throw new AidenRemoteServiceError(
                "capability_denied",
                "Only paired computers may observe or control this computer's runs.",
                403,
              );
            }
            if (!hostCapabilitySupported(dependencies, capability as AidenRemoteHostCapability)) {
              throw new AidenRemoteServiceError(
                "not_found",
                "Run control is not available on this computer.",
                404,
              );
            }
          } else if (AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES.includes(capability)) {
            // Watches, open work, routine models and peers: the advertised
            // list below is their only check.
          } else if (
            !progressCapabilitySupported(dependencies, capability as AidenRemoteProgressCapability)
          ) {
            throw new AidenRemoteServiceError(
              "not_found",
              "This progress capability is unavailable on this Aiden installation.",
              404,
            );
          }
          // A Bot opt-in is granted only where `/server` advertises it to this
          // device, so its grants never exceed `serverCapabilities`.
          if (
            AIDEN_REMOTE_BOT_OPT_IN_CAPABILITIES.includes(capability) &&
            !advertised.has(capability)
          ) {
            throw new AidenRemoteServiceError(
              "not_found",
              "This Bot capability is unavailable on this Aiden installation.",
              404,
            );
          }
        }
        const updated = await dependencies.devices.upgradeDeviceCapabilities(
          device.id,
          input.accepts,
        );
        if (!updated) {
          throw new AidenRemoteServiceError(
            "credential_revoked",
            "This device is no longer available.",
            403,
          );
        }
        // Negotiating a progress grant opts the device into `serverCapabilities`.
        const negotiated = {
          ...device,
          acceptsProgressCapabilities:
            device.acceptsProgressCapabilities === true ||
            input.accepts.some((capability) =>
              (AIDEN_REMOTE_PROGRESS_CAPABILITIES as readonly string[]).includes(capability),
            ),
        };
        const lastEventLoopStall = readLastEventLoopStall(dependencies);
        writeJson(response, 200, {
          capabilities: servedDeviceCapabilities(negotiated, updated.capabilities, dependencies),
          ...(lastEventLoopStall ? { lastEventLoopStall } : {}),
        });
        return;
      }
      if (path === "/bots/messaging" && request.method === "PUT") {
        route = "botMessaging";
        requireNoQuery(query);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:messaging"]);
        if (!botMessagingWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const body = await readJsonBody(request);
        let parsed;
        try {
          parsed = parseAidenRemoteBotMessagingSettings(body);
        } catch {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The Bot messaging settings are invalid.",
            400,
          );
        }
        writeJson(response, 200, await dependencies.bots!.updateMessaging!(parsed));
        return;
      }
      if (path === "/bots" && request.method === "GET") {
        route = "bots";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNoQuery(query);
        const { messaging, ...list } = await dependencies.bots.list();
        writeJson(response, 200, {
          ...list,
          ...(holdsBotMessaging(device, dependencies) && messaging ? { messaging } : {}),
          bots: await withBotRecency(
            await withBotNeedsYou(
              await Promise.all(
                list.bots.map((summary) => botSummaryForAudience(summary, device, dependencies)),
              ),
              device,
              dependencies,
            ),
            device,
            dependencies,
          ),
        });
        return;
      }
      if (path === "/bots" && request.method === "POST") {
        requireNoQuery(query);
        route = "bots";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        // Revision 61 one-field create: only a device that negotiated
        // `bot:templates` may leave out `purpose` or `instructions` (the parser
        // fills in an empty purpose and the starter text, and the new Bot then
        // introduces itself). Every other device keeps the earlier rule that
        // both are required.
        const omitsLegacyField =
          isRecord(body) &&
          (!Object.prototype.hasOwnProperty.call(body, "purpose") ||
            !Object.prototype.hasOwnProperty.call(body, "instructions"));
        if (omitsLegacyField && !holdsBotTemplates(device, dependencies)) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "A Bot needs a purpose and instructions.",
            400,
          );
        }
        const oneField =
          omitsLegacyField &&
          isRecord(body) &&
          !Object.prototype.hasOwnProperty.call(body, "instructions");
        const created = await dependencies.bots.create(device.id, key, body);
        if (oneField) dependencies.botSessions!.introduceCreated!(created.id);
        await writeBotDetail(response, 201, created, device, dependencies);
        return;
      }
      if (path === "/bot-capabilities" && request.method === "GET") {
        const botId = botCapabilityCatalogQuery(query);
        route = "botCapabilities";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        writeJson(response, 200, await dependencies.bots.capabilityCatalog(device.id, botId));
        return;
      }
      if (path === "/bot-conversations" && request.method === "GET") {
        route = "botConversations";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(device, ["chat:read"]);
        if (!dependencies.bots?.listConversations) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        writeJson(
          response,
          200,
          await dependencies.bots.listConversations(device.id, botConversationsQuery(query)),
        );
        return;
      }
      const botConversationFilesMatch =
        /^\/bot-conversations\/([A-Za-z0-9._:-]{1,128})\/files$/u.exec(path);
      if (botConversationFilesMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botFiles";
        const device = await authenticate(request, dependencies.devices, "files:read");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.botFiles) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const index = await dependencies.botFiles.list(device.id, botConversationFilesMatch[1]!);
        // Bot authority is the Mac owner's, so it does not end with this
        // device. Cross the revocation fence again before publishing.
        admitDevice(device.id)();
        writeJson(response, 200, index);
        return;
      }
      const botConversationFileMatch =
        /^\/bot-conversations\/([A-Za-z0-9._:-]{1,128})\/files\/(file_[A-Za-z0-9_-]{43})$/u.exec(
          path,
        );
      if (botConversationFileMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botFile";
        const device = await authenticate(request, dependencies.devices, "files:read");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.botFiles) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const file = await dependencies.botFiles.read(
          device.id,
          botConversationFileMatch[1]!,
          botConversationFileMatch[2]!,
        );
        admitDevice(device.id)();
        writeJson(response, 200, file);
        return;
      }
      if (botConversationFileMatch && request.method === "PUT") {
        requireNoQuery(query);
        route = "botFile";
        // Verify the paired-device credential before exempting the upload from
        // the 30 s requestTimeout, then re-authenticate after reading the body
        // so stalled clients never hold device runtime leases or delay revocation.
        const credentialDevice = await authenticateCredential(
          request,
          dependencies.devices,
          "files:write",
        );
        requireDeviceCapabilities(credentialDevice, ["bot:read", "bot:write"]);
        allowLongUpload(request);
        const body = await readJsonBody(request, MAX_FILE_REQUEST_BODY_BYTES);
        const device = await authenticate(request, dependencies.devices, "files:write");
        requireDeviceCapabilities(device, ["bot:read", "bot:write"]);
        if (!dependencies.botFiles) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        writeJson(
          response,
          200,
          await dependencies.botFiles.write(
            device.id,
            botConversationFileMatch[1]!,
            botConversationFileMatch[2]!,
            body,
          ),
        );
        return;
      }
      const botAvatarContentMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/avatar\/(avatar_revision_[0-9a-f]{32})$/u.exec(path);
      if (botAvatarContentMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botAvatar";
        await authenticate(request, dependencies.devices, "bot:read");
        if (!dependencies.bots?.avatarContent) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const content = await dependencies.bots.avatarContent(
          botAvatarContentMatch[1]!,
          botAvatarContentMatch[2]!,
        );
        writeAttachmentContent(response, {
          bytes: content.bytes,
          mimeType: content.metadata.mimeType,
        });
        return;
      }
      const botAvatarMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/avatar$/u.exec(path);
      if (botAvatarMatch && request.method === "PUT") {
        requireNoQuery(query);
        route = "botAvatar";
        // Verify the paired-device credential before exempting the upload from
        // the 30 s requestTimeout, then bound and parse the body before taking
        // a device runtime lease so a stalled upload cannot hold revocation drain.
        const credentialDevice = await authenticateCredential(
          request,
          dependencies.devices,
          "bot:write",
        );
        requireDeviceCapabilities(credentialDevice, ["bot:read"]);
        allowLongUpload(request);
        const body = await readJsonBody(request, MAX_FILE_REQUEST_BODY_BYTES);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.bots?.putAvatar) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        // Returns the avatar asset metadata, not a Bot detail.
        writeJson(
          response,
          200,
          await dependencies.bots.putAvatar(device.id, botAvatarMatch[1]!, revision, key, body),
        );
        return;
      }
      if (botAvatarMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "botAvatar";
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.bots?.deleteAvatar) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        await writeBotDetail(
          response,
          200,
          await dependencies.bots.deleteAvatar(botAvatarMatch[1]!, revision),
          device,
          dependencies,
        );
        return;
      }
      // Revision 61 (`bot:settings-changes`): Apply, Dismiss or Undo a settings change.
      const botSettingsChangeMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/settings-changes\/([A-Za-z0-9._:-]{1,160})\/respond$/u.exec(
          path,
        );
      if (botSettingsChangeMatch && request.method === "POST") {
        route = "botSettingsChange";
        requireNoQuery(query);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        if (!botSettingsChangesWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        requireDeviceCapabilities(device, ["bot:read", "bot:settings-changes"]);
        const body = await readJsonBody(request, 256);
        writeJson(
          response,
          200,
          await dependencies.botSessions!.respondSettingsChange!(
            botSettingsChangeMatch[1]!,
            botSettingsChangeMatch[2]!,
            body,
          ),
        );
        return;
      }
      // Revision 61 (`bot:suggestions`): skill and lesson cards, and Undo on learning receipts.
      const botSkillProposalMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/skill-proposals\/([A-Za-z0-9._:-]{1,160})\/respond$/u.exec(
          path,
        );
      const botLessonRespondMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/lessons\/([A-Za-z0-9._:-]{1,160})\/respond$/u.exec(
          path,
        );
      const botLessonRemoveMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/lessons\/([A-Za-z0-9._:-]{1,160})\/remove$/u.exec(path);
      const botLearningUndoMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/learning\/([A-Za-z0-9._:-]{1,160})\/undo$/u.exec(path);
      const botSuggestion =
        botSkillProposalMatch ??
        botLessonRespondMatch ??
        botLessonRemoveMatch ??
        botLearningUndoMatch;
      if (botSuggestion && request.method === "POST") {
        route = "botSuggestion";
        requireNoQuery(query);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        if (!botSuggestionsWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        requireDeviceCapabilities(device, ["bot:read", "bot:suggestions"]);
        const body = await readJsonBody(request, 256);
        const sessions = dependencies.botSessions!;
        const [botId, itemId] = [botSuggestion[1]!, botSuggestion[2]!];
        writeJson(
          response,
          200,
          botSkillProposalMatch
            ? await sessions.respondSkillProposal!(botId, itemId, body)
            : botLearningUndoMatch
              ? await sessions.undoLearning!(botId, itemId, body)
              : botLessonRemoveMatch
                ? await sessions.removeLesson!(botId, itemId, body)
                : await sessions.respondLesson!(botId, itemId, body),
        );
        return;
      }
      // Revision 61 (`approvals:settings`): the Mac's approval mode and rules
      // page. Person-only and owner-only: a paired device answering approvals
      // (`approval:respond`) that opted in; nothing a Bot or agent can reach.
      if (
        path === "/approvals/mode" ||
        path === "/approvals/rules" ||
        path === "/approvals/rules/picker" ||
        path === "/approvals/rules/change" ||
        path === "/approvals/rules/remove"
      ) {
        const write =
          path === "/approvals/mode"
            ? request.method === "PUT"
            : path === "/approvals/rules"
              ? request.method === "POST"
              : path !== "/approvals/rules/picker";
        const allowed =
          path === "/approvals/mode"
            ? request.method === "GET" || request.method === "PUT"
            : path === "/approvals/rules"
              ? request.method === "GET" || request.method === "POST"
              : path === "/approvals/rules/picker"
                ? request.method === "GET"
                : request.method === "POST";
        if (allowed) {
          route = "approvalSettings";
          requireNoQuery(query);
          const body = write ? await readJsonBody(request, 8_192) : undefined;
          const device = await authenticate(request, dependencies.devices, "approval:respond");
          const settings = dependencies.approvalSettings;
          if (!settings)
            throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
          requireDeviceCapabilities(device, ["approvals:settings"]);
          writeJson(
            response,
            200,
            path === "/approvals/mode"
              ? write
                ? await settings.setMode(body)
                : await settings.mode()
              : path === "/approvals/rules"
                ? write
                  ? await settings.addRule(body)
                  : await settings.rules()
                : path === "/approvals/rules/picker"
                  ? await settings.picker()
                  : path === "/approvals/rules/change"
                    ? await settings.changeRule(body)
                    : await settings.removeRule(body),
          );
          return;
        }
      }
      if (path === "/bot-presets" && request.method === "GET") {
        requireNoQuery(query);
        route = "botPresets";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        // Revision 61: a `bot:templates` holder also gets each template's version, sample and Open.
        writeJson(
          response,
          200,
          holdsBotTemplates(device, dependencies)
            ? await dependencies.botSessions!.templates!()
            : botSessionsOrNotFound(dependencies).presets(),
        );
        return;
      }
      if (path === "/bots/from-preset" && request.method === "POST") {
        requireNoQuery(query);
        route = "bots";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const result = await botSessionsOrNotFound(dependencies).createFromPreset(
          device.id,
          key,
          body,
          { templates: holdsBotTemplates(device, dependencies) },
        );
        writeJson(response, result.created ? 201 : 200, {
          ...result,
          bot: await botSummaryForAudience(result.bot, device, dependencies),
        });
        return;
      }
      const botSessionMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/session$/u.exec(path);
      if (botSessionMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botSession";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        // The session is the Bot's transcript: reading it is a chat read.
        requireDeviceCapabilities(device, ["chat:read"]);
        const session = await botSessionsOrNotFound(dependencies).session(botSessionMatch[1]!, {
          cards: device.capabilities.has("bot:cards"),
          activity: device.capabilities.has("bot:activity") && botActivityWired(dependencies),
          handoffs: holdsBotHandoffs(device, dependencies),
          handoffNotes: holdsBotHandoffNotes(device, dependencies),
          handoffOnMac: holdsBotHandoffOnMac(device, dependencies),
          images: holdsBotImages(device, dependencies),
          memoryText: holdsBotMemoryText(device, dependencies),
          issues: holdsBotIssues(device, dependencies),
          accessRequests: holdsBotAccessRequests(device, dependencies),
          plans: holdsBotPlans(device, dependencies),
          allowed: holdsBotAllowed(device, dependencies),
          peers: holdsBotPeers(device, dependencies),
          approvalCards: holdsApprovalCards(device),
          approvalPlainWords: holdsApprovalPlainWords(device),
          settingsChanges: holdsBotSettingsChanges(device, dependencies),
          suggestions: holdsBotSuggestions(device, dependencies),
        });
        const current = await authenticateCredential(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(current, ["chat:read"]);
        if (current.id !== device.id)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Device authorization changed.",
            403,
          );
        requireRetainedBotProjectionGrants(device, current, [
          "bot:cards",
          "bot:activity",
          "bot:handoffs",
          "bot:handoff-notes",
          "bot:handoff-on-mac",
          "bot:images",
          "bot:issues",
          "bot:access-requests",
          "bot:plans",
          "bot:allowed",
          "approval:cards",
          "approval:plain-words",
          "bot:settings-changes",
          "bot:suggestions",
          "bot:memory-text",
        ]);
        writeJson(
          response,
          200,
          holdsBotPeers(current, dependencies)
            ? session
            : { ...session, entries: session.entries.filter((entry) => entry.type !== "peer") },
        );
        return;
      }
      const botSessionEventsMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/session\/events$/u.exec(
        path,
      );
      if (botSessionEventsMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botSessionEvents";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(device, ["chat:read"]);
        const lastEventId =
          typeof request.headers["last-event-id"] === "string"
            ? request.headers["last-event-id"].trim() || undefined
            : undefined;
        const openOptions = {
          cards: device.capabilities.has("bot:cards"),
          activity: device.capabilities.has("bot:activity") && botActivityWired(dependencies),
          handoffs: holdsBotHandoffs(device, dependencies),
          handoffNotes: holdsBotHandoffNotes(device, dependencies),
          handoffOnMac: holdsBotHandoffOnMac(device, dependencies),
          images: holdsBotImages(device, dependencies),
          memoryText: holdsBotMemoryText(device, dependencies),
          issues: holdsBotIssues(device, dependencies),
          peers: holdsBotPeers(device, dependencies),
          accessRequests: holdsBotAccessRequests(device, dependencies),
          plans: holdsBotPlans(device, dependencies),
          allowed: holdsBotAllowed(device, dependencies),
          approvalCards: holdsApprovalCards(device),
          approvalPlainWords: holdsApprovalPlainWords(device),
          settingsChanges: holdsBotSettingsChanges(device, dependencies),
          suggestions: holdsBotSuggestions(device, dependencies),
          ...(lastEventId ? { lastEventId } : {}),
        };
        // Registration crosses the revocation fence; revokeDevice closes it later.
        await botSessionsOrNotFound(dependencies).openEvents(
          device.id,
          botSessionEventsMatch[1]!,
          response,
          admitDevice(device.id),
          openOptions,
        );
        return;
      }
      const botSessionEntriesMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/session\/entries$/u.exec(
        path,
      );
      if (botSessionEntriesMatch && request.method === "GET") {
        route = "botSessionEntries";
        const page = botSessionPageQuery(query);
        const device = await authenticate(request, dependencies.devices, "bot:read");
        // Older entries are the Bot's transcript: reading them is a chat read.
        requireDeviceCapabilities(device, ["chat:read"]);
        if (!dependencies.botSessions?.olderEntries)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        // The same projection as the session: a page never shows what the snapshot would hide.
        writeJson(
          response,
          200,
          await dependencies.botSessions.olderEntries(botSessionEntriesMatch[1]!, page, {
            cards: device.capabilities.has("bot:cards"),
            activity: device.capabilities.has("bot:activity") && botActivityWired(dependencies),
            handoffs: holdsBotHandoffs(device, dependencies),
            handoffNotes: holdsBotHandoffNotes(device, dependencies),
            handoffOnMac: holdsBotHandoffOnMac(device, dependencies),
            images: holdsBotImages(device, dependencies),
            memoryText: holdsBotMemoryText(device, dependencies),
            issues: holdsBotIssues(device, dependencies),
            accessRequests: holdsBotAccessRequests(device, dependencies),
            plans: holdsBotPlans(device, dependencies),
            allowed: holdsBotAllowed(device, dependencies),
            peers: holdsBotPeers(device, dependencies),
            approvalCards: holdsApprovalCards(device),
            settingsChanges: holdsBotSettingsChanges(device, dependencies),
            suggestions: holdsBotSuggestions(device, dependencies),
          }),
        );
        return;
      }
      const botQueuedWithdrawMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/queued\/([A-Za-z0-9._:-]{1,64})\/withdraw$/u.exec(path);
      if (botQueuedWithdrawMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botQueuedWithdraw";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        // Only a device that is shown the queue may take a message back from it.
        requireDeviceCapabilities(device, ["bot:read", "chat:write", "bot:activity"]);
        if (!botActivityWired(dependencies) || !dependencies.botSessions?.withdrawQueued) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await dependencies.botSessions.withdrawQueued(
            device.id,
            botQueuedWithdrawMatch[1]!,
            botQueuedWithdrawMatch[2]!,
            key,
            body,
          ),
        );
        return;
      }
      const botSessionImageMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/session\/images\/([A-Za-z0-9._:-]{1,128})$/u.exec(path);
      if (botSessionImageMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botSessionImage";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        if (!botImagesWired(dependencies)) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        // The image is part of the Bot's transcript: reading it is a chat read.
        requireDeviceCapabilities(device, ["chat:read", "bot:images"]);
        const image = await dependencies.botSessions!.sharedImage!(
          botSessionImageMatch[1]!,
          botSessionImageMatch[2]!,
        );
        writeAttachmentContent(response, { bytes: image.bytes, mimeType: image.mimeType });
        return;
      }
      const botMessagesMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/messages$/u.exec(path);
      if (botMessagesMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botSession";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read", "chat:write"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).send(
            device.id,
            botMessagesMatch[1]!,
            key,
            body,
            {
              handoffs: holdsBotHandoffs(device, dependencies),
            },
          ),
        );
        return;
      }
      const botAttachmentsMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/attachments$/u.exec(path);
      if (botAttachmentsMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botAttachment";
        const credentialDevice = await authenticateCredential(
          request,
          dependencies.devices,
          "bot:write",
        );
        requireDeviceCapabilities(credentialDevice, ["bot:read", "chat:write"]);
        allowLongUpload(request);
        const { body, raw } = await readAttachmentUploadBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read", "chat:write"]);
        if (raw) requireDeviceCapabilities(device, AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES);
        if (!botAttachmentsWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          201,
          await dependencies.botSessions!.uploadAttachment!(
            device.id,
            botAttachmentsMatch[1]!,
            body,
          ),
        );
        return;
      }
      const botAttachmentMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/attachments\/(att_[A-Za-z0-9_-]{43})$/u.exec(path);
      if (botAttachmentMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "botAttachment";
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read", "chat:write"]);
        if (!botAttachmentsWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        await dependencies.botSessions!.removeAttachment!(
          device.id,
          botAttachmentMatch[1]!,
          botAttachmentMatch[2]!,
        );
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      const botResumeMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/resume$/u.exec(path);
      if (botResumeMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botSession";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (body && typeof body === "object" && "acknowledgeUnknownCost" in body)
          requireDeviceCapabilities(device, ["chat:read", "bot:routine-models"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).resume(
            device.id,
            botResumeMatch[1]!,
            key,
            body,
            {
              handoffs: holdsBotHandoffs(device, dependencies),
              routineModels:
                device.acceptsBotCapabilities === true &&
                device.capabilities.has("bot:routine-models") &&
                botRoutineModelsWired(dependencies),
            },
          ),
        );
        return;
      }
      const botDismissMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/dismiss$/u.exec(path);
      if (botDismissMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botSession";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).dismiss(
            device.id,
            botDismissMatch[1]!,
            key,
            body,
            {
              handoffs: holdsBotHandoffs(device, dependencies),
            },
          ),
        );
        return;
      }
      const botQuestionAnswerMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/questions\/([A-Za-z0-9-]{1,64})\/answer$/u.exec(path);
      if (botQuestionAnswerMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botQuestionAnswer";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).answerQuestion(
            device.id,
            botQuestionAnswerMatch[1]!,
            botQuestionAnswerMatch[2]!,
            key,
            body,
            { handoffs: holdsBotHandoffs(device, dependencies) },
          ),
        );
        return;
      }
      const botPlanRespondMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/plans\/([A-Za-z0-9-]{1,64})\/respond$/u.exec(path);
      if (botPlanRespondMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botPlanRespond";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        if (!botPlansWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        requireDeviceCapabilities(device, ["bot:read", "bot:plans"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await dependencies.botSessions!.respondPlan!(
            device.id,
            botPlanRespondMatch[1]!,
            botPlanRespondMatch[2]!,
            key,
            body,
          ),
        );
        return;
      }
      const botAccessAnswerMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/access-requests\/([A-Za-z0-9-]{1,64})\/answer$/u.exec(
          path,
        );
      if (botAccessAnswerMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botAccessRequestAnswer";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        if (!botAccessRequestsWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        requireDeviceCapabilities(device, ["bot:read", "bot:access-requests"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await dependencies.botSessions!.answerAccessRequest!(
            device.id,
            botAccessAnswerMatch[1]!,
            botAccessAnswerMatch[2]!,
            key,
            body,
          ),
        );
        return;
      }
      const botHandoffAnswerMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/handoffs\/([A-Za-z0-9-]{1,64})\/answer$/u.exec(path);
      if (botHandoffAnswerMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botHandoffAnswer";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        const sessions = requireBotHandoffs(device, dependencies);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await sessions.answerHandoff!(
            device.id,
            botHandoffAnswerMatch[1]!,
            botHandoffAnswerMatch[2]!,
            key,
            body,
            {
              handoffs: true,
            },
          ),
        );
        return;
      }
      const botHandoffOpenOnMacMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/handoffs\/([A-Za-z0-9-]{1,64})\/open-on-mac$/u.exec(
          path,
        );
      if (botHandoffOpenOnMacMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botHandoffOpenOnMac";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        const sessions = requireBotHandoffs(device, dependencies);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await sessions.openHandoffOnMac!(
            device.id,
            botHandoffOpenOnMacMatch[1]!,
            botHandoffOpenOnMacMatch[2]!,
            key,
            body,
          ),
        );
        return;
      }
      const botIssueActMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/issues\/([A-Za-z0-9._:-]{1,160})\/act$/u.exec(path);
      if (botIssueActMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botIssueAct";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        const sessions = requireBotIssues(device, dependencies);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await sessions.actIssue!(
            device.id,
            botIssueActMatch[1]!,
            botIssueActMatch[2]!,
            key,
            body,
            { accessRequests: holdsBotAccessRequests(device, dependencies) },
          ),
        );
        return;
      }
      const botPauseMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/pause$/u.exec(path);
      if (botPauseMatch && (request.method === "POST" || request.method === "DELETE")) {
        requireNoQuery(query);
        route = "botPause";
        // Pause takes `{}` like Resume; unpausing is a body-less DELETE.
        const body = request.method === "POST" ? await readJsonBody(request) : undefined;
        const device = await authenticate(request, dependencies.devices, "bot:write");
        const sessions = requireBotHandoffs(device, dependencies);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          request.method === "POST"
            ? await sessions.pause!(device.id, botPauseMatch[1]!, key, body, { handoffs: true })
            : await sessions.unpause!(device.id, botPauseMatch[1]!, key, { handoffs: true }),
        );
        return;
      }
      const botAllowedReadMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/allowed$/u.exec(path);
      if (botAllowedReadMatch && request.method === "GET") {
        route = "botAllowed";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        if (!botAllowedWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        requireDeviceCapabilities(device, ["bot:allowed"]);
        const cursor = botAllowedCursorQuery(query);
        writeJson(
          response,
          200,
          await dependencies.botAllowed!.list(device.id, botAllowedReadMatch[1]!, cursor),
        );
        return;
      }
      const botAllowedRemoveMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/allowed\/([A-Za-z0-9_-]{1,80})\/remove$/u.exec(path);
      if (botAllowedRemoveMatch && request.method === "POST") {
        route = "botAllowedRemove";
        requireNoQuery(query);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        if (!botAllowedWired(dependencies))
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        requireDeviceCapabilities(device, ["bot:read", "bot:allowed"]);
        requireEmptyJsonObject(await readJsonBody(request, 64));
        writeJson(
          response,
          200,
          await dependencies.botAllowed!.remove(
            device.id,
            botAllowedRemoveMatch[1]!,
            botAllowedRemoveMatch[2]!,
          ),
        );
        return;
      }
      if (path === "/spending/bots" && request.method === "GET") {
        route = "spendingBots";
        const params = new URLSearchParams(query);
        if (
          [...params.keys()].some((key) => key !== "period") ||
          params.getAll("period").length > 1 ||
          (params.has("period") && params.get("period") !== "current")
        ) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "Only the current spending period can be listed.",
            400,
          );
        }
        await authenticate(request, dependencies.devices, "bot:read");
        const spending = dependencies.spending;
        if (!spending?.bots || spending.supportsBotList !== true || !dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        // Only the Bots this device may list: a removed Bot's leftover spend never shows.
        const listed = new Set((await dependencies.bots.list()).bots.map(({ id }) => id));
        writeJson(response, 200, await spending.bots(listed));
        return;
      }
      const botSpendingReadMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/spending$/u.exec(path);
      const botSpendingAllowMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/spending\/allow-more$/u.exec(path);
      const botSpendingMatch =
        request.method === "GET"
          ? botSpendingReadMatch
          : request.method === "POST"
            ? botSpendingAllowMatch
            : null;
      if (botSpendingMatch) {
        requireNoQuery(query);
        route = "botSpending";
        const allowMore = botSpendingMatch === botSpendingAllowMatch;
        if (allowMore) requireEmptyJsonObject(await readJsonBody(request, 64));
        const device = await authenticate(
          request,
          dependencies.devices,
          allowMore ? "bot:write" : "bot:read",
        );
        if (allowMore) requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.spending)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          allowMore
            ? await dependencies.spending.allowMoreBot(
                botSpendingMatch[1]!,
                requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u),
              )
            : await dependencies.spending.bot(botSpendingMatch[1]!),
        );
        return;
      }
      const botStopMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/stop$/u.exec(path);
      if (botStopMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botSession";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).stop(device.id, botStopMatch[1]!, key, body, {
            handoffs: holdsBotHandoffs(device, dependencies),
          }),
        );
        return;
      }
      const routineModelDirectoryMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-models$/u.exec(
        path,
      );
      if (routineModelDirectoryMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botRoutineModels";
        if (!botRoutineModelsWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Routine models are not available on this computer.",
            404,
          );
        const device = await authenticate(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(device, ["chat:read", "bot:routine-models"]);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const result = parseBotRoutineModelDirectory(
          await dependencies.botRoutineModels!.listRoutines(routineModelDirectoryMatch[1]!),
        );
        dependencies.devices.acquireDeviceAuthorization(device.id, false)();
        const current = await authenticateCredential(request, dependencies.devices, "bot:read");
        if (
          current.id !== device.id ||
          current.acceptsBotCapabilities !== true ||
          result.botId !== routineModelDirectoryMatch[1]
        )
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Device authorization changed.",
            403,
          );
        requireDeviceCapabilities(current, ["chat:read", "bot:routine-models"]);
        writeJson(response, 200, result);
        return;
      }
      const routineResumeStatusMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-resume-status$/u.exec(path);
      if (routineResumeStatusMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botRoutineModels";
        if (!botRoutineModelsWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Routine resume status is not available on this computer.",
            404,
          );
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read", "chat:read", "bot:routine-models"]);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const result = parseBotExecutionResumeStatus(
          await dependencies.botRoutineModels!.resumeStatus(routineResumeStatusMatch[1]!),
        );
        dependencies.devices.acquireDeviceAuthorization(device.id, false)();
        const current = await authenticateCredential(request, dependencies.devices, "bot:write");
        if (current.id !== device.id || current.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Device authorization changed.",
            403,
          );
        requireDeviceCapabilities(current, ["bot:read", "chat:read", "bot:routine-models"]);
        writeJson(response, 200, result);
        return;
      }
      const routineModelSettingsMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-models\/([A-Za-z0-9._:-]{1,160})$/u.exec(path);
      const routineModelCatalogMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-models\/([A-Za-z0-9._:-]{1,160})\/catalog$/u.exec(
          path,
        );
      const routineModelRunsMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-models\/([A-Za-z0-9._:-]{1,160})\/runs$/u.exec(
          path,
        );
      const routineModelMatch =
        routineModelSettingsMatch ?? routineModelCatalogMatch ?? routineModelRunsMatch;
      if (
        routineModelMatch &&
        (request.method === "GET" || (request.method === "POST" && routineModelSettingsMatch))
      ) {
        requireNoQuery(query);
        route = "botRoutineModels";
        if (!botRoutineModelsWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Routine models are not available on this computer.",
            404,
          );
        const editing = request.method === "POST",
          catalog = Boolean(routineModelCatalogMatch);
        const device = await authenticate(
          request,
          dependencies.devices,
          editing || catalog ? "bot:write" : "bot:read",
        );
        requireDeviceCapabilities(device, ["bot:read", "chat:read", "bot:routine-models"]);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const botId = routineModelMatch[1]!,
          routineId = routineModelMatch[2]!,
          service = dependencies.botRoutineModels!;
        const assertCurrent = async () => {
          dependencies.devices.acquireDeviceAuthorization(device.id, false)();
          const current = await authenticateCredential(
            request,
            dependencies.devices,
            editing || catalog ? "bot:write" : "bot:read",
          );
          if (current.id !== device.id || current.acceptsBotCapabilities !== true)
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Device authorization changed.",
              403,
            );
          requireDeviceCapabilities(current, ["bot:read", "chat:read", "bot:routine-models"]);
        };
        if (!editing) {
          if (catalog) {
            const result = parseBotRoutineModelCatalog(await service.catalog(botId, routineId));
            await assertCurrent();
            writeJson(response, 200, result);
          } else if (routineModelRunsMatch) {
            const result = parseBotRoutineModelRuns(await service.readRuns(botId, routineId));
            await assertCurrent();
            writeJson(response, 200, result);
          } else {
            const settings = parseBotRoutineModelSettings(await service.read(botId, routineId));
            if (settings.botId !== botId || settings.routineId !== routineId)
              throw new Error("Invalid routine model response identity.");
            await assertCurrent();
            writeJson(response, 200, settings);
          }
          return;
        }
        let input;
        try {
          input = parseBotRoutineModelSave(await readJsonBody(request, 16 * 1024));
          if (input.botId !== botId || input.routineId !== routineId)
            throw new Error("Identity mismatch.");
        } catch {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "Invalid routine model change.",
            400,
          );
        }
        const controller = new AbortController();
        try {
          await assertCurrent();
          const result = parseBotRoutineModelResult(
            await service.save(input, { signal: controller.signal, assertCurrent }),
          );
          await assertCurrent();
          if (
            (result.settings &&
              (result.settings.botId !== botId || result.settings.routineId !== routineId)) ||
            (result.ok && result.mutationId !== input.mutationId)
          )
            throw new Error("Invalid routine model response identity.");
          writeJson(response, 200, result);
        } finally {
          controller.abort();
        }
        return;
      }
      const peerSettingsMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/peers$/u.exec(path);
      const peerCatalogMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/peers\/catalog$/u.exec(path);
      const peerListMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/peer-exchanges$/u.exec(path);
      const peerDetailMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/peer-exchanges\/([A-Za-z0-9._:-]{1,160})$/u.exec(path);
      const peerStopMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/peer-exchanges\/([A-Za-z0-9._:-]{1,160})\/stop$/u.exec(
          path,
        );
      const peerEvidenceMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/peer-exchanges\/([A-Za-z0-9._:-]{1,160})\/evidence\/(source|result)$/u.exec(
          path,
        );
      const peerMatch =
        peerSettingsMatch ??
        peerCatalogMatch ??
        peerListMatch ??
        peerDetailMatch ??
        peerStopMatch ??
        peerEvidenceMatch;
      if (
        peerMatch &&
        ((request.method === "GET" && !peerStopMatch) ||
          (request.method === "POST" && (peerSettingsMatch || peerStopMatch)))
      ) {
        requireNoQuery(query);
        route = "botPeers";
        if (!botPeersWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Bot messaging is not available on this computer.",
            404,
          );
        const editing = request.method === "POST",
          content = Boolean(peerListMatch || peerDetailMatch || peerStopMatch || peerEvidenceMatch);
        const device = await authenticate(
          request,
          dependencies.devices,
          editing ? "bot:write" : "bot:read",
        );
        const required: AidenRemoteCapability[] = [
          "bot:read",
          "bot:peers",
          ...(content ? (["chat:read"] as const) : []),
        ];
        requireDeviceCapabilities(device, required);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const botId = peerMatch[1]!,
          exchangeId = peerMatch[2],
          service = dependencies.botPeers!,
          controller = new AbortController();
        const abort = () => controller.abort(),
          closed = () => {
            if (!response.writableEnded) abort();
          };
        response.once("close", closed);
        if (response.destroyed && !response.writableEnded) abort();
        const assertCurrent = async () => {
          controller.signal.throwIfAborted();
          dependencies.devices.acquireDeviceAuthorization(device.id, false)();
          const current = await authenticateCredential(
            request,
            dependencies.devices,
            editing ? "bot:write" : "bot:read",
          );
          if (
            current.id !== device.id ||
            current.acceptsBotCapabilities !== true ||
            !botPeersWired(dependencies)
          )
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Device authorization changed.",
              403,
            );
          requireDeviceCapabilities(current, required);
          controller.signal.throwIfAborted();
        };
        const ownedExchange = (raw: unknown) => {
          const value = parseBotPeerExchangeDetail(raw);
          if (
            value.id !== exchangeId ||
            (value.direction === "sent" ? value.sender : value.recipient).botId !== botId
          )
            throw new Error("Invalid peer exchange response identity.");
          return value;
        };
        try {
          await assertCurrent();
          if (!editing) {
            let value: unknown;
            if (peerSettingsMatch) {
              const result = parseBotPeerSettings(await service.settings(botId));
              if (result.botId !== botId) throw new Error("Invalid pair settings identity.");
              value = result;
            } else if (peerCatalogMatch) {
              const result = parseBotPeerCatalog(await service.catalog(botId));
              if (result.botId !== botId) throw new Error("Invalid pair catalog identity.");
              value = result;
            } else if (peerListMatch) {
              const result = parseBotPeerExchangeList(await service.exchanges(botId));
              if (result.botId !== botId) throw new Error("Invalid peer list identity.");
              value = result;
            } else if (peerEvidenceMatch) {
              const kind = peerEvidenceMatch[3] as "source" | "result",
                raw = await service.evidence(botId, exchangeId!, kind);
              if (!raw)
                throw new AidenRemoteServiceError(
                  "not_found",
                  "This exchange has no retained evidence of that kind.",
                  404,
                );
              const result = parseBotPeerEvidence(raw);
              if (result.exchangeId !== exchangeId || result.kind !== kind)
                throw new Error("Invalid exchange evidence identity.");
              value = result;
            } else {
              const raw = await service.exchange(botId, exchangeId!);
              if (!raw)
                throw new AidenRemoteServiceError(
                  "not_found",
                  "This exchange is unavailable.",
                  404,
                );
              value = ownedExchange(raw);
            }
            await assertCurrent();
            writeJson(response, 200, value);
            return;
          }
          const raw = await readJsonBody(request, BOT_PEER_LIMITS.mutationBytes);
          let result;
          if (peerStopMatch) {
            let command;
            try {
              command = parseBotPeerStopMutation(raw);
              if (command.botId !== botId || command.exchangeId !== exchangeId)
                throw new Error("Identity mismatch.");
            } catch {
              throw new AidenRemoteServiceError(
                "invalid_request",
                "Invalid exchange Stop request.",
                400,
              );
            }
            await assertCurrent();
            result = parseBotPeerStopResult(
              await service.stop(botId, exchangeId!, command, {
                signal: controller.signal,
                assertCurrent,
              }),
            );
            if (result.ok && result.mutationId !== command.mutationId)
              throw new Error("Invalid Stop decision receipt.");
            if (result.exchange) ownedExchange(result.exchange);
          } else {
            let command;
            try {
              command = parseBotPeerMutation(raw);
              if (command.botId !== botId) throw new Error("Identity mismatch.");
            } catch {
              throw new AidenRemoteServiceError("invalid_request", "Invalid pair change.", 400);
            }
            await assertCurrent();
            result = parseBotPeerMutationResult(
              await service.mutate(botId, command, { signal: controller.signal, assertCurrent }),
            );
            if (
              (result.ok && result.mutationId !== command.mutationId) ||
              (result.snapshot && result.snapshot.botId !== botId)
            )
              throw new Error("Invalid pair decision receipt.");
          }
          try {
            await assertCurrent();
          } catch (error) {
            if (result.ok)
              throw new AidenRemoteServiceError(
                "idempotency_in_flight",
                "The change may have completed. Retry the saved request when connected.",
                409,
              );
            throw error;
          }
          writeJson(response, 200, result);
          return;
        } finally {
          response.removeListener("close", closed);
          controller.abort();
        }
      }
      const openWorkEvidenceMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/open-work\/([A-Za-z0-9._:-]{1,160})\/evidence\/(source|result)$/u.exec(
          path,
        );
      if (openWorkEvidenceMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botOpenWork";
        if (!botOpenWorkWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Open work is not available on this computer.",
            404,
          );
        const device = await authenticate(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(device, ["chat:read", "bot:open-work"]);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const before = await dependencies.botOpenWork!.snapshot(openWorkEvidenceMatch[1]!);
        if (
          !holdsBotPeers(device, dependencies) &&
          !projectRemoteBotOpenWork(before, false).items.some(
            (item) => item.id === openWorkEvidenceMatch[2],
          )
        )
          throw new AidenRemoteServiceError("not_found", "This work item is unavailable.", 404);
        const evidence = await dependencies.botOpenWork!.evidence(
          openWorkEvidenceMatch[1]!,
          openWorkEvidenceMatch[2]!,
          openWorkEvidenceMatch[3] as "source" | "result",
        );
        if (!evidence)
          throw new AidenRemoteServiceError(
            "not_found",
            "This work item has no retained evidence of that kind.",
            404,
          );
        const current = await authenticateCredential(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(current, ["chat:read", "bot:open-work"]);
        if (
          current.id !== device.id ||
          current.acceptsBotCapabilities !== true ||
          (!holdsBotPeers(current, dependencies) &&
            before.items.some((item) => item.id === evidence.itemId && item.source.kind === "peer"))
        )
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Device authorization changed.",
            403,
          );
        writeJson(response, 200, evidence);
        return;
      }
      const openWorkMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/open-work$/u.exec(path);
      if (openWorkMatch && (request.method === "GET" || request.method === "POST")) {
        requireNoQuery(query);
        route = "botOpenWork";
        if (!botOpenWorkWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Open work is not available on this computer.",
            404,
          );
        const device = await authenticate(
          request,
          dependencies.devices,
          request.method === "GET" ? "bot:read" : "bot:write",
        );
        requireDeviceCapabilities(device, ["bot:read", "chat:read", "bot:open-work"]);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const currentAudience = async () => {
          const current = await authenticateCredential(
            request,
            dependencies.devices,
            request.method === "GET" ? "bot:read" : "bot:write",
          );
          requireDeviceCapabilities(current, ["bot:read", "chat:read", "bot:open-work"]);
          if (current.id !== device.id || current.acceptsBotCapabilities !== true)
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Device authorization changed.",
              403,
            );
          return holdsBotPeers(current, dependencies);
        };
        if (request.method === "GET") {
          const snapshot = await dependencies.botOpenWork!.snapshot(openWorkMatch[1]!);
          writeJson(response, 200, projectRemoteBotOpenWork(snapshot, await currentAudience()));
          return;
        }
        let mutation: BotOpenWorkMutation;
        try {
          mutation = parseBotOpenWorkMutation(await readJsonBody(request));
        } catch {
          throw new AidenRemoteServiceError("invalid_request", "Invalid Open work change.", 400);
        }
        const beforeMutation =
          mutation.action === "add"
            ? undefined
            : await dependencies.botOpenWork!.snapshot(openWorkMatch[1]!);
        if (
          !(await currentAudience()) &&
          beforeMutation &&
          !remoteBotOpenWorkMutationVisible(beforeMutation, mutation)
        )
          throw new AidenRemoteServiceError("not_found", "This work item is unavailable.", 404);
        // An accepted mutation keeps its durable identity across disconnects.
        const result = await dependencies.botOpenWork!.mutateByPerson(openWorkMatch[1]!, mutation);
        let peers: boolean;
        try {
          peers = await currentAudience();
        } catch (error) {
          if (result.ok)
            throw new AidenRemoteServiceError(
              "idempotency_in_flight",
              "The change may have completed. Retry the saved request when connected.",
              409,
            );
          throw error;
        }
        writeJson(response, 200, projectRemoteBotOpenWorkResult(result, peers));
        return;
      }
      const watchListMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/watches$/u.exec(path);
      const watchSourcesMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/watches\/sources$/u.exec(path);
      const watchTestMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/watches\/test$/u.exec(path);
      const watchItemMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/watches\/([A-Za-z0-9._:-]{1,160})$/u.exec(path);
      const watchEnabledMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/watches\/([A-Za-z0-9._:-]{1,160})\/enabled$/u.exec(
          path,
        );
      const watchRunMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/watches\/([A-Za-z0-9._:-]{1,160})\/run$/u.exec(path);
      const botWatchesMatch = watchEnabledMatch
        ? [...watchEnabledMatch, "enabled"]
        : watchRunMatch
          ? [...watchRunMatch, "run"]
          : watchSourcesMatch
            ? [...watchSourcesMatch, "sources"]
            : watchTestMatch
              ? [...watchTestMatch, "test"]
              : (watchItemMatch ?? watchListMatch);
      if (botWatchesMatch) {
        requireNoQuery(query);
        route = "botWatches";
        if (!botWatchesWired(dependencies))
          throw new AidenRemoteServiceError(
            "not_found",
            "Connector watches are not available on this computer.",
            404,
          );
        const device = await authenticate(
          request,
          dependencies.devices,
          request.method === "GET" ? "bot:read" : "bot:write",
        );
        requireDeviceCapabilities(device, ["bot:read", "bot:watches"]);
        if (device.acceptsBotCapabilities !== true)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Negotiate Bot capabilities first.",
            403,
          );
        const service = dependencies.botWatches!;
        const botId = botWatchesMatch[1]!;
        const id = botWatchesMatch[2];
        const action = botWatchesMatch[3];
        if (!id && request.method === "GET") {
          writeJson(response, 200, await callBotWatch(() => service.list(botId)));
          return;
        }
        const body = await readJsonBody(request);
        if (id === "sources" && request.method === "POST" && !action) {
          connectorFields(body, []);
          const controller = new AbortController();
          const abort = () => controller.abort();
          const closed = () => {
            if (!response.writableEnded) abort();
          };
          response.once("close", closed);
          const assertCurrent = async () => {
            controller.signal.throwIfAborted();
            admitDevice(device.id)();
            const current = await authenticateCredential(
              request,
              dependencies.devices,
              "bot:write",
            );
            if (current.id !== device.id || current.acceptsBotCapabilities !== true)
              throw new AidenRemoteServiceError(
                "capability_denied",
                "This source inspection is no longer authorized.",
                403,
              );
            requireDeviceCapabilities(current, ["bot:read", "bot:watches"]);
            admitDevice(device.id)();
            controller.signal.throwIfAborted();
          };
          if (response.destroyed && !response.writableEnded) abort();
          try {
            await assertCurrent();
            const result = await callBotWatch(() =>
              service.discoverSources(botId, { signal: controller.signal, assertCurrent }),
            );
            await assertCurrent();
            if (!controller.signal.aborted) writeJson(response, 200, result);
          } finally {
            response.off("close", closed);
          }
          return;
        }
        if (id === "test" && request.method === "POST" && !action) {
          const fields = connectorFields(body, [
            "id",
            "expectedRevision",
            "sourceChoiceId",
            "condition",
          ]);
          writeJson(
            response,
            200,
            await callBotWatch(() =>
              service.testCheck({ ...fields, botId } as Parameters<typeof service.testCheck>[0]),
            ),
          );
          return;
        }
        if (!id && request.method === "POST") {
          const fields = connectorFields(body, [
            "mutationId",
            "sourceChoiceId",
            "name",
            "prompt",
            "condition",
            "everyMinutes",
          ]);
          writeJson(
            response,
            201,
            await callBotWatch(() =>
              service.create({ ...fields, botId } as Parameters<typeof service.create>[0]),
            ),
          );
          return;
        }
        if (id && !action && request.method === "PATCH") {
          const fields = connectorFields(body, [
            "expectedRevision",
            "mutationId",
            "sourceChoiceId",
            "name",
            "prompt",
            "condition",
            "everyMinutes",
          ]);
          writeJson(
            response,
            200,
            await callBotWatch(() =>
              service.update({ ...fields, botId, id } as Parameters<typeof service.update>[0]),
            ),
          );
          return;
        }
        if (id && !action && request.method === "DELETE") {
          const fields = connectorFields(body, ["expectedRevision", "mutationId"]);
          writeJson(
            response,
            200,
            await callBotWatch(() =>
              service.remove({ ...fields, botId, id } as Parameters<typeof service.remove>[0]),
            ),
          );
          return;
        }
        if (id && action === "enabled" && request.method === "POST") {
          const fields = connectorFields(body, ["expectedRevision", "mutationId", "enabled"]);
          writeJson(
            response,
            200,
            await callBotWatch(() =>
              service.setEnabled({ ...fields, botId, id } as Parameters<
                typeof service.setEnabled
              >[0]),
            ),
          );
          return;
        }
        if (id && action === "run" && request.method === "POST") {
          const fields = connectorFields(body, ["expectedRevision", "mutationId"]);
          writeJson(
            response,
            200,
            await callBotWatch(() =>
              service.runNow({ ...fields, botId, id } as Parameters<typeof service.runNow>[0]),
            ),
          );
          return;
        }
        throw new AidenRemoteServiceError(
          "not_found",
          "This connector watch route does not exist.",
          404,
        );
      }
      const botRoutinesMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routines$/u.exec(path);
      if (botRoutinesMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botRoutines";
        await authenticate(request, dependencies.devices, "bot:read");
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).listRoutines(botRoutinesMatch[1]!),
        );
        return;
      }
      if (botRoutinesMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botRoutines";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          201,
          await botSessionsOrNotFound(dependencies).createRoutine(
            device.id,
            botRoutinesMatch[1]!,
            key,
            body,
          ),
        );
        return;
      }
      const botRoutineMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routines\/([A-Za-z0-9._:-]{1,160})$/u.exec(path);
      if (botRoutineMatch && request.method === "PATCH") {
        requireNoQuery(query);
        route = "botRoutines";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).updateRoutine(
            botRoutineMatch[1]!,
            botRoutineMatch[2]!,
            revision,
            body,
          ),
        );
        return;
      }
      if (botRoutineMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "botRoutines";
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        await botSessionsOrNotFound(dependencies).deleteRoutine(
          botRoutineMatch[1]!,
          botRoutineMatch[2]!,
          revision,
        );
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      const botConnectionRequestMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/connection-requests$/u.exec(path);
      if (botConnectionRequestMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botConnectionRequests";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionsOrNotFound(dependencies).requestConnection(
            device.id,
            botConnectionRequestMatch[1]!,
            key,
            body,
          ),
        );
        return;
      }
      // --- Contract revision 27: Bot memory and proactivity. -------------------
      if (path === "/bots/routine-notifications" && request.method === "GET") {
        route = "botRoutineNotifications";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        // Previews quote the Bot's replies: reading them is a chat read.
        requireDeviceCapabilities(device, ["chat:read"]);
        const params = new URLSearchParams(query);
        if (
          [...params.keys()].some((name) => name !== "since") ||
          params.getAll("since").length > 1
        ) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "Only the since query is accepted.",
            400,
          );
        }
        const feed = await botSessionFeature(dependencies, "routineNotificationFeed")(
          params.get("since") ?? undefined,
          {
            issues: holdsBotIssues(device, dependencies),
            accessRequests: holdsBotAccessRequests(device, dependencies),
            messaging: holdsBotMessaging(device, dependencies),
            peers: holdsBotPeers(device, dependencies),
          },
        );
        const current = await authenticateCredential(request, dependencies.devices, "bot:read");
        requireDeviceCapabilities(current, ["chat:read"]);
        if (current.id !== device.id)
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Device authorization changed.",
            403,
          );
        requireRetainedBotProjectionGrants(device, current, [
          "bot:issues",
          "bot:access-requests",
          "bot:messaging",
        ]);
        writeJson(response, 200, {
          ...feed,
          notifications: feed.notifications.filter(
            (entry) => entry.kind !== "peer" || holdsBotPeers(current, dependencies),
          ),
        });
        return;
      }
      const botMemoryMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/memory$/u.exec(path);
      if (botMemoryMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botMemory";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        // Memory holds what the person said in chat: reading it is a chat read.
        requireDeviceCapabilities(device, ["chat:read"]);
        writeJson(
          response,
          200,
          await botSessionFeature(dependencies, "memory")(botMemoryMatch[1]!),
        );
        return;
      }
      const botMemoryEditsMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/memory\/edits$/u.exec(path);
      if (botMemoryEditsMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botMemory";
        const body = await readJsonBody(request, 4_096);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read", "chat:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionFeature(dependencies, "editMemory")(
            device.id,
            botMemoryEditsMatch[1]!,
            key,
            body,
          ),
        );
        return;
      }
      const botProposalMatch =
        /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-proposals\/([A-Za-z0-9-]{1,64})\/respond$/u.exec(
          path,
        );
      if (botProposalMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "botRoutineProposals";
        const body = await readJsonBody(request, 1_024);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await botSessionFeature(dependencies, "respondRoutineProposal")(
            device.id,
            botProposalMatch[1]!,
            botProposalMatch[2]!,
            key,
            body,
          ),
        );
        return;
      }
      const botSuggestionsMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/routine-suggestions$/u.exec(
        path,
      );
      if (botSuggestionsMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "botRoutineSuggestions";
        await authenticate(request, dependencies.devices, "bot:read");
        writeJson(
          response,
          200,
          await botSessionFeature(dependencies, "routineSuggestions")(botSuggestionsMatch[1]!),
        );
        return;
      }
      const botChatsMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/chats$/u.exec(path);
      if (botChatsMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "bots";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read", "chat:write"]);
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          201,
          await dependencies.bots.createChat(device.id, botChatsMatch[1]!, key, body),
        );
        return;
      }
      const botCapabilitiesMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})\/capabilities$/u.exec(path);
      if (botCapabilitiesMatch && request.method === "PATCH") {
        requireNoQuery(query);
        route = "botCapabilities";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(
          response,
          200,
          await dependencies.bots.updateAccess(device.id, botCapabilitiesMatch[1]!, revision, body),
        );
        return;
      }
      const botMatch = /^\/bots\/([A-Za-z0-9._:-]{1,160})$/u.exec(path);
      if (botMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "bot";
        const device = await authenticate(request, dependencies.devices, "bot:read");
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await writeBotDetail(
          response,
          200,
          await dependencies.bots.get(botMatch[1]!, device.id),
          device,
          dependencies,
        );
        return;
      }
      if (botMatch && request.method === "PATCH") {
        requireNoQuery(query);
        route = "bot";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        try {
          parseAidenRemoteBotIdentityPatchRequest(body, {
            allowChatActivity:
              device.capabilities.has("bot:activity") && botActivityWired(dependencies),
            allowBotMessaging: holdsBotMessaging(device, dependencies),
          });
        } catch {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The Bot identity update is invalid.",
            400,
          );
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        await writeBotDetail(
          response,
          200,
          await dependencies.bots.updateIdentity(botMatch[1]!, revision, body, device.id),
          device,
          dependencies,
        );
        return;
      }
      if (botMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "bot";
        const device = await authenticate(request, dependencies.devices, "bot:write");
        requireDeviceCapabilities(device, ["bot:read"]);
        if (!dependencies.bots) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        if (!dependencies.bots.delete) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await dependencies.bots.delete(botMatch[1]!, revision);
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      if (path === "/workspaces" && request.method === "GET") {
        requireNoQuery(query);
        route = "workspaces";
        await authenticate(request, dependencies.devices, "workspace:read");
        if (!dependencies.workspaces)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.workspaces.list());
        return;
      }
      if (path === "/workspaces" && request.method === "POST") {
        requireNoQuery(query);
        route = "workspaces";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "workspace:manage");
        if (!dependencies.workspaces)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const cloning =
          body !== null &&
          typeof body === "object" &&
          (body as { mode?: unknown }).mode === "clone";
        if (cloning && (!isDesktopDevice(device) || !device.capabilities.has("workspace:browse")))
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Cloning projects requires a paired computer with folder browsing access.",
            403,
          );
        const controller = new AbortController();
        const closed = () => {
          if (!response.writableEnded) controller.abort();
        };
        if (cloning) {
          response.once("close", closed);
          if (response.destroyed && !response.writableEnded) controller.abort();
        }
        try {
          const result = await dependencies.workspaces.create(
            device.id,
            key,
            body,
            controller.signal,
          );
          if (!controller.signal.aborted) writeJson(response, 201, result);
        } finally {
          response.off("close", closed);
        }
        return;
      }
      const workspaceMatch = /^\/workspaces\/([A-Za-z0-9_-]{1,128})$/u.exec(path);
      if (workspaceMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "workspace";
        await authenticate(request, dependencies.devices, "workspace:read");
        if (!dependencies.workspaces)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.workspaces.get(workspaceMatch[1]!));
        return;
      }
      const workspaceArtifactsMatch = /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/artifacts$/u.exec(
        path,
      );
      if (workspaceArtifactsMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "workspaceArtifacts";
        await authenticate(request, dependencies.devices, "workspace:read");
        if (!dependencies.workspaces || !dependencies.workspaceArtifacts) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        // The workspace must be one this device can read before its pages are named.
        await dependencies.workspaces.get(workspaceArtifactsMatch[1]!);
        writeJson(
          response,
          200,
          await dependencies.workspaceArtifacts.list(workspaceArtifactsMatch[1]!),
        );
        return;
      }
      const workspaceArtifactDocumentMatch =
        /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/artifacts\/([A-Za-z0-9_-]{1,64})\/document$/u.exec(
          path,
        );
      if (workspaceArtifactDocumentMatch && request.method === "GET") {
        route = "workspaceArtifactDocument";
        await authenticate(request, dependencies.devices, "workspace:read");
        const artifacts = dependencies.workspaceArtifacts;
        if (!dependencies.workspaces || !artifacts || artifacts.supportsDocuments !== true) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        let appearance: VisualViewerAppearance;
        try {
          appearance = parseVisualViewerQuery(new URLSearchParams(query));
        } catch (error) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            error instanceof Error ? error.message : "The artifact document query is invalid.",
            400,
          );
        }
        await dependencies.workspaces.get(workspaceArtifactDocumentMatch[1]!);
        writeVisualDocument(
          response,
          request,
          await artifacts.document(
            workspaceArtifactDocumentMatch[1]!,
            workspaceArtifactDocumentMatch[2]!,
            appearance,
          ),
        );
        return;
      }
      if (workspaceMatch && request.method === "PATCH") {
        requireNoQuery(query);
        route = "workspace";
        const body = await readJsonBody(request);
        await authenticate(request, dependencies.devices, "workspace:manage");
        if (!dependencies.workspaces)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(
          response,
          200,
          await dependencies.workspaces.update(workspaceMatch[1]!, revision, body),
        );
        return;
      }
      if (workspaceMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "workspace";
        await authenticate(request, dependencies.devices, "workspace:manage");
        if (!dependencies.workspaces)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        await dependencies.workspaces.remove(workspaceMatch[1]!, revision);
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      const workspaceFilesMatch = /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/files$/u.exec(path);
      if (workspaceFilesMatch && request.method === "GET") {
        const params = new URLSearchParams(query);
        if (
          query &&
          (params.get("tree") !== "1" ||
            [...params.keys()].some(
              (key) =>
                !["tree", "directory", "cursor"].includes(key) || params.getAll(key).length !== 1,
            ) ||
            (params.has("directory") &&
              !/^file_[A-Za-z0-9_-]{43}$/u.test(params.get("directory")!)) ||
            (params.has("cursor") && !/^cur_[A-Za-z0-9_-]{43}$/u.test(params.get("cursor")!)))
        ) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The file page request is invalid.",
            400,
          );
        }
        route = "workspaceFiles";
        const device = await authenticate(request, dependencies.devices, "files:read");
        if (!dependencies.files)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        if (query && !dependencies.files.children)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          query
            ? await dependencies.files.children!(
                device.id,
                workspaceFilesMatch[1]!,
                params.get("directory") ?? undefined,
                params.get("cursor") ?? undefined,
              )
            : await dependencies.files.list(device.id, workspaceFilesMatch[1]!),
        );
        return;
      }
      const workspaceFileByPathMatch =
        /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/files\/by-path$/u.exec(path);
      if (workspaceFileByPathMatch && request.method === "GET") {
        route = "workspaceFileByPath";
        const params = new URLSearchParams(query);
        const keys = [...params.keys()];
        const relativePath = params.get("path");
        if (
          !query ||
          keys.length !== 1 ||
          keys[0] !== "path" ||
          params.getAll("path").length !== 1 ||
          !relativePath
        ) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The file path request is invalid.",
            400,
          );
        }
        const device = await authenticate(request, dependencies.devices, "files:read");
        if (!dependencies.files?.readByPath)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.files.readByPath(
            device.id,
            workspaceFileByPathMatch[1]!,
            relativePath,
          ),
        );
        return;
      }
      const workspaceFileMatch =
        /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/files\/(file_[A-Za-z0-9_-]{43})$/u.exec(path);
      if (workspaceFileMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "workspaceFile";
        const device = await authenticate(request, dependencies.devices, "files:read");
        if (!dependencies.files)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.files.read(device.id, workspaceFileMatch[1]!, workspaceFileMatch[2]!),
        );
        return;
      }
      if (workspaceFileMatch && request.method === "PUT") {
        requireNoQuery(query);
        route = "workspaceFile";
        await authenticateCredential(request, dependencies.devices, "files:write");
        allowLongUpload(request);
        const body = await readJsonBody(request, MAX_FILE_REQUEST_BODY_BYTES);
        const device = await authenticate(request, dependencies.devices, "files:write");
        if (!dependencies.files)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.files.write(
            device.id,
            workspaceFileMatch[1]!,
            workspaceFileMatch[2]!,
            body,
          ),
        );
        return;
      }
      const gitBaseMatch =
        /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/git\/(review|diff|branches|checkout|commit|push-capability|push|compare|comparison-diff|worktrees)$/u.exec(
          path,
        );
      if (gitBaseMatch) {
        requireNoQuery(query);
        route = "workspaceGit";
        const workspaceId = gitBaseMatch[1]!;
        const action = gitBaseMatch[2]!;
        const readRoute =
          (action === "review" && request.method === "GET") ||
          (action === "diff" && request.method === "POST") ||
          (action === "branches" && request.method === "GET") ||
          (action === "push-capability" && request.method === "GET") ||
          (action === "compare" && request.method === "POST") ||
          (action === "comparison-diff" && request.method === "POST") ||
          (action === "worktrees" && request.method === "GET");
        const writeRoute =
          (action === "branches" && request.method === "POST") ||
          (action === "checkout" && request.method === "POST") ||
          (action === "commit" && request.method === "POST") ||
          (action === "push" && request.method === "POST") ||
          (action === "worktrees" && request.method === "POST");
        if (readRoute || writeRoute) {
          const body = request.method === "POST" ? await readJsonBody(request) : undefined;
          const device = await authenticate(
            request,
            dependencies.devices,
            writeRoute ? "git:write" : "git:read",
          );
          if (!dependencies.git)
            throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
          if (action === "review" && request.method === "GET") {
            writeJson(response, 200, await dependencies.git.review(device.id, workspaceId));
            return;
          }
          if (action === "diff" && request.method === "POST") {
            writeJson(response, 200, await dependencies.git.diff(device.id, workspaceId, body));
            return;
          }
          if (action === "branches" && request.method === "GET") {
            writeJson(response, 200, await dependencies.git.branches(device.id, workspaceId));
            return;
          }
          if (action === "branches" && request.method === "POST") {
            const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
            writeJson(
              response,
              202,
              await dependencies.git.createBranch(device.id, workspaceId, key, body),
            );
            return;
          }
          if (action === "checkout" && request.method === "POST") {
            const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
            writeJson(
              response,
              202,
              await dependencies.git.checkout(device.id, workspaceId, key, body),
            );
            return;
          }
          if (action === "commit" && request.method === "POST") {
            const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
            writeJson(
              response,
              202,
              await dependencies.git.commit(device.id, workspaceId, key, body),
            );
            return;
          }
          if (action === "push-capability" && request.method === "GET") {
            writeJson(response, 200, await dependencies.git.pushCapability(device.id, workspaceId));
            return;
          }
          if (action === "push" && request.method === "POST") {
            const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
            writeJson(
              response,
              202,
              await dependencies.git.push(device.id, workspaceId, key, body),
            );
            return;
          }
          if (action === "compare" && request.method === "POST") {
            writeJson(response, 200, await dependencies.git.compare(device.id, workspaceId, body));
            return;
          }
          if (action === "comparison-diff" && request.method === "POST") {
            writeJson(
              response,
              200,
              await dependencies.git.comparisonDiff(device.id, workspaceId, body),
            );
            return;
          }
          if (action === "worktrees" && request.method === "GET") {
            writeJson(response, 200, await dependencies.git.worktrees(device.id, workspaceId));
            return;
          }
          if (action === "worktrees" && request.method === "POST") {
            const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
            writeJson(
              response,
              202,
              await dependencies.git.createWorktree(device.id, workspaceId, key, body),
            );
            return;
          }
        }
      }
      const managedWorktreeMatch =
        /^\/workspaces\/([A-Za-z0-9_-]{1,128})\/git\/managed-worktree$/u.exec(path);
      if (managedWorktreeMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "workspaceGit";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "git:write");
        if (!dependencies.git)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          202,
          await dependencies.git.deleteManagedWorktree(
            device.id,
            managedWorktreeMatch[1]!,
            revision,
            key,
            body,
          ),
        );
        return;
      }
      if (path === "/scheduled-tasks" && request.method === "GET") {
        const { includeTriggers } = scheduledTriggersQuery(query);
        route = "scheduledTasks";
        const device = await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.schedules.list(
            device.id,
            includeTriggers ? { includeTriggers: true } : undefined,
          ),
        );
        return;
      }
      if (path === "/scheduled-tasks" && request.method === "POST") {
        requireNoQuery(query);
        route = "scheduledTasks";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "schedule:write");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(response, 201, await dependencies.schedules.create(device.id, key, body));
        return;
      }
      if (path === "/scheduled-tasks/preview" && request.method === "POST") {
        requireNoQuery(query);
        route = "scheduledTasks";
        const body = await readJsonBody(request);
        await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, dependencies.schedules.preview(body));
        return;
      }
      if (path === "/scheduled-tasks/scripts" && request.method === "GET") {
        route = "scheduledTasks";
        const device = await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.schedules.scripts(device.id, scheduledScriptsQuery(query).workspaceId),
        );
        return;
      }
      if (path === "/scheduled-tasks/mcp-servers" && request.method === "GET") {
        requireNoQuery(query);
        route = "scheduledTasks";
        await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.schedules.mcpServers());
        return;
      }
      if (path === "/scheduled-tasks/notifications" && request.method === "GET") {
        route = "scheduledTasks";
        await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.schedules.notifications(scheduledNotificationsQuery(query).since),
        );
        return;
      }
      if (path === "/scheduled-tasks/settings" && request.method === "GET") {
        requireNoQuery(query);
        route = "scheduledTasks";
        await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.schedules.settings());
        return;
      }
      const buildAppControlAuthority = (
        device: AidenRemoteRouterAuthenticatedDevice,
        chats: NonNullable<typeof dependencies.chats>,
        chatId: string,
      ) => ({
        deviceId: device.id,
        capabilities: device.capabilities,
        current: () => {
          try {
            dependencies.devices.acquireDeviceAuthorization(device.id, false)();
            return true;
          } catch {
            return false;
          }
        },
        authorize: async (access: "read" | "write" = "read") => {
          await requireChatAccess(chats, device, chatId, access);
        },
      });
      const appControlMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/controls\/([A-Za-z0-9_-]{1,128})$/u.exec(path);
      if (appControlMatch && (request.method === "GET" || request.method === "POST")) {
        requireNoQuery(query);
        route = "appControls";
        const device = await authenticate(
          request,
          dependencies.devices,
          request.method === "GET" ? "app-controls:read" : "app-controls:respond",
        );
        requireDeviceCapabilities(device, ["chat:read", "app-controls:read"]);
        if (!dependencies.appControls || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "Chat controls are unavailable.", 404);
        const chatId = appControlMatch[1]!,
          panelId = appControlMatch[2]!;
        const authority = buildAppControlAuthority(device, dependencies.chats, chatId);
        const value =
          request.method === "GET"
            ? await dependencies.appControls.get(authority, chatId, panelId)
            : await dependencies.appControls.apply(
                authority,
                chatId,
                panelId,
                await readJsonBody(request, 2048),
              );
        writeJson(response, 200, value);
        return;
      }
      const appProposalMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/proposals\/([A-Za-z0-9_-]{1,128})$/u.exec(path);
      if (appProposalMatch && (request.method === "GET" || request.method === "POST")) {
        requireNoQuery(query);
        route = "appProposals";
        const device = await authenticate(
          request,
          dependencies.devices,
          request.method === "GET" ? "app-proposals:read" : "app-controls:respond",
        );
        requireDeviceCapabilities(device, ["chat:read", "app-controls:read", "app-proposals:read"]);
        if (!dependencies.appProposals || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "Chat proposals are unavailable.", 404);
        const chatId = appProposalMatch[1]!,
          proposalId = appProposalMatch[2]!;
        const authority = buildAppControlAuthority(device, dependencies.chats, chatId);
        if (request.method === "GET") {
          writeJson(
            response,
            200,
            await dependencies.appProposals.get(authority, chatId, proposalId),
          );
          return;
        }
        const body = await readJsonBody(request, 32_768);
        const release = dependencies.devices.acquireDeviceAuthorization(device.id, true);
        try {
          writeJson(
            response,
            200,
            await dependencies.appProposals.respond(authority, chatId, proposalId, body),
          );
        } finally {
          release();
        }
        return;
      }
      if (path === "/memory/settings" && request.method === "GET") {
        requireNoQuery(query);
        route = "memorySettings";
        await authenticate(request, dependencies.devices, "workspace:read");
        if (!dependencies.memorySettings)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.memorySettings.get());
        return;
      }
      if (path === "/memory/settings" && request.method === "PATCH") {
        requireNoQuery(query);
        route = "memorySettings";
        const body = await readJsonBody(request);
        await authenticate(request, dependencies.devices, "workspace:manage");
        if (!dependencies.memorySettings)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(response, 200, await dependencies.memorySettings.update(revision, body));
        return;
      }
      if (path === "/scheduled-tasks/settings" && request.method === "PATCH") {
        requireNoQuery(query);
        route = "scheduledTasks";
        const body = await readJsonBody(request);
        await authenticate(request, dependencies.devices, "schedule:write");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(response, 200, await dependencies.schedules.updateSettings(revision, body));
        return;
      }
      if (
        path === "/server/keep-awake" &&
        (request.method === "GET" || request.method === "PATCH")
      ) {
        requireNoQuery(query);
        route = "keepAwake";
        const write = request.method === "PATCH";
        const body = write ? await readJsonBody(request, 256) : undefined;
        await authenticate(
          request,
          dependencies.devices,
          write ? "schedule:write" : "schedule:read",
        );
        const schedules = dependencies.schedules;
        if (
          !schedules?.keepAwake ||
          !schedules.updateKeepAwake ||
          schedules.supportsKeepAwake !== true
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        if (!write) {
          writeJson(response, 200, await schedules.keepAwake());
          return;
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(response, 200, await schedules.updateKeepAwake(revision, body));
        return;
      }
      const scheduledRunsMatch = /^\/scheduled-tasks\/([A-Za-z0-9._:-]{1,160})\/runs$/u.exec(path);
      if (scheduledRunsMatch && request.method === "GET") {
        const { includeTriggers } = scheduledTriggersQuery(query);
        route = "scheduledTasks";
        await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.schedules.runs(
            scheduledRunsMatch[1]!,
            includeTriggers ? { includeTriggers: true } : undefined,
          ),
        );
        return;
      }
      const scheduledTestCheckMatch =
        /^\/scheduled-tasks\/([A-Za-z0-9._:-]{1,160})\/test-check$/u.exec(path);
      if (scheduledTestCheckMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "scheduledTasks";
        const device = await authenticate(request, dependencies.devices, "schedule:write");
        if (!dependencies.schedules?.testCheck)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.schedules.testCheck(device.id, scheduledTestCheckMatch[1]!),
        );
        return;
      }
      const scheduledActionMatch =
        /^\/scheduled-tasks\/([A-Za-z0-9._:-]{1,160})\/(pause|resume|run)$/u.exec(path);
      if (scheduledActionMatch && request.method === "POST") {
        const { includeTriggers } = scheduledTriggersQuery(query);
        route = "scheduledTasks";
        const device = await authenticate(request, dependencies.devices, "schedule:write");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const taskId = scheduledActionMatch[1]!;
        const action = scheduledActionMatch[2]!;
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        const triggerOptions = includeTriggers ? { includeTriggers: true } : undefined;
        if (action === "run") {
          writeJson(
            response,
            202,
            await dependencies.schedules.run(device.id, taskId, revision, key, triggerOptions),
          );
          return;
        }
        writeJson(
          response,
          202,
          action === "pause"
            ? await dependencies.schedules.pause(device.id, taskId, revision, key, triggerOptions)
            : await dependencies.schedules.resume(device.id, taskId, revision, key, triggerOptions),
        );
        return;
      }
      const scheduledTaskMatch = /^\/scheduled-tasks\/([A-Za-z0-9._:-]{1,160})$/u.exec(path);
      if (scheduledTaskMatch && request.method === "GET") {
        const { includeTriggers } = scheduledTriggersQuery(query);
        route = "scheduledTasks";
        const device = await authenticate(request, dependencies.devices, "schedule:read");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.schedules.get(
            device.id,
            scheduledTaskMatch[1]!,
            includeTriggers ? { includeTriggers: true } : undefined,
          ),
        );
        return;
      }
      if (scheduledTaskMatch && request.method === "PATCH") {
        requireNoQuery(query);
        route = "scheduledTasks";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "schedule:write");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(
          response,
          200,
          await dependencies.schedules.update(device.id, scheduledTaskMatch[1]!, revision, body),
        );
        return;
      }
      if (scheduledTaskMatch && request.method === "DELETE") {
        const { includeTriggers } = scheduledTriggersQuery(query);
        route = "scheduledTasks";
        await authenticate(request, dependencies.devices, "schedule:write");
        if (!dependencies.schedules)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        await dependencies.schedules.remove(
          scheduledTaskMatch[1]!,
          revision,
          includeTriggers ? { includeTriggers: true } : undefined,
        );
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      if (path === "/workspace-browser/roots" && request.method === "GET") {
        requireNoQuery(query);
        route = "workspaceBrowserRoots";
        const device = await authenticate(request, dependencies.devices, "workspace:browse");
        if (!dependencies.workspaceBrowser)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.workspaceBrowser.listRoots(device.id));
        return;
      }
      if (path === "/workspace-browser/children" && request.method === "GET") {
        route = "workspaceBrowserChildren";
        const device = await authenticate(request, dependencies.devices, "workspace:browse");
        if (!dependencies.workspaceBrowser)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const parsed = browserQuery(query);
        writeJson(
          response,
          200,
          await dependencies.workspaceBrowser.listChildren(
            device.id,
            parsed.location,
            parsed.cursor,
          ),
        );
        return;
      }
      if (path === "/workspace-browser/selections" && request.method === "POST") {
        requireNoQuery(query);
        route = "workspaceBrowserSelection";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "workspace:browse");
        if (!dependencies.workspaceBrowser)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          201,
          await dependencies.workspaceBrowser.createSelection(device.id, selectionLocation(body)),
        );
        return;
      }
      if (path === "/providers" && request.method === "POST") {
        requireNoQuery(query);
        route = "providers";
        const device = await authenticate(request, dependencies.devices, "workspace:manage");
        requireDeviceCapabilities(device, ["server:read"]);
        if (!dependencies.providers)
          throw new AidenRemoteServiceError(
            "not_found",
            "Creating providers needs a newer Aiden Agent on your computer.",
            404,
          );
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const body = await readJsonBody(request);
        const release = dependencies.devices.acquireDeviceAuthorization(device.id, true);
        try {
          writeJson(
            response,
            201,
            await dependencies.providers.create(device.id, key, body, () => {
              try {
                admitDevice(device.id)();
                return true;
              } catch {
                return false;
              }
            }),
          );
        } finally {
          release();
        }
        return;
      }
      if (path === "/models" && request.method === "GET") {
        requireNoQuery(query);
        route = "models";
        await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.models)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.models.list());
        return;
      }
      if (path === "/usage" && request.method === "GET") {
        route = "usage";
        await authenticate(request, dependencies.devices, "server:read");
        if (!dependencies.usage)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.usage.summary(usageQuery(query)));
        return;
      }
      const readAloudChatMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/read-aloud$/u.exec(path);
      const readAloudStopMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/read-aloud\/stop$/u.exec(
        path,
      );
      const readAloudAudioMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/read-aloud\/audio\/([A-Za-z0-9-]{1,128})\/(\d{1,5})\/(\d{1,9})$/u.exec(
          path,
        );
      const readAloudMatch = readAloudChatMatch ?? readAloudStopMatch ?? readAloudAudioMatch;
      if ((path === "/read-aloud" && request.method === "GET") || readAloudMatch) {
        requireNoQuery(query);
        route = "readAloud";
        const method = request.method;
        const device = await authenticate(
          request,
          dependencies.devices,
          method === "GET" ? "chat:read" : "chat:write",
        );
        const service = dependencies.readAloud;
        if (!service || !dependencies.chats)
          throw new AidenRemoteServiceError(
            "not_found",
            "Read Aloud needs a newer Aiden Agent on your computer.",
            404,
          );
        if (!readAloudMatch) {
          writeJson(response, 200, await service.status());
          return;
        }
        const chatId = readAloudMatch[1]!;
        await requireChatAccess(
          dependencies.chats,
          device,
          chatId,
          method === "GET" ? "read" : "write",
        );
        const chats = dependencies.chats;
        const authority = {
          deviceId: device.id,
          chatId,
          current: () => {
            try {
              dependencies.devices.acquireDeviceAuthorization(device.id, false)();
              return true;
            } catch {
              return false;
            }
          },
          authorize: async () => {
            await requireChatAccess(chats, device, chatId, "write");
          },
        };
        if (method === "GET" && readAloudAudioMatch) {
          writeJson(
            response,
            200,
            await service.read(
              authority,
              readAloudAudioMatch[2]!,
              Number(readAloudAudioMatch[3]),
              Number(readAloudAudioMatch[4]),
            ),
          );
        } else if (method === "GET" && readAloudChatMatch) {
          writeJson(response, 200, await service.status(authority));
        } else if (method === "POST" && !readAloudAudioMatch) {
          const body = await readJsonBody(request, 4096);
          writeJson(
            response,
            200,
            readAloudStopMatch
              ? service.stop(authority, body)
              : await service.start(authority, body),
          );
        } else
          throw new AidenRemoteServiceError(
            "not_found",
            "Read Aloud is set up in Aiden Agent on your computer.",
            404,
          );
        return;
      }
      const liveSessionMatch =
        /^\/live\/sessions\/(live_[A-Za-z0-9_-]{16,64})(?:\/(events|audio|frames))?$/u.exec(path);
      if (path === "/live" || path === "/live/sessions" || liveSessionMatch) {
        requireNoQuery(query);
        route = "liveVoice";
        const service = dependencies.liveVoice;
        if (!service) {
          // An unwired host has no Live routes at all, whatever the device holds.
          await authenticate(request, dependencies.devices, "server:read");
          throw new AidenRemoteServiceError(
            "not_found",
            "Live voice is unavailable on this Aiden installation.",
            404,
          );
        }
        const device = await authenticate(request, dependencies.devices, "live:voice");
        if (isDesktopDevice(device))
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Live voice calls are made from a paired phone.",
            403,
          );
        const authority = {
          deviceId: device.id,
          current: () => {
            try {
              dependencies.devices.acquireDeviceAuthorization(device.id, false)();
              return true;
            } catch {
              return false;
            }
          },
        };
        const method = request.method;
        const part = liveSessionMatch?.[2];
        if (path === "/live" && method === "GET") {
          writeJson(response, 200, await service.status());
        } else if (path === "/live/sessions" && method === "POST") {
          writeJson(
            response,
            201,
            await service.start(authority, await readJsonBody(request, 256)),
          );
        } else if (liveSessionMatch && part === undefined && method === "DELETE") {
          service.stop(authority, liveSessionMatch[1]!);
          response.writeHead(204, responseHeaders());
          response.end();
        } else if (liveSessionMatch && part === "events" && method === "GET") {
          service.serveEvents(authority, liveSessionMatch[1]!, response);
        } else if (
          liveSessionMatch &&
          (part === "audio" || part === "frames") &&
          method === "POST"
        ) {
          const audio = part === "audio";
          const type = String(request.headers["content-type"] ?? "")
            .split(";")[0]!
            .trim()
            .toLowerCase();
          if (type !== (audio ? "application/octet-stream" : "image/jpeg")) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              audio
                ? "Live audio is sent as application/octet-stream."
                : "A Live camera still is sent as image/jpeg.",
              415,
            );
          }
          const body = await readRawBody(
            request,
            audio
              ? AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES
              : AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES,
          );
          if (!body)
            throw new AidenRemoteServiceError(
              "payload_too_large",
              audio
                ? "Post at most 400 ms of Live audio at a time."
                : "That camera still is too large.",
              413,
            );
          if (audio) service.sendAudio(authority, liveSessionMatch[1]!, body);
          else service.sendFrame(authority, liveSessionMatch[1]!, body);
          response.writeHead(204, responseHeaders());
          response.end();
        } else {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        return;
      }
      if (path === "/speech" && request.method === "GET") {
        requireNoQuery(query);
        route = "speech";
        await authenticate(request, dependencies.devices, "server:read");
        if (!dependencies.speech)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.speech.status());
        return;
      }
      if (path === "/speech" && request.method === "PATCH") {
        requireNoQuery(query);
        route = "speech";
        const body = await readJsonBody(request, 1_024);
        await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.speech)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.speech.select(body));
        return;
      }
      const speechModelDownloadMatch = /^\/speech\/models\/([A-Za-z0-9._-]{1,64})\/download$/u.exec(
        path,
      );
      if (speechModelDownloadMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "speech";
        await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.speech)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          202,
          await dependencies.speech.startDownload(speechModelDownloadMatch[1]!),
        );
        return;
      }
      if (speechModelDownloadMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "speech";
        await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.speech)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.speech.cancelDownload(speechModelDownloadMatch[1]!),
        );
        return;
      }
      const speechModelMatch = /^\/speech\/models\/([A-Za-z0-9._-]{1,64})$/u.exec(path);
      if (speechModelMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "speech";
        await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.speech)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.speech.deleteModel(speechModelMatch[1]!));
        return;
      }
      if (path === "/speech/transcriptions" && request.method === "POST") {
        requireNoQuery(query);
        route = "speech";
        // Reject unpaired peers before buffering the larger bounded speech body.
        // Re-authenticate through the mutation fence after parsing so revocation
        // that races the upload still prevents application-service admission.
        await authenticateCredential(request, dependencies.devices, "chat:write");
        allowLongUpload(request);
        const encoding = speechRequestEncoding(request);
        const body = await readJsonBody(request, AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES, encoding);
        await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.speech)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.speech.transcribe(body));
        return;
      }
      if (path === "/chats" && request.method === "GET") {
        route = "chats";
        await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(response, 200, await dependencies.chats.list(chatsQuery(query).workspaceId));
        return;
      }
      if (path === "/chat-summaries" && request.method === "GET") {
        route = "chatSummaries";
        await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.chats?.listSummaries) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const input = chatSummariesQuery(query);
        writeJson(response, 200, await dependencies.chats.listSummaries(input.limit, input.cursor));
        return;
      }
      if (path === "/chats" && request.method === "POST") {
        requireNoQuery(query);
        route = "chats";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(response, 201, await dependencies.chats.create(device.id, key, body));
        return;
      }
      const chatMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})$/u.exec(path);
      if (chatMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "chat";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        await requireChatAccess(dependencies.chats, device, chatMatch[1]!, "read");
        if (dependencies.chats.getConditional) {
          const result = await dependencies.chats.getConditional(chatMatch[1]!, {
            ifNoneMatch: request.headers["if-none-match"],
            appControls: device.capabilities.has("app-controls:read"),
            appProposals: device.capabilities.has("app-proposals:read"),
          });
          if (result.notModified) {
            writeNotModified(response, result.etag);
            return;
          }
          writeJson(response, 200, withAppPanelFallback(device, result.value), result.etag);
          return;
        }
        const chat = await dependencies.chats.get(chatMatch[1]!);
        writeJson(response, 200, withAppPanelFallback(device, chat));
        return;
      }
      if (chatMatch && request.method === "PATCH") {
        requireNoQuery(query);
        route = "chat";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        writeJson(
          response,
          200,
          await runChatMutation(dependencies.chats, device, chatMatch[1]!, "chat", () =>
            dependencies.chats!.rename(chatMatch[1]!, revision, body),
          ),
        );
        return;
      }
      if (chatMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "chat";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        await runChatMutation(dependencies.chats, device, chatMatch[1]!, "chat", () =>
          dependencies.chats!.remove(chatMatch[1]!, revision),
        );
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      const readMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/read$/u.exec(path);
      if (readMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatRead";
        const body = await readJsonBody(request, 1_024);
        // Viewing is a read: a read-only device may still clear its own unread dot.
        const device = await authenticate(request, dependencies.devices, "chat:read");
        const chats = dependencies.chats;
        if (!chats?.markRead || chats.supportsReadMarkers !== true) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await requireChatAccess(chats, device, readMatch[1]!, "read");
        await chats.markRead(readMatch[1]!, body);
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      const triageMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/triage$/u.exec(path);
      if (triageMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatTriage";
        const body = await readJsonBody(request, 1_024);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const chats = dependencies.chats;
        if (!chats?.setTriage || chats.supportsTriage !== true) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await runChatMutation(chats, device, triageMatch[1]!, "chat", () =>
            chats.setTriage!(device.id, triageMatch[1]!, key, body),
          ),
        );
        return;
      }
      const moveMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/move$/u.exec(path);
      if (moveMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatMove";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await runChatMutation(dependencies.chats, device, moveMatch[1]!, "chat", () =>
            dependencies.chats!.move(device.id, moveMatch[1]!, revision, key, body),
          ),
        );
        return;
      }
      const newWorktreeMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/worktree$/u.exec(path);
      if (newWorktreeMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatNewWorktree";
        const body = await readJsonBody(request, 32_768);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const chats = dependencies.chats;
        if (!chats?.moveToNewWorktree || !newWorktreesWired(dependencies)) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        // Making a worktree is a Git write; the opt-in only says the phone can show it.
        requireDeviceCapabilities(device, ["git:write", "chat:new-worktree"]);
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          200,
          await runChatMutation(chats, device, newWorktreeMatch[1]!, "chat", () =>
            chats.moveToNewWorktree!(device.id, newWorktreeMatch[1]!, revision, key, body),
          ),
        );
        return;
      }
      const forkMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/fork$/u.exec(path);
      if (forkMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatFork";
        const body = await readJsonBody(request, 4_096);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const chats = dependencies.chats;
        if (!chats?.fork || chats.supportsForks !== true) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const revision = requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          201,
          await runChatMutation(chats, device, forkMatch[1]!, "chat", () =>
            chats.fork!(device.id, forkMatch[1]!, revision, key, body),
          ),
        );
        return;
      }
      const forkSummaryMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/fork-summary\/(retry|skip|cancel)$/u.exec(path);
      if (forkSummaryMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatForkSummary";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const chats = dependencies.chats;
        if (
          !chats?.retryForkSummary ||
          !chats.skipForkSummary ||
          !chats.cancelForkSummary ||
          chats.supportsForkSummaries !== true
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const chatId = forkSummaryMatch[1]!;
        const action = forkSummaryMatch[2] as "retry" | "skip" | "cancel";
        writeJson(
          response,
          200,
          await runChatMutation<unknown>(chats, device, chatId, "chat", () =>
            action === "retry"
              ? chats.retryForkSummary!(chatId)
              : action === "skip"
                ? chats.skipForkSummary!(chatId)
                : chats.cancelForkSummary!(chatId),
          ),
        );
        return;
      }
      const chatTasksMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/tasks$/u.exec(path);
      if (chatTasksMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "chatTasks";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        const chatProgress = dependencies.chatProgress;
        if (
          !dependencies.chats ||
          !chatProgress ||
          !progressCapabilitySupported(dependencies, "tasks:read")
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNegotiatedProgressCapability(device, "tasks:read");
        await requireChatAccess(dependencies.chats, device, chatTasksMatch[1]!, "read");
        writeJson(response, 200, await chatProgress.taskSnapshot(device.id, chatTasksMatch[1]!));
        return;
      }
      const chatAgentsMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/agents$/u.exec(path);
      if (chatAgentsMatch && request.method === "GET") {
        const agentsQuery = chatAgentsQuery(query);
        route = "chatAgents";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        const chatProgress = dependencies.chatProgress;
        if (
          !dependencies.chats ||
          !chatProgress ||
          !progressCapabilitySupported(dependencies, "agents:read")
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNegotiatedProgressCapability(device, "agents:read");
        await requireChatAccess(dependencies.chats, device, chatAgentsMatch[1]!, "read");
        writeJson(
          response,
          200,
          await chatProgress.agentRoster(
            device.id,
            chatAgentsMatch[1]!,
            agentsQuery.turnId,
            agentRosterOptions(device, dependencies),
          ),
        );
        return;
      }
      const chatAgentInterruptMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/agents\/([A-Za-z0-9._:-]{1,128})\/interrupt$/u.exec(
          path,
        );
      if (chatAgentInterruptMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatAgentInterrupt";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const chatProgress = dependencies.chatProgress;
        if (
          !dependencies.chats ||
          !chatProgress?.interruptAgent ||
          !agentInterruptSupported(dependencies)
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        // Targeting an agent requires being able to see it: the stop is
        // gated on the same negotiated read grant as the roster.
        requireNegotiatedProgressCapability(device, "agents:read");
        const [, chatId, agentId] = chatAgentInterruptMatch;
        writeJson(
          response,
          200,
          await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
            chatProgress.interruptAgent!(
              device.id,
              chatId!,
              agentId!,
              agentRosterOptions(device, dependencies),
            ),
          ),
        );
        return;
      }
      const chatWorkflowResumeMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/workflows\/([A-Za-z0-9._:-]{1,128})\/resume$/u.exec(
          path,
        );
      if (chatWorkflowResumeMatch && request.method === "POST") {
        requireNoQuery(query);
        const [, chatId, workflowId] = chatWorkflowResumeMatch;
        route = "chatWorkflowResume";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        deviceIdSuffix = device.id.slice(-8);
        const chatProgress = dependencies.chatProgress;
        if (
          !dependencies.chats ||
          !chatProgress ||
          !agentWorkflowResumeSupported(dependencies) ||
          !chatProgress.resumeWorkflow
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNegotiatedProgressCapability(device, "agents:read");
        if (
          !device.capabilities.has("agents:workflows-v1") ||
          !device.capabilities.has("agents:workflow-resume-v1")
        ) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "This device does not have access to workflow resume.",
            403,
          );
        }
        const hasBody =
          request.headers["content-type"] !== undefined ||
          (request.headers["content-length"] !== undefined &&
            request.headers["content-length"] !== "0") ||
          request.headers["transfer-encoding"] !== undefined;
        if (hasBody) {
          requireEmptyJsonObject(await readJsonBody(request, 64));
        }
        const rosterOpts = agentRosterOptions(device, dependencies);
        writeJson(
          response,
          200,
          await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
            chatProgress.resumeWorkflow!(device.id, chatId!, workflowId!, rosterOpts),
          ),
        );
        return;
      }
      const chatAgentControlMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/agents\/([A-Za-z0-9._:-]{1,128})\/(steer|retry|detach|discard-worktree)$/u.exec(
          path,
        );
      if (chatAgentControlMatch && request.method === "POST") {
        requireNoQuery(query);
        const [, chatId, agentId, action] = chatAgentControlMatch;
        route =
          action === "steer"
            ? "chatAgentSteer"
            : action === "retry"
              ? "chatAgentRetry"
              : action === "detach"
                ? "chatAgentDetach"
                : "chatAgentDiscardWorktree";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        deviceIdSuffix = device.id.slice(-8);
        const chatProgress = dependencies.chatProgress;
        if (!dependencies.chats || !chatProgress || !agentControlSupported(dependencies)) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNegotiatedProgressCapability(device, "agents:read");
        if (!device.capabilities.has("agents:control-v1")) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "This device does not have access to delegated agent controls.",
            403,
          );
        }
        const rosterOpts = agentRosterOptions(device, dependencies);
        if (action === "steer") {
          if (!chatProgress.steerAgent) {
            throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
          }
          const rawBody = await readJsonBody(request, 16_384);
          let parsedSteer: { instruction: string };
          try {
            parsedSteer = parseAidenRemoteAgentSteerRequest(rawBody);
          } catch (error) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              error instanceof Error ? error.message : "The agent steer request is invalid.",
              400,
            );
          }
          writeJson(
            response,
            200,
            await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
              chatProgress.steerAgent!(
                device.id,
                chatId!,
                agentId!,
                parsedSteer.instruction,
                rosterOpts,
              ),
            ),
          );
          return;
        }
        if (action === "discard-worktree") {
          if (!chatProgress.discardAgentWorktree) {
            throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
          }
          if (!rosterOpts?.includeWorktrees) {
            throw new AidenRemoteServiceError(
              "capability_denied",
              "Discarding a worktree requires agents:worktrees.",
              403,
            );
          }
          const rawBody = await readJsonBody(request, 256);
          let parsedDiscard: { confirmed: true };
          try {
            parsedDiscard = parseAidenRemoteAgentDiscardWorktreeRequest(rawBody);
          } catch (error) {
            throw new AidenRemoteServiceError(
              "invalid_request",
              error instanceof Error ? error.message : "The discard-worktree request is invalid.",
              400,
            );
          }
          writeJson(
            response,
            200,
            await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
              chatProgress.discardAgentWorktree!(
                device.id,
                chatId!,
                agentId!,
                parsedDiscard.confirmed,
                rosterOpts,
              ),
            ),
          );
          return;
        }
        const hasBody =
          request.headers["content-type"] !== undefined ||
          (request.headers["content-length"] !== undefined &&
            request.headers["content-length"] !== "0") ||
          request.headers["transfer-encoding"] !== undefined;
        if (hasBody) {
          requireEmptyJsonObject(await readJsonBody(request, 64));
        }
        if (action === "retry") {
          if (!chatProgress.retryAgent) {
            throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
          }
          writeJson(
            response,
            200,
            await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
              chatProgress.retryAgent!(device.id, chatId!, agentId!, rosterOpts),
            ),
          );
          return;
        }
        if (!chatProgress.detachAgent) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        if (!rosterOpts?.includeBackground) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Detaching an agent to the background requires agents:background-v1.",
            403,
          );
        }
        writeJson(
          response,
          200,
          await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
            chatProgress.detachAgent!(device.id, chatId!, agentId!, rosterOpts),
          ),
        );
        return;
      }
      const chatAgentQuestionAnswerMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/agents\/([A-Za-z0-9._:-]{1,128})\/questions\/([A-Za-z0-9._:-]{1,128})\/answer$/u.exec(
          path,
        );
      if (chatAgentQuestionAnswerMatch && request.method === "POST") {
        requireNoQuery(query);
        const [, chatId, agentId, questionId] = chatAgentQuestionAnswerMatch;
        route = "chatAgentQuestionAnswer";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        deviceIdSuffix = device.id.slice(-8);
        const chatProgress = dependencies.chatProgress;
        if (!dependencies.chats || !chatProgress || !agentQuestionsSupported(dependencies)) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNegotiatedProgressCapability(device, "agents:read");
        if (!device.capabilities.has("agents:questions-v1")) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "This device does not have access to delegated agent questions.",
            403,
          );
        }
        const rawBody = await readJsonBody(request, 16_384);
        let parsedAnswer: { reply: string };
        try {
          parsedAnswer = parseAidenRemoteAgentQuestionAnswerRequest(rawBody);
        } catch (error) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            error instanceof Error
              ? error.message
              : "The agent question answer request is invalid.",
            400,
          );
        }
        const rosterOpts = agentRosterOptions(device, dependencies);
        writeJson(
          response,
          200,
          await runChatMutation(dependencies.chats, device, chatId!, "chat", () =>
            chatProgress.answerAgentQuestion!(
              device.id,
              chatId!,
              agentId!,
              questionId!,
              parsedAnswer.reply,
              rosterOpts,
            ),
          ),
        );
        return;
      }
      const chatSkillsMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/skills$/u.exec(path);
      if (chatSkillsMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "chatSkills";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        const skillChats = dependencies.chats;
        if (
          !skillChats?.chatSkillCatalog ||
          !progressCapabilitySupported(dependencies, "skills:invoke")
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireNegotiatedProgressCapability(device, "skills:invoke");
        await requireChatAccess(skillChats, device, chatSkillsMatch[1]!, "read");
        writeJson(
          response,
          200,
          await skillChats.chatSkillCatalog(
            device.id,
            chatSkillsMatch[1]!,
            device.capabilities.has("app-controls:read"),
          ),
        );
        return;
      }
      const chatContextMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/context$/u.exec(path);
      if (chatContextMatch && request.method === "GET") {
        route = "chatContext";
        const selection = chatContextQuery(query);
        const device = await authenticate(request, dependencies.devices, "chat:read");
        const chats = dependencies.chats;
        if (!chats?.contextPressure || chats.supportsContextPressure !== true) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await requireChatAccess(chats, device, chatContextMatch[1]!, "read");
        writeJson(response, 200, await chats.contextPressure(chatContextMatch[1]!, selection));
        return;
      }
      const chatProgressEventsMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/progress\/events$/u.exec(
        path,
      );
      if (chatProgressEventsMatch && request.method === "GET") {
        route = "chatProgressEvents";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.chats || !dependencies.chatProgress?.openEvents) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const canReadTasks =
          device.acceptsProgressCapabilities === true &&
          device.capabilities.has("tasks:read") &&
          progressCapabilitySupported(dependencies, "tasks:read");
        const canReadAgents =
          device.acceptsProgressCapabilities === true &&
          device.capabilities.has("agents:read") &&
          progressCapabilitySupported(dependencies, "agents:read");
        const classification = await requireChatAccess(
          dependencies.chats,
          device,
          chatProgressEventsMatch[1]!,
          "read",
        );
        const canReadControls =
          !classification.botId &&
          device.acceptsProgressCapabilities === true &&
          device.capabilities.has("app-controls:read") &&
          Boolean(dependencies.appControls) &&
          (await dependencies.appControls!.enabled());
        if (!canReadTasks && !canReadAgents && !canReadControls) {
          throw new AidenRemoteServiceError(
            device.acceptsProgressCapabilities === true ? "not_found" : "capability_denied",
            device.acceptsProgressCapabilities === true
              ? "This progress capability is unavailable on this Aiden installation."
              : "This device does not have access to that Aiden capability.",
            device.acceptsProgressCapabilities === true ? 404 : 403,
          );
        }
        // The progress service must receive only the projections this device
        // can both read and the current server implementation can produce.
        // Passing the complete device grant set would let a partial-support
        // adapter emit a snapshot for an unsupported progress capability.
        const progressGrants = new Set<AidenRemoteCapability>();
        if (canReadTasks) progressGrants.add("tasks:read");
        if (canReadAgents) progressGrants.add("agents:read");
        if (canReadAgents && device.capabilities.has("agents:worktrees")) {
          progressGrants.add("agents:worktrees");
        }
        if (canReadAgents && device.capabilities.has("agents:background-v1")) {
          progressGrants.add("agents:background-v1");
        }
        if (canReadAgents && holdsAgentQuestions(device, dependencies)) {
          progressGrants.add("agents:questions-v1");
        }
        if (canReadAgents && device.capabilities.has("agents:acceptance-v1")) {
          progressGrants.add("agents:acceptance-v1");
        }
        if (canReadAgents && device.capabilities.has("agents:custom-v1")) {
          progressGrants.add("agents:custom-v1");
        }
        if (canReadAgents && device.capabilities.has("agents:usage-v1")) {
          progressGrants.add("agents:usage-v1");
        }
        if (canReadAgents && device.capabilities.has("agents:watchdog-v1")) {
          progressGrants.add("agents:watchdog-v1");
        }
        if (canReadAgents && device.capabilities.has("agents:workflows-v1")) {
          progressGrants.add("agents:workflows-v1");
          if (device.capabilities.has("agents:workflow-resume-v1")) {
            progressGrants.add("agents:workflow-resume-v1");
          }
        }
        if (canReadControls) progressGrants.add("app-controls:read");
        const progressEpoch = request.headers["aiden-progress-epoch"];
        if (
          progressEpoch !== undefined &&
          (typeof progressEpoch !== "string" || !/^[A-Za-z0-9._:-]{1,64}$/u.test(progressEpoch))
        ) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The progress epoch is invalid.",
            400,
          );
        }
        await dependencies.chatProgress.openEvents(
          device.id,
          chatProgressEventsMatch[1]!,
          progressGrants,
          streamAfter(request, query),
          response,
          progressEpoch,
        );
        return;
      }
      const turnsMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/turns$/u.exec(path);
      if (turnsMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "turns";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        writeJson(
          response,
          202,
          await runChatMutation(dependencies.chats, device, turnsMatch[1]!, "chat", () =>
            dependencies.chats!.startTurn(device.id, turnsMatch[1]!, key, body),
          ),
        );
        return;
      }
      const attachmentCollectionMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/attachments$/u.exec(
        path,
      );
      if (attachmentCollectionMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "chatAttachment";
        await authenticateCredential(request, dependencies.devices, "chat:write");
        allowLongUpload(request);
        const { body, raw } = await readAttachmentUploadBody(request);
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (raw) requireDeviceCapabilities(device, AIDEN_REMOTE_RAW_UPLOAD_CAPABILITIES);
        if (!dependencies.chats?.uploadAttachment)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          201,
          await runChatMutation(
            dependencies.chats,
            device,
            attachmentCollectionMatch[1]!,
            "chat",
            () =>
              dependencies.chats!.uploadAttachment!(device.id, attachmentCollectionMatch[1]!, body),
          ),
        );
        return;
      }
      const attachmentMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/attachments\/(att_[A-Za-z0-9_-]{43})$/u.exec(path);
      if (attachmentMatch && request.method === "DELETE") {
        requireNoQuery(query);
        route = "chatAttachment";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        if (!dependencies.chats?.removeAttachment)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        await runChatMutation(dependencies.chats, device, attachmentMatch[1]!, "chat", () =>
          dependencies.chats!.removeAttachment!(
            device.id,
            attachmentMatch[1]!,
            attachmentMatch[2]!,
          ),
        );
        response.writeHead(204, responseHeaders());
        response.end();
        return;
      }
      const attachmentContentMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/attachments\/([A-Za-z0-9._:-]{1,256})\/content$/u.exec(
          path,
        );
      if (attachmentContentMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "chatAttachment";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.chats?.attachmentContent) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await requireChatAccess(dependencies.chats, device, attachmentContentMatch[1]!, "read");
        writeAttachmentContent(
          response,
          await dependencies.chats.attachmentContent(
            attachmentContentMatch[1]!,
            attachmentContentMatch[2]!,
          ),
        );
        return;
      }
      const browserRecordingMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/recordings\/([A-Za-z0-9._:-]{1,128})$/u.exec(path);
      if (browserRecordingMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "chatBrowserRecording";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (
          !dependencies.chats?.browserRecording ||
          dependencies.chats.supportsBrowserRecordings !== true
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await requireChatAccess(dependencies.chats, device, browserRecordingMatch[1]!, "read");
        writeAttachmentContent(
          response,
          await dependencies.chats.browserRecording(
            browserRecordingMatch[1]!,
            browserRecordingMatch[2]!,
          ),
        );
        return;
      }
      const visualDocumentMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/visuals\/([A-Za-z0-9._:-]{1,256})\/document$/u.exec(
          path,
        );
      if (visualDocumentMatch && request.method === "GET") {
        route = "chatVisualDocument";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (
          !dependencies.chats?.visualDocument ||
          dependencies.chats.supportsVisualViewer !== true
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        let appearance: VisualViewerAppearance;
        try {
          appearance = parseVisualViewerQuery(new URLSearchParams(query));
        } catch (error) {
          throw new AidenRemoteServiceError(
            "invalid_request",
            error instanceof Error ? error.message : "The visual document query is invalid.",
            400,
          );
        }
        await requireChatAccess(dependencies.chats, device, visualDocumentMatch[1]!, "read");
        writeVisualDocument(
          response,
          request,
          await dependencies.chats.visualDocument(
            visualDocumentMatch[1]!,
            visualDocumentMatch[2]!,
            appearance,
          ),
        );
        return;
      }
      const chatSpendingReadMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/spending$/u.exec(path);
      const chatSpendingAllowMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/spending\/allow-more$/u.exec(path);
      const chatSpendingMatch =
        request.method === "GET"
          ? chatSpendingReadMatch
          : request.method === "POST"
            ? chatSpendingAllowMatch
            : null;
      if (chatSpendingMatch) {
        requireNoQuery(query);
        route = "chatSpending";
        const allowMore = chatSpendingMatch === chatSpendingAllowMatch;
        // Allow more takes `{}`: the If-Match revision is what it acts on.
        if (allowMore) requireEmptyJsonObject(await readJsonBody(request, 64));
        const device = await authenticate(
          request,
          dependencies.devices,
          allowMore ? "chat:write" : "chat:read",
        );
        if (!dependencies.spending || !dependencies.chats) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        await requireChatAccess(
          dependencies.chats,
          device,
          chatSpendingMatch[1]!,
          allowMore ? "write" : "read",
        );
        writeJson(
          response,
          200,
          allowMore
            ? await dependencies.spending.allowMoreChat(
                chatSpendingMatch[1]!,
                requiredHeader(request, "if-match", /^[\x21-\x7e]{1,128}$/u),
              )
            : await dependencies.spending.chat(chatSpendingMatch[1]!),
        );
        return;
      }
      const chatJobsListMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/jobs$/u.exec(path);
      const chatJobStopMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/jobs\/(job_[0-9a-f]{8})\/stop$/u.exec(path);
      const chatJobsMatch =
        request.method === "GET"
          ? chatJobsListMatch
          : request.method === "POST"
            ? chatJobStopMatch
            : null;
      if (chatJobsMatch) {
        requireNoQuery(query);
        route = "chatBackgroundJobs";
        const stop = chatJobsMatch === chatJobStopMatch;
        if (stop) requireEmptyJsonObject(await readJsonBody(request, 64));
        const device = await authenticate(
          request,
          dependencies.devices,
          stop ? "chat:write" : "chat:read",
        );
        if (!dependencies.backgroundJobs || !dependencies.chats) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        requireDeviceCapabilities(device, ["chat:jobs"]);
        await requireChatAccess(
          dependencies.chats,
          device,
          chatJobsMatch[1]!,
          stop ? "write" : "read",
        );
        writeJson(
          response,
          200,
          stop
            ? await dependencies.backgroundJobs.stop(chatJobsMatch[1]!, chatJobsMatch[2]!)
            : dependencies.backgroundJobs.list(chatJobsMatch[1]!),
        );
        return;
      }
      const streamMatch = /^\/streams\/([A-Za-z0-9._:-]{1,128})$/u.exec(path);
      if (streamMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "stream";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.streams || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const chatId = dependencies.streams.streamChatId(device.id, streamMatch[1]!);
        await requireChatAccess(dependencies.chats, device, chatId, "read", "stream");
        const status = dependencies.streams.status(device.id, streamMatch[1]!);
        writeJson(response, 200, status);
        return;
      }
      const eventsMatch = /^\/streams\/([A-Za-z0-9._:-]{1,128})\/events$/u.exec(path);
      if (eventsMatch && request.method === "GET") {
        route = "streamEvents";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.streams || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const chatId = dependencies.streams.streamChatId(device.id, eventsMatch[1]!);
        await requireChatAccess(dependencies.chats, device, chatId, "read", "stream");
        dependencies.streams.openEvents(
          device.id,
          eventsMatch[1]!,
          streamAfter(request, query),
          response,
          { snapshotReasons: device.capabilities.has("stream:snapshot-reasons") },
        );
        return;
      }
      const streamApprovalMatch = /^\/streams\/([A-Za-z0-9._:-]{1,128})\/approval$/u.exec(path);
      if (streamApprovalMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "streamApproval";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.streams || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const chatId = dependencies.streams.streamChatId(device.id, streamApprovalMatch[1]!);
        await requireChatAccess(dependencies.chats, device, chatId, "read", "stream");
        const pending = dependencies.streams.pendingApproval(device.id, streamApprovalMatch[1]!, {
          scheduleCard: holdsScheduleCards(device),
          card: holdsApprovalCards(device),
          plainWords: holdsApprovalPlainWords(device),
        });
        const requiredCapability = pending
          ? dependencies.streams.approvalRequiredCapability(device.id, pending.approvalId)
          : undefined;
        const approval =
          pending && requiredCapability && !device.capabilities.has(requiredCapability)
            ? { ...pending, canAllow: false }
            : pending;
        writeJson(response, 200, { approval });
        return;
      }
      const streamQuestionMatch = /^\/streams\/([A-Za-z0-9._:-]{1,128})\/question$/u.exec(path);
      if (streamQuestionMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "streamQuestion";
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (
          !dependencies.streams?.pendingQuestion ||
          dependencies.streams.supportsQuestionPrompts?.() !== true ||
          !dependencies.chats
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        const chatId = dependencies.streams.streamChatId(device.id, streamQuestionMatch[1]!);
        await requireChatAccess(dependencies.chats, device, chatId, "read", "stream");
        writeJson(response, 200, {
          question: dependencies.streams.pendingQuestion(device.id, streamQuestionMatch[1]!),
        });
        return;
      }
      const cancelMatch = /^\/streams\/([A-Za-z0-9._:-]{1,128})\/cancel$/u.exec(path);
      if (cancelMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "streamCancel";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        if (!dependencies.streams || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        const chatId = dependencies.streams.streamChatId(device.id, cancelMatch[1]!);
        writeJson(
          response,
          202,
          await runChatMutation(dependencies.chats, device, chatId, "stream", () =>
            dependencies.streams!.cancel(device.id, cancelMatch[1]!, key),
          ),
        );
        return;
      }
      const streamInputsMatch = /^\/streams\/([A-Za-z0-9._:-]{1,128})\/inputs$/u.exec(path);
      if (streamInputsMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "streamInputs";
        const device = await authenticate(request, dependencies.devices, "chat:write");
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const body = await readJsonBody(request);
        if (
          !dependencies.streams?.submitInput ||
          dependencies.streams.supportsRunInput?.() !== true ||
          !dependencies.chats
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        writeJson(
          response,
          200,
          await dependencies.streams.submitInput(
            device.id,
            streamInputsMatch[1]!,
            body,
            key,
            (chatId, action) =>
              runChatMutation(dependencies.chats!, device, chatId, "stream", action),
          ),
        );
        return;
      }
      const questionMatch = /^\/questions\/([A-Za-z0-9._:-]{1,128})\/respond$/u.exec(path);
      if (questionMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "questionRespond";
        const body = await readJsonBody(request);
        let input;
        try {
          input = parseAidenRemoteQuestionRespondRequest(body);
        } catch {
          throw new AidenRemoteServiceError(
            "invalid_request",
            "The question response is invalid.",
            400,
          );
        }
        const device = await authenticate(request, dependencies.devices, "questions:respond");
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        if (
          !dependencies.streams?.respondQuestion ||
          dependencies.streams.supportsQuestionPrompts?.() !== true ||
          !dependencies.chats
        ) {
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        }
        writeJson(
          response,
          200,
          await dependencies.streams.respondQuestion(
            device.id,
            questionMatch[1]!,
            input,
            key,
            (chatId, action) =>
              runChatMutation(dependencies.chats!, device, chatId, "question", action),
          ),
        );
        return;
      }
      const approvalMatch = /^\/approvals\/([A-Za-z0-9._:-]{1,128})\/respond$/u.exec(path);
      if (approvalMatch && request.method === "POST") {
        requireNoQuery(query);
        route = "approvalRespond";
        const body = await readJsonBody(request);
        const { decision, scope } = approvalDecision(body);
        const device = await authenticate(request, dependencies.devices, "approval:respond");
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        // A durable Bot's tool approval: the same route, answered on the Bot's
        // approval bridge, by a device that may use Bots.
        if (dependencies.botSessions?.ownsApproval(approvalMatch[1]!)) {
          requireDeviceCapabilities(device, ["bot:read", "bot:write"]);
          if (scope === "always" && !holdsBotAllowed(device, dependencies))
            throw new AidenRemoteServiceError(
              "invalid_request",
              "This Bot approval cannot be remembered by this device.",
              400,
            );
          writeJson(
            response,
            200,
            await dependencies.botSessions.respondApproval(
              device.id,
              approvalMatch[1]!,
              decision,
              key,
              scope,
              { allowed: holdsBotAllowed(device, dependencies) },
            ),
          );
          return;
        }
        if (!dependencies.streams || !dependencies.chats)
          throw new AidenRemoteServiceError("not_found", "This endpoint is unavailable.", 404);
        writeJson(
          response,
          200,
          await dependencies.streams.respondApproval(
            device.id,
            approvalMatch[1]!,
            decision,
            key,
            (chatId, action) =>
              runChatMutation(dependencies.chats!, device, chatId, "approval", async () => {
                const requiredCapability = dependencies.streams!.approvalRequiredCapability(
                  device.id,
                  approvalMatch[1]!,
                );
                if (decision === "allow" && requiredCapability) {
                  requireDeviceCapabilities(device, [requiredCapability]);
                }
                return action();
              }),
            scope,
            { card: holdsApprovalCards(device) },
          ),
        );
        return;
      }
      if (path === "/host/events" && request.method === "GET") {
        route = "hostEvents";
        const cursor = hostFeedCursor(request, query);
        const device = await authenticate(request, dependencies.devices, "host:events");
        if (!dependencies.hostFeed) throw hostRunsUnavailable();
        await dependencies.hostFeed.open(
          {
            id: device.id,
            capabilities: device.capabilities,
            botHandoffs: holdsBotHandoffs(device, dependencies),
          },
          cursor,
          response,
          admitDevice(device.id),
        );
        return;
      }
      if (path === "/inbox/events" && request.method === "GET") {
        requireNoQuery(query);
        route = "inboxEvents";
        const device = await authenticate(request, dependencies.devices, "inbox:events");
        deviceIdSuffix = device.id.slice(-8);
        if (isDesktopDevice(device)) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Inbox hint streams are for paired phones.",
            403,
          );
        }
        if (!dependencies.inboxHints) {
          throw new AidenRemoteServiceError(
            "not_found",
            "Inbox hints are unavailable on this Aiden installation.",
            404,
          );
        }
        dependencies.inboxHints.open(
          { id: device.id, capabilities: device.capabilities },
          response,
          admitDevice(device.id),
        );
        return;
      }
      const chatMessagesMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/messages$/u.exec(path);
      if (chatMessagesMatch && request.method === "GET") {
        route = "chatMessages";
        const input = chatMessagesQuery(query);
        const device = await authenticate(request, dependencies.devices, "chat:read");
        if (!dependencies.chats?.messagesWindow) throw hostRunsUnavailable();
        await requireChatAccess(dependencies.chats, device, chatMessagesMatch[1]!, "read");
        if (dependencies.chats.messagesWindowConditional) {
          const result = await dependencies.chats.messagesWindowConditional(
            chatMessagesMatch[1]!,
            input,
            {
              ifNoneMatch: request.headers["if-none-match"],
              appControls: device.capabilities.has("app-controls:read"),
              appProposals: device.capabilities.has("app-proposals:read"),
            },
          );
          if (result.notModified) {
            writeNotModified(response, result.etag);
            return;
          }
          writeJson(response, 200, withAppPanelFallback(device, result.value), result.etag);
          return;
        }
        writeJson(
          response,
          200,
          withAppPanelFallback(
            device,
            await dependencies.chats.messagesWindow(chatMessagesMatch[1]!, input),
          ),
        );
        return;
      }
      const currentRunPromptMatch =
        /^\/chats\/([A-Za-z0-9._:-]{1,128})\/runs\/current\/prompt$/u.exec(path);
      if (currentRunPromptMatch && request.method === "GET") {
        requireNoQuery(query);
        route = "chatCurrentRunPrompt";
        const device = await authenticate(request, dependencies.devices, "runs:prompt-snapshot");
        deviceIdSuffix = device.id.slice(-8);
        if (isDesktopDevice(device)) {
          throw new AidenRemoteServiceError(
            "capability_denied",
            "Run prompt snapshots are for paired phones.",
            403,
          );
        }
        requirePhoneRunGrant(device, "runs:observe");
        requirePhoneRunGrant(device, "chat:read");
        if (!dependencies.hostRuns?.currentPendingPrompt || !dependencies.chats)
          throw hostRunsUnavailable();
        await requireChatAccess(
          dependencies.chats,
          device,
          currentRunPromptMatch[1]!,
          "read",
          "stream",
        );
        writeJson(
          response,
          200,
          dependencies.hostRuns.currentPendingPrompt(currentRunPromptMatch[1]!, device),
        );
        return;
      }
      const currentRunMatch = /^\/chats\/([A-Za-z0-9._:-]{1,128})\/runs\/current\/events$/u.exec(
        path,
      );
      if (currentRunMatch && request.method === "GET") {
        route = "chatCurrentRunEvents";
        const after = streamAfter(request, query);
        const device = await authenticate(request, dependencies.devices, "runs:observe");
        requirePhoneRunGrant(device, "chat:read");
        if (!dependencies.hostRuns || !dependencies.chats) throw hostRunsUnavailable();
        if (after !== 0) {
          // A cursor names a run; resume it through /runs/{runId}/events.
          throw new AidenRemoteServiceError(
            "invalid_request",
            "Resume a run through its run ID.",
            400,
          );
        }
        await requireChatAccess(dependencies.chats, device, currentRunMatch[1]!, "read", "stream");
        const runId = dependencies.hostRuns.currentRunId(currentRunMatch[1]!);
        dependencies.hostRuns.openRunEvents(
          device,
          runId,
          0,
          response,
          admitDevice(device.id),
          request.headers["aiden-run-checkpoint"] === "1",
        );
        return;
      }
      const runEventsMatch = /^\/runs\/([A-Za-z0-9._:-]{1,128})\/events$/u.exec(path);
      if (runEventsMatch && request.method === "GET") {
        route = "runEvents";
        const after = streamAfter(request, query);
        const device = await authenticate(request, dependencies.devices, "runs:observe");
        requirePhoneRunGrant(device, "chat:read");
        if (!dependencies.hostRuns || !dependencies.chats) throw hostRunsUnavailable();
        const chatId = dependencies.hostRuns.chatIdForRun(runEventsMatch[1]!);
        await requireChatAccess(dependencies.chats, device, chatId, "read", "stream");
        dependencies.hostRuns.openRunEvents(
          device,
          runEventsMatch[1]!,
          after,
          response,
          admitDevice(device.id),
          request.headers["aiden-run-checkpoint"] === "1",
        );
        return;
      }
      const runControlMatch =
        /^\/runs\/([A-Za-z0-9._:-]{1,128})\/(cancel|inputs|approvals\/([A-Za-z0-9._:-]{1,128})\/respond|questions\/([A-Za-z0-9._:-]{1,128})\/respond)$/u.exec(
          path,
        );
      if (runControlMatch && request.method === "POST") {
        requireNoQuery(query);
        const runId = runControlMatch[1]!;
        const action = runControlMatch[2]!;
        route =
          action === "cancel"
            ? "runCancel"
            : action === "inputs"
              ? "runInputs"
              : runControlMatch[3] !== undefined
                ? "runApprovalRespond"
                : "runQuestionRespond";
        const body = await readJsonBody(request);
        const device = await authenticate(request, dependencies.devices, "runs:control");
        requirePhoneRunGrant(
          device,
          route === "runApprovalRespond"
            ? "approval:respond"
            : route === "runQuestionRespond"
              ? "questions:respond"
              : "chat:write",
        );
        const key = requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/u);
        const hostRuns = dependencies.hostRuns;
        const chats = dependencies.chats;
        if (!hostRuns || !chats) throw hostRunsUnavailable();
        // Chat-level write access is still required, so a Bot chat's run
        // needs bot:write and the device's own Bot audience.
        const access =
          (resource: BotChatResource) =>
          async <T>(chatId: string, effect: () => Promise<T>): Promise<T> => {
            await requireChatAccess(chats, device, chatId, "write", resource);
            return effect();
          };
        if (route === "runCancel") {
          requireEmptyObject(body);
          writeJson(response, 202, await hostRuns.cancel(device.id, runId, key, access("stream")));
        } else if (route === "runInputs") {
          writeJson(
            response,
            200,
            await hostRuns.submitInput(device.id, runId, body, key, (chatId, effect) =>
              runChatMutation(chats, device, chatId, "stream", effect),
            ),
          );
        } else if (route === "runApprovalRespond") {
          writeJson(
            response,
            200,
            await hostRuns.respondApproval(
              device.id,
              runId,
              runControlMatch[3]!,
              body,
              key,
              access("approval"),
              { phoneScoped: !isDesktopDevice(device), capabilities: device.capabilities },
            ),
          );
        } else {
          writeJson(
            response,
            200,
            await hostRuns.respondQuestion(
              device.id,
              runId,
              runControlMatch[4]!,
              body,
              key,
              access("question"),
            ),
          );
        }
        return;
      }
      if (path === "/simulators" || path.startsWith("/simulators/")) {
        const relay = dependencies.simulators;
        route = path.startsWith(`${AIDEN_REMOTE_SIMULATOR_HUB_PREFIX}/`)
          ? "simulatorHub"
          : "simulators";
        const device = await authenticate(
          request,
          dependencies.devices,
          SIMULATOR_ROUTE_CAPABILITIES,
        );
        if (!relay) throw simulatorsUnavailable();
        // `GET /simulators?chatId=` also names the chat's simulators; the device must be able to read that chat.
        const chatId =
          request.method === "GET" && path === "/simulators"
            ? simulatorListChatId(query)
            : undefined;
        if (chatId !== undefined) {
          if (!device.capabilities.has("chat:read")) {
            throw new AidenRemoteServiceError(
              "capability_denied",
              "This device does not have access to that Aiden capability.",
              403,
            );
          }
          if (!dependencies.chats) {
            throw new AidenRemoteServiceError(
              "not_found",
              "This Aiden chat no longer exists.",
              404,
            );
          }
          await requireChatAccess(dependencies.chats, device, chatId, "read");
        }
        await relay.handle({
          request,
          response,
          path,
          query: chatId === undefined ? query : "",
          deviceId: device.id,
          audience: simulatorAudience(device),
          ...(chatId === undefined ? {} : { chatId }),
          readJson: (maximumBytes) => readJsonBody(request, maximumBytes),
          writeJson: (status, value) => writeJson(response, status, value),
        });
        return;
      }
      throw new AidenRemoteServiceError(
        "not_found",
        "This Aiden Remote endpoint does not exist.",
        404,
      );
    })()
      .finally(() => releaseDeviceAuthorization?.())
      .then(() => {
        logRequest(response.statusCode);
      })
      .catch((error: unknown) => {
        const safe = asAidenRemoteServiceError(
          error instanceof BotConnectorWatchError
            ? new AidenRemoteServiceError(
                error.code === "unavailable" ? "capability_denied" : error.code,
                error.message,
                error.code === "invalid_request" ? 400 : 403,
              )
            : error,
        );
        if (!response.headersSent) writeError(response, id, safe);
        else response.destroy();
        logRequest(safe.status, { errorCode: safe.code });
      });
  };
}

/**
 * WebSocket upgrades are accepted only for the simulator hub relay. The
 * same Origin, URL, protocol-version, credential and capability checks as
 * HTTP apply; refusals are a bare status line.
 */
export function createAidenRemoteUpgradeHandler(
  dependencies: Pick<
    AidenRemoteRouterDependencies,
    "devices" | "simulators" | "acceptStrippedBasePath" | "log" | "now"
  >,
): (request: IncomingMessage, socket: Duplex, head: Buffer) => void {
  return (request, socket, head) => {
    const id = requestId();
    const startedAt = dependencies.now();
    let deviceIdSuffix: string | undefined;
    socket.on("error", () => socket.destroy());
    void (async () => {
      if (request.headers.origin !== undefined) {
        throw new AidenRemoteServiceError(
          "invalid_request",
          "Browser-origin requests are not accepted by Aiden Remote.",
          403,
        );
      }
      const { path, query } = requestTarget(request, dependencies.acceptStrippedBasePath === true);
      if (request.method !== "GET" || !path.startsWith(`${AIDEN_REMOTE_SIMULATOR_HUB_PREFIX}/`)) {
        throw new AidenRemoteServiceError(
          "not_found",
          "This Aiden Remote endpoint does not exist.",
          404,
        );
      }
      const device = await authenticateCredential(
        request,
        dependencies.devices,
        SIMULATOR_ROUTE_CAPABILITIES,
      );
      deviceIdSuffix = device.id.slice(-8);
      // Cross the revocation fence; a long-lived socket must not delay revocation,
      // which closes it through `revokeDevice` instead.
      dependencies.devices.acquireDeviceAuthorization(device.id, false)();
      const relay = dependencies.simulators;
      const audience = simulatorAudience(device);
      if (!relay?.host(audience)) throw simulatorsUnavailable();
      relay.upgrade({ request, socket, head, path, query, deviceId: device.id, audience });
    })()
      .then(() => {
        dependencies.log({
          requestId: id,
          route: "simulatorHub",
          method: request.method,
          status: 101,
          latencyMs: Math.max(0, dependencies.now() - startedAt),
          ...(deviceIdSuffix ? { deviceIdSuffix } : {}),
        });
      })
      .catch((error: unknown) => {
        const safe = asAidenRemoteServiceError(
          error instanceof BotConnectorWatchError
            ? new AidenRemoteServiceError(
                error.code === "unavailable" ? "capability_denied" : error.code,
                error.message,
                error.code === "invalid_request" ? 400 : 403,
              )
            : error,
        );
        refuseUpgrade(socket, safe.status, safe.status === 404 ? "Not Found" : "Refused");
        dependencies.log({
          requestId: id,
          route: "simulatorHub",
          method: request.method,
          status: safe.status,
          latencyMs: Math.max(0, dependencies.now() - startedAt),
          ...(deviceIdSuffix ? { deviceIdSuffix } : {}),
          errorCode: safe.code,
        });
      });
  };
}
