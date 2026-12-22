import type {
  AidenRemoteChatProjection,
  AidenRemoteChatSummaryPage,
  AidenRemoteChatForkResult,
  AidenRemoteChatForkSummaryProjection,
} from "../aiden-remote-chats.js";
import { isRecord } from "../../shared/guards.js";
import { parseAidenRemoteApprovalSchedule } from "../aiden-remote-approval-schedule.js";
import type { AidenRemoteApprovalSchedule } from "../aiden-remote-approval-schedule.js";
import { parseGenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import type { GenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import {
  parseAidenRemoteLiveVoiceStatus,
  parseAidenRemoteLiveVoiceEvent,
  parseAidenRemoteLiveVoiceStartResponse,
} from "../aiden-remote-live-voice-protocol.js";
import type {
  AidenRemoteLiveVoiceStatus,
  AidenRemoteLiveVoiceStartResponse,
  AidenRemoteLiveVoiceEvent,
} from "../aiden-remote-live-voice-protocol.js";
import type { GenerationThinkingLevel } from "../../../renderer/shared/generation-thinking.js";
import { MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS } from "../../../renderer/shared/chat-copy-contract.js";
import {
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_LEGACY_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE,
  AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE,
  hasOwn,
  assertExactKeys,
  dateTimeValue,
  boundedText,
  parseCapabilityList,
  assertBase64Url32,
  enumMember,
  AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
  AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
  assertBoundedString,
  parseAidenRemoteEmptyRequest,
  AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  requestResponseRecord,
  AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  requiredInteger,
  AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  requiredString,
  parseStrictRfc3339,
  AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION,
  parseAidenRemoteServerHost,
  AIDEN_REMOTE_MAX_SERVER_FEATURES,
  AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH,
  AIDEN_REMOTE_CHAT_SUMMARY_FEATURE,
  AIDEN_REMOTE_CHAT_RUN_INPUT_FEATURE,
  AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE,
  AIDEN_REMOTE_CHAT_SKILLS_FEATURE,
  AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE,
  AIDEN_REMOTE_CHAT_READ_STATE_FEATURE,
  AIDEN_REMOTE_SPEECH_REQUEST_GZIP_FEATURE,
  AIDEN_REMOTE_PROGRESS_FEATURES,
  parseAidenRemotePendingQuestion,
  parseAidenRemoteQuestionRespondRequest,
  parseAidenRemoteQuestionRespondResponse,
  parseAidenRemoteSkillCatalog,
  AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION,
  AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION,
  AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION,
  AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION,
  AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION,
  AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION,
  AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION,
  AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION,
  AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION,
  AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION,
  AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION,
  AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION,
  AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CONTRACT_REVISION,
  AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION,
  AIDEN_REMOTE_APP_PROPOSALS_CONTRACT_REVISION,
  AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION,
  AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION,
  AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION,
  AIDEN_REMOTE_BOT_ALLOWED_CONTRACT_REVISION,
  AIDEN_REMOTE_BOT_PLANS_CONTRACT_REVISION,
  AIDEN_REMOTE_BOT_ACCESS_REQUESTS_CONTRACT_REVISION,
  assertNoForbiddenWireKeys,
  AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES,
  AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES,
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
  AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES,
  AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES,
  PATH_LIKE,
  REMOTE_SAFE_ID,
  AIDEN_REMOTE_ERROR_CODES,
  characterLength,
  ERROR_DETAIL_DECISIONS,
  ERROR_DETAIL_OUTCOMES,
  AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS,
  REPOSITORY_CANONICAL_KEY,
  AIDEN_REMOTE_CHAT_FORK_FEATURE,
  AIDEN_REMOTE_CHAT_FORK_SUMMARY_FEATURE,
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_HOST_PLATFORMS,
  parseHostEnvelope,
  AIDEN_REMOTE_RUN_STATES,
  boundedRevision,
  AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
  AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
  parseAidenRemoteKeepAwakeStatus,
  requiredBooleanValue,
  AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
  AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
} from "./core.js";
import type {
  AidenRemoteCapability,
  AidenRemoteServerHost,
  AidenRemotePendingQuestion,
  AidenRemoteQuestionRespondRequest,
  AidenRemoteQuestionRespondResponse,
  AidenRemoteSkillCatalog,
  AidenRemoteErrorEnvelope,
  AidenRemoteHostHealth,
  AidenRemoteEventType,
  AidenRemoteKeepAwakeStatus,
  AidenRemoteKeepAwakeUpdate,
} from "./core.js";
import {
  assertAidenRemoteEndpoint,
  parseAidenRemoteDeviceCapabilitiesUpdateRequest,
} from "./pairing.js";
import type {
  AidenRemoteDeviceCapabilitiesUpdateRequest,
  AidenRemoteDeviceCapabilitiesUpdateResponse,
} from "./pairing.js";
import { parseAidenRemoteBotApproval } from "./approvals.js";
import type { AidenRemoteBotApproval } from "./approvals.js";
import {
  parseAidenRemoteChatProjection,
  requiredFixtureRecord,
  parseAidenRemoteAgentDiscardWorktreeRequest,
  parseAidenRemoteSpendingStatus,
  parseAidenRemoteBackgroundJobs,
  parseAidenRemoteChatNewWorktreeRequest,
  parseAidenRemoteChatNewWorktreeResponse,
  parseChatForkSummaryProjection,
  parseMobileSimulatorListing,
  MOBILE_SIMULATOR_HUB_ROUTE_PREFIX,
  MOBILE_SIMULATOR_INPUT_TAGS,
  parseAidenRemoteWorkspaceArtifactList,
} from "./workspaces.js";
import type {
  AidenRemoteMobileSimulatorCapability,
  AidenRemoteMobileSimulatorInputVector,
  AidenRemoteAgentDiscardWorktreeRequest,
  AidenRemoteSpendingStatus,
  AidenRemoteBackgroundJobs,
  AidenRemoteChatNewWorktreeRequest,
  AidenRemoteChatNewWorktreeResponse,
  AidenRemoteWorkspaceArtifactList,
} from "./workspaces.js";
import {
  parseAidenRemoteBotSummary,
  parseAidenRemoteBotSessionEntry,
  parseAidenRemoteBotAllowedList,
  parseAidenRemoteBotAccessRequest,
  parseAidenRemoteBotSessionEvent,
  parseAidenRemoteBotPlan,
  parseAidenRemoteBotSession,
  parseAidenRemoteBotPlanRespondRequest,
  parseAidenRemoteBotPlanRespondReceipt,
  parseAidenRemoteBotAccessAnswerRequest,
  parseAidenRemoteBotAccessAnswerReceipt,
  parseAidenRemoteBotIssue,
  parseAidenRemoteBotHandoff,
  parseAidenRemoteBotDetail,
  parseAidenRemoteBotHandoffAnswerRequest,
  parseAidenRemoteBotHandoffAnswerReceipt,
  parseAidenRemoteBotHandoffOpenOnMacReceipt,
  parseAidenRemoteBotSessionStateView,
  parseAidenRemoteBotRoutineNotificationList,
  parseAidenRemoteBotIssueActRequest,
  parseAidenRemoteBotIssueActReceipt,
  parseAidenRemoteBotMessageRequest,
  parseAidenRemoteBotMessageReceipt,
  parseAidenRemoteBotIdentityPatchRequest,
  assertNoPrivateBotWireFields,
  parseAidenRemoteBotList,
  parseBotAvatarView,
  parseAidenRemoteBotCreateRequest,
  parseBotConversationItem,
  parseAidenRemoteBotConversationPage,
  parseAidenRemoteBotConversationQuery,
  parseAidenRemoteBotChatCreateRequest,
  parseAidenRemoteBotCapabilityCatalog,
  parseAidenRemoteBotAccessView,
  parseAidenRemoteBotAccessUpdateRequest,
  parseAidenRemoteBotQuestionAnswerRequest,
  parseAidenRemoteBotQuestionAnswerReceipt,
  parseAidenRemoteBotRoutineList,
  parseAidenRemoteBotRoutineCreateRequest,
  parseAidenRemoteBotRoutine,
  parseAidenRemoteBotRoutineUpdateRequest,
  parseAidenRemoteBotConnectionRequest,
  parseAidenRemoteBotConnectionRequestReceipt,
  parseAidenRemoteBotPresetList,
  parseAidenRemoteBotPresetCreateRequest,
  parseAidenRemoteBotPresetCreateResult,
  parseAidenRemoteBotMemory,
  parseAidenRemoteBotMemoryEditRequest,
  parseAidenRemoteBotMemoryEditResponse,
  AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS,
  parseAidenRemoteBotRoutineProposalRespondRequest,
  parseAidenRemoteBotRoutineProposalRespondResult,
  parseAidenRemoteBotRoutineSuggestionList,
  parseAidenRemoteBotAvatarUploadRequest,
  parseBotAvatarAsset,
  botSummaryFieldsEqual,
  botAccessViewsEqual,
  assertAvailableBotChatModel,
  validateBotSelectionAgainstCatalog,
  assertBotAccessRequestMatchesView,
  parseAidenRemoteBotMessagingSettings,
  parseAidenRemoteBotSpendingList,
} from "./bots.js";
import type {
  AidenRemoteBotCreateRequest,
  AidenRemoteBotDetail,
  AidenRemoteBotIdentityPatchRequest,
  AidenRemoteBotChatCreateRequest,
  AidenRemoteBotAccessUpdateRequest,
  AidenRemoteBotAccessView,
  AidenRemoteBotAvatarUploadRequest,
  AidenRemoteBotAvatarAsset,
  AidenRemoteBotSummary,
  AidenRemoteBotRoutineNotification,
  AidenRemoteBotList,
  AidenRemoteBotAvatarView,
  AidenRemoteBotConversationItem,
  AidenRemoteBotConversationPage,
  AidenRemoteBotConversationQuery,
  AidenRemoteBotCapabilityCatalog,
  AidenRemoteBotSession,
  AidenRemoteBotSessionEvent,
  AidenRemoteBotMessageRequest,
  AidenRemoteBotMessageReceipt,
  AidenRemoteBotSessionStateView,
  AidenRemoteBotQuestionAnswerRequest,
  AidenRemoteBotQuestionAnswerReceipt,
  AidenRemoteBotRoutineList,
  AidenRemoteBotRoutineCreateRequest,
  AidenRemoteBotRoutine,
  AidenRemoteBotRoutineUpdateRequest,
  AidenRemoteBotConnectionRequest,
  AidenRemoteBotConnectionRequestReceipt,
  AidenRemoteBotPresetList,
  AidenRemoteBotPresetCreateRequest,
  AidenRemoteBotPresetCreateResult,
  AidenRemoteBotMemory,
  AidenRemoteBotMemoryEditRequest,
  AidenRemoteBotMemoryEditResponse,
  AidenRemoteBotRoutineProposalRespondRequest,
  AidenRemoteBotRoutineProposalRespondResult,
  AidenRemoteBotRoutineSuggestionList,
  AidenRemoteBotRoutineNotificationList,
  AidenRemoteBotAllowedList,
  AidenRemoteBotAccessRequest,
  AidenRemoteBotPlan,
  AidenRemoteBotPlanRespondRequest,
  AidenRemoteBotPlanRespondReceipt,
  AidenRemoteBotAccessAnswerRequest,
  AidenRemoteBotAccessAnswerReceipt,
  AidenRemoteBotIssue,
  AidenRemoteBotHandoffCapability,
  AidenRemoteBotHandoff,
  AidenRemoteBotHandoffAnswerRequest,
  AidenRemoteBotHandoffAnswerReceipt,
  AidenRemoteBotHandoffOpenOnMacReceipt,
  AidenRemoteBotSessionEntry,
  AidenRemoteBotIssueCapability,
  AidenRemoteBotIssueActRequest,
  AidenRemoteBotIssueActReceipt,
  AidenRemoteBotCustomSelection,
  AidenRemoteBotSpendingList,
} from "./bots.js";
import {
  parseAidenRemoteChatSummaryPage,
  parseAidenRemoteChatTaskProgress,
  parseAidenRemoteChatAgentRoster,
  parseAidenRemoteAgentSlider,
  parseAidenRemoteAgentSteerRequest,
  parseAidenRemoteAgentQuestionAnswerRequest,
  parseAidenRemoteChatForkResult,
  AIDEN_REMOTE_ATTACHMENT_NAME_HEADER,
  AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES,
  encodeAidenRemoteAttachmentName,
  AIDEN_REMOTE_ATTENTION_SUMMARY_MAX,
  AIDEN_REMOTE_MESSAGES_WINDOW_METADATA_KEYS,
  AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT,
  parseAidenRemoteCurrentRunPromptProjection,
} from "./chats.js";
import type {
  AidenRemoteChatAgentRoster,
  AidenRemoteChatTaskProgress,
  AidenRemoteAgentSlider,
  AidenRemoteAgentSteerRequest,
  AidenRemoteAgentQuestionAnswerRequest,
  AidenRemoteCurrentRunPromptProjection,
} from "./chats.js";
import {
  parseAidenRemotePhoneStreamApproval,
  parseRunEventSequence,
  parseAidenRemoteStreamEvent,
  assertOrderedAidenRemoteEvents,
  parseAidenRemoteStreamInputRequest,
  parseAidenRemoteStreamInputResult,
} from "./streams.js";
import type {
  AidenRemoteStreamInputRequest,
  AidenRemoteStreamInputResult,
  AidenRemoteStreamEvent,
} from "./streams.js";

/** Host feed replay retention; a gap beyond either bound produces a fresh snapshot. */
export const AIDEN_REMOTE_HOST_FEED_MAX_EVENTS = 1_000;

export const AIDEN_REMOTE_HOST_FEED_MAX_BYTES = 8 * 1_048_576;

/**
 * Item budget of one host-feed `snapshot` frame. A larger host projection is
 * split into `partial` frames so every frame stays well inside the 1 MiB SSE
 * frame limit.
 */
export const AIDEN_REMOTE_HOST_FEED_SNAPSHOT_CHUNK_BYTES = 256 * 1_024;

/** Event types on `GET /host/events`. */
export const AIDEN_REMOTE_HOST_FEED_EVENT_TYPES = [
  "snapshot",
  "chat.upsert",
  "chat.remove",
  "workspace.upsert",
  "workspace.remove",
  "bot.upsert",
  "bot.remove",
  "run.state",
] as const;

export type AidenRemoteHostFeedEventType = (typeof AIDEN_REMOTE_HOST_FEED_EVENT_TYPES)[number];

export interface AidenRemoteBotCreateFixture {
  request: AidenRemoteBotCreateRequest;
  response: AidenRemoteBotDetail;
}

export interface AidenRemoteBotIdentityFixture {
  request: AidenRemoteBotIdentityPatchRequest;
  response: AidenRemoteBotDetail;
}

export interface AidenRemoteBotChatCreateFixture {
  request: AidenRemoteBotChatCreateRequest;
  response: AidenRemoteChatProjection;
}

export interface AidenRemoteBotPolicyUpdateFixture {
  request: AidenRemoteBotAccessUpdateRequest;
  response: AidenRemoteBotAccessView;
}

export interface AidenRemoteBotAvatarUploadFixture {
  request: AidenRemoteBotAvatarUploadRequest;
  response: AidenRemoteBotAvatarAsset;
}

/** Revision 16: one child stop and the refreshed current-turn roster it returns. */
export interface AidenRemoteChatAgentInterruptFixture {
  agentId: string;
  response: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteDeviceCapabilitiesUpdateFixture {
  request: AidenRemoteDeviceCapabilitiesUpdateRequest;
  response: AidenRemoteDeviceCapabilitiesUpdateResponse;
}

export interface AidenRemoteLegacyNonNegotiatingFixture {
  pairingExchange: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    deviceId: string;
    credential: string;
    capabilities: (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][];
    displayName?: string;
    endpoint: string;
    serverSpkiSha256: string;
  };
  server: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    name: string;
    appVersion: string;
    capabilities: (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][];
    connectionMode: "lan" | "tailscale" | "both";
    minimumClientVersion?: string;
    serverTime: string;
  };
}

export interface AidenRemoteContractFixture {
  contractRevision: number;
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  generated: false;
  notice: string;
  capabilities: AidenRemoteCapability[];
  health: { ok: true; protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION };
  pairingBootstrap: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    endpoint: string;
    serverSpkiSha256: string;
    secret: string;
    expiresAt: string;
  };
  pairingExchange: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    deviceId: string;
    credential: string;
    capabilities: AidenRemoteCapability[];
    displayName: string;
    endpoint: string;
    serverSpkiSha256: string;
  };
  server: {
    protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
    instanceId: string;
    name: string;
    appVersion: string;
    capabilities: AidenRemoteCapability[];
    serverCapabilities: AidenRemoteCapability[];
    connectionMode: "lan" | "tailscale" | "both";
    minimumClientVersion?: string;
    features: string[];
    serverTime: string;
    /** Revision 71: what kind of computer answers. */
    host?: AidenRemoteServerHost;
  };
  chatSummaries: AidenRemoteChatSummaryPage;
  workspaces: unknown;
  browser: unknown;
  chat: AidenRemoteChatProjection;
  turnStart: unknown;
  streamStatus: unknown;
  streamApproval: unknown;
  streamInput: {
    request: AidenRemoteStreamInputRequest;
    response: AidenRemoteStreamInputResult;
  };
  question: {
    pending: AidenRemotePendingQuestion;
    respondRequest: AidenRemoteQuestionRespondRequest;
    respondResponse: AidenRemoteQuestionRespondResponse;
  };
  chatSkills: AidenRemoteSkillCatalog;
  events: AidenRemoteStreamEvent[];
  fileIndex: unknown;
  fileDocument: unknown;
  git: unknown;
  scheduledTask: unknown;
  scheduleSettings: unknown;
  scheduleRunAccepted: unknown;
  scheduleRun: unknown;
  scheduleRunNotification: unknown;
  speechStatus: unknown;
  speechTranscription: unknown;
  botSummary: AidenRemoteBotSummary;
  botMessagingDetail?: AidenRemoteBotDetail;
  botMessagingPatch?: AidenRemoteBotIdentityPatchRequest;
  botMessagingSettings?: { enabled: boolean };
  botMessageNotification?: AidenRemoteBotRoutineNotification;
  botList: AidenRemoteBotList;
  botDetail: AidenRemoteBotDetail;
  botAvatar: AidenRemoteBotAvatarView;
  botCreate: AidenRemoteBotCreateFixture;
  botIdentity: AidenRemoteBotIdentityFixture;
  botConversation: AidenRemoteBotConversationItem;
  botConversations: AidenRemoteBotConversationPage;
  botConversationQuery: AidenRemoteBotConversationQuery;
  botChatCreate: AidenRemoteBotChatCreateFixture;
  botCapabilityCatalog: AidenRemoteBotCapabilityCatalog;
  botPolicy: AidenRemoteBotAccessView;
  botPolicyUpdate: AidenRemoteBotPolicyUpdateFixture;
  botAvatarUpload: AidenRemoteBotAvatarUploadFixture;
  botAvatarMetadata: AidenRemoteBotAvatarAsset;
  botSession: AidenRemoteBotSession;
  botSessionNeedsModel: AidenRemoteBotSession;
  botSessionEvents: AidenRemoteBotSessionEvent[];
  botSessionSend: { request: AidenRemoteBotMessageRequest; response: AidenRemoteBotMessageReceipt };
  botSessionResume: { request: Record<string, never>; response: AidenRemoteBotSessionStateView };
  botSessionDismiss: { request: Record<string, never>; response: AidenRemoteBotSessionStateView };
  botSessionQuestionAnswer: {
    request: AidenRemoteBotQuestionAnswerRequest;
    response: AidenRemoteBotQuestionAnswerReceipt;
  };
  botRoutines: AidenRemoteBotRoutineList;
  botRoutineCreate: {
    request: AidenRemoteBotRoutineCreateRequest;
    response: AidenRemoteBotRoutine;
  };
  botRoutineUpdate: {
    request: AidenRemoteBotRoutineUpdateRequest;
    response: AidenRemoteBotRoutine;
  };
  botConnectionRequest: {
    request: AidenRemoteBotConnectionRequest;
    response: AidenRemoteBotConnectionRequestReceipt;
  };
  botPresets: AidenRemoteBotPresetList;
  botPresetCreate: {
    request: AidenRemoteBotPresetCreateRequest;
    response: AidenRemoteBotPresetCreateResult;
  };
  /** Revision 27: `GET /bots/{botId}/memory`. */
  botMemory: AidenRemoteBotMemory;
  /** Revision 27: one memory edit and the route's error codes. */
  botMemoryEdit: {
    request: AidenRemoteBotMemoryEditRequest;
    response: AidenRemoteBotMemoryEditResponse;
    errors: Array<{ status: number; code: string }>;
  };
  /** Revision 27: answering a routine proposal. */
  botRoutineProposalRespond: {
    request: AidenRemoteBotRoutineProposalRespondRequest;
    response: AidenRemoteBotRoutineProposalRespondResult;
  };
  botRoutineSuggestions: AidenRemoteBotRoutineSuggestionList;
  botRoutineNotifications: AidenRemoteBotRoutineNotificationList;
  /** Revision 27: a session as a `bot:cards` device sees it. */
  botSessionCards: AidenRemoteBotSession;
  /** Revision 30: activity sessions, frames, Chat activity and the phase table every client draws. */
  botActivity?: AidenRemoteBotActivityFixture;
  /** Revision 33 (`bot-attachments-v1`): a message carrying staged uploads. */
  botAttachments?: AidenRemoteBotAttachmentsFixture;
  /** Revision 37 (`bot:handoffs`): hand-offs and pause, for holders and as legacy devices see them. */
  botHandoffs?: AidenRemoteBotHandoffsFixture;
  botAccessRequests?: AidenRemoteBotAccessRequestsFixture;
  botPlans?: AidenRemoteBotPlansFixture;
  botAllowed?: AidenRemoteBotAllowedFixture;
  /** Revision 42 (`bot:issues`): issue cards, their frames, the act route and the phone notification. */
  botIssues?: AidenRemoteBotIssuesFixture;
  /** Revision 39 (`schedule:cards`): scheduled-task approval cards and the cards every reader rejects. */
  scheduleCards?: AidenRemoteScheduleCardsFixture;
  /** Revision 45 (`bot:images`): a shared image as holders and other devices see it, and its byte route. */
  botImages?: AidenRemoteBotImagesFixture;
  browserRecordings?: AidenRemoteBrowserRecordingsFixture;
  /** Revision 47 (`spending-limits-v1`): spending status, Allow more and the refusals. */
  spending?: AidenRemoteSpendingFixture;
  /** Revision 49 (`chat:jobs`): a chat's jobs, a stop, and an unknown job. */
  backgroundJobs?: AidenRemoteBackgroundJobsFixture;
  /** Revision 50 (`attachments:raw`): one picture sent as its own bytes, and the refusal without the grant. */
  rawUploads?: AidenRemoteRawUploadsFixture;
  /** Revision 53 (`chat:new-worktree`): an empty chat moved into a new worktree, and a chat with messages refused. */
  chatNewWorktree?: AidenRemoteChatNewWorktreeFixture;
  /** Revision 60: a user message Aiden Live sent ("By voice"), and values clients must ignore. */
  voiceInput?: AidenRemoteVoiceInputFixture;
  /** Revision 62: which cancelled steps read as stopped by the person, and which stay issues. */
  stoppedSteps?: AidenRemoteStoppedStepsFixture;
  /** Revision 63: a job stopped after its chat went quiet, beside one the person stopped. */
  backgroundJobsChatSettled?: AidenRemoteBackgroundJobsChatSettledFixture;
  /** Revision 64 (`chat:continue-in-new-chat`): a missing-folder refusal with and without details, and the continue fork. */
  continueInNewChat?: AidenRemoteContinueInNewChatFixture;
  /** Revision 65 (`stream:snapshot-reasons`): reader-local gap snapshot replay, legacy reason-less projection, and provider reset. */
  streamRecovery?: AidenRemoteStreamRecoveryFixture;
  /** Revision 70 (`chat:agent-slider`): a `/models` slider, the turn a stop sends, and the chat it leaves. */
  agentSlider?: AidenRemoteAgentSliderFixture;
  /** Revision 71: Bot recency and memory text, keep-awake, spend by Bot and workspace artifacts. */
  phoneDirection?: AidenRemotePhoneDirectionFixture;
  /** Revision 72 (`live:voice`): Live status both ways, a started call, and the events a call sends. */
  liveVoice?: AidenRemoteLiveVoiceFixture;
  /** Revision 73 (`agents:worktrees`): an agent roster carrying sanitized worktree metadata. */
  agentWorktrees?: AidenRemoteAgentWorktreesFixture;
  /** Revision 73 (`agents:background-v1`): a roster with background execution and a completion notice projection. */
  agentBackground?: AidenRemoteAgentBackgroundFixture;
  /** Revision 73 (`agents:control-v1`): steer & discard-worktree request bodies and resulting roster. */
  agentControl?: AidenRemoteAgentControlFixture;
  /** Revision 73 (`agents:questions-v1`): pending question roster entry and answer request body. */
  agentQuestions?: AidenRemoteAgentQuestionsFixture;
  /** Revision 73 (`agents:acceptance-v1`): verifying milestone and closed-enum acceptance status. */
  agentAcceptance?: AidenRemoteAgentAcceptanceFixture;
  /** Revision 73 (`agents:custom-v1`): sanitized custom agent display slug. */
  agentCustom?: AidenRemoteAgentCustomFixture;
  /** Revision 73 (`agents:usage-v1`): sanitized model label, effort, and numeric usage summary. */
  agentUsage?: AidenRemoteAgentUsageFixture;
  /** Revision 73 (`agents:watchdog-v1`): closed opt-in watchdog status enum. */
  agentWatchdog?: AidenRemoteAgentWatchdogFixture;
  /** Revision 73 (`agents:workflows-v1`): closed workflow lane/stage summary and milestones. */
  agentWorkflows?: AidenRemoteAgentWorkflowsFixture;
  /** Revision 73 (`agents:workflow-resume-v1`): stage_reused milestone and canResumeWorkflow flag. */
  agentWorkflowResume?: AidenRemoteAgentWorkflowResumeFixture;
  /** Revision 74 (`inbox:events`, `runs:prompt-snapshot`): phone invalidation hints and direct prompt snapshots. */
  seamlessSync?: AidenRemoteSeamlessSyncFixture;
  /** Revision 75: host-owned 1-click App Proposal card refs, views, and digest-pinned decisions. */
  appProposals?: Record<string, unknown>;
  taskProgress: AidenRemoteChatTaskProgress;
  agentRoster: AidenRemoteChatAgentRoster;
  agentInterrupt: AidenRemoteChatAgentInterruptFixture;
  deviceCapabilitiesUpdate: AidenRemoteDeviceCapabilitiesUpdateFixture;
  chatProgressEvents: AidenRemoteStreamEvent[];
  legacyNonNegotiating: AidenRemoteLegacyNonNegotiatingFixture;
  error: AidenRemoteErrorEnvelope;
  /** Revision 19: `GET /health?detail=host`. */
  hostHealth?: AidenRemoteHostHealth;
  /** Revision 19: a `GET /host/events` sequence opening with its snapshot. */
  hostFeedEvents?: AidenRemoteHostFeedFixtureEvent[];
  /** Revision 19: one complete run stream, ending with `run.ended`. */
  runEvents?: AidenRemoteHostFeedFixtureEvent[];
  /**
   * Revision 19: one `GET /chats/{chatId}/messages` page. Since revision 23
   * it also carries the chat metadata (`chat-messages-window-metadata-v1`).
   */
  messagesWindow?: {
    chatId: string;
    revision: string;
    messages: unknown[];
    hasOlder: boolean;
    workspaceId?: string;
    botId?: string;
    title?: string;
    providerId?: string;
    modelId?: string;
    createdAt?: string;
    updatedAt?: string;
    titlePending?: true;
  };
  /** Revision 19: a run-control loser's `409 approval_resolved`. */
  runControlError?: AidenRemoteErrorEnvelope;
  /** Revision 20, `pairing-requests-v1`: desktop connection request shapes and match-code vectors. */
  pairingRequests?: AidenRemotePairingRequestsFixture;
  /**
   * Revision 24, `phone-run-control-v1`: a foreign run as a phone holding the
   * phone-scoped run subset sees it (phone approval projection, no details).
   */
  phoneRunEvents?: AidenRemoteHostFeedFixtureEvent[];
  /** Revision 21, `chat-fork-v1` and `chat-fork-summary-v1`: fork requests, responses and a summary cancel. */
  chatFork?: AidenRemoteChatForkFixture;
  /** Revision 26, `mobile-simulators-v1`: listing shapes, input vectors and an MJPEG sample for phones. */
  mobileSimulators?: AidenRemoteMobileSimulatorsFixture;
}

export interface AidenRemoteMobileSimulatorsFixture {
  feature: typeof AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE;
  capability: AidenRemoteMobileSimulatorCapability;
  listing: Record<string, unknown>;
  sharingOff: Record<string, unknown>;
  openResponse: { device: Record<string, unknown> };
  shutdownResponse: { ok: true };
  hubRoutes: { mjpeg: string; config: string; input: string };
  inputMessages: AidenRemoteMobileSimulatorInputVector[];
  screenConfigs: Array<{
    tag: number;
    payload: Record<string, unknown>;
    screen: Record<string, unknown> | null;
  }>;
  mjpeg: {
    contentType: string;
    streamBase64: string;
    framesBase64: string[];
    unlengthedStreamBase64: string;
    unlengthedFramesBase64: string[];
  };
  refusal: AidenRemoteErrorEnvelope;
}

export interface AidenRemoteChatForkFixtureExchange {
  request: { messageId: string; position: "after" | "before"; summary?: { focus?: string } };
  response: AidenRemoteChatForkResult;
}

export interface AidenRemoteChatForkFixture {
  features: string[];
  /** A fork after a reply that asks for a summary. */
  fork: AidenRemoteChatForkFixtureExchange;
  /** A fork before a prompt, whose response returns the prompt to edit. */
  editFork: AidenRemoteChatForkFixtureExchange;
  /** Settled summaries a Chat read can carry. */
  summaryStates: AidenRemoteChatForkSummaryProjection[];
  summaryCancel: { cancelled: boolean };
}

/** One status poll answer; only `approved` carries the sealed grant envelope. */
export interface AidenRemotePairingRequestStatusFixture {
  requestId: string;
  state: "pending" | "approved" | "denied" | "expired" | "cancelled";
  expiresAt: string;
  envelope?: {
    kind: "aiden-pairing-request-v1";
    protocolVersion: 1;
    requestId: string;
    expiresAt: string;
    hostPublicKey: string;
    salt: string;
    nonce: string;
    ciphertext: string;
    tag: string;
  };
}

/** Contract fixture section for `/pairing/requests*` (feature `pairing-requests-v1`). */
export interface AidenRemotePairingRequestsFixture {
  feature: typeof AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE;
  create: {
    request: {
      deviceName: string;
      deviceType: "mac" | "linux";
      publicKey: string;
      clientVersion?: string;
    };
    response: { requestId: string; pollSecret: string; expiresAt: string; hostCommitment: string };
  };
  reveal: { request: { requesterNonce: string }; response: { hostNonce: string } };
  status: AidenRemotePairingRequestStatusFixture[];
  error: AidenRemoteErrorEnvelope;
  matchCodeVectors: {
    requesterPublicKey: string;
    serverSpkiSha256: string;
    requestId: string;
    requesterNonce: string;
    hostNonce: string;
    hostCommitment: string;
    matchCode: string;
  }[];
}

/** Envelope shared by the host feed and run streams in fixtures. */
export interface AidenRemoteHostFeedFixtureEvent {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  streamId: string;
  sequence: number;
  timestamp: string;
  type: string;
  terminal: boolean;
  payload: Record<string, unknown>;
}

/** The longest `preview` a host feed Bot row carries (revision 66). */
export const AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX = 140;

/**
 * A host feed Bot row: a Bot summary without `issueCount` (a phone shape),
 * plus revision 52's `needsYou`, `failed` and `lastReplyAt` and revision 66's
 * `preview`, one trimmed plain line, and `summarized`.
 */
export function parseAidenRemoteHostFeedBot(
  value: unknown,
  label = "Host feed Bot",
): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  if (hasOwn(value, "issueCount")) throw new Error(`${label} carries no issueCount.`);
  const { needsYou, failed, lastReplyAt, preview, summarized, ...summary } = value;
  parseAidenRemoteBotSummary(summary);
  assertExactKeys(
    summary,
    [
      "id",
      "name",
      "purpose",
      "avatar",
      "health",
      "createdAt",
      "updatedAt",
      "revision",
      "sessionState",
      "paused",
    ],
    label,
  );
  if (needsYou !== undefined && needsYou !== true)
    throw new Error(`${label} needsYou must be true when present.`);
  if (failed !== undefined && failed !== true)
    throw new Error(`${label} failed must be true when present.`);
  if (summarized !== undefined && summarized !== true)
    throw new Error(`${label} summarized must be true when present.`);
  if (lastReplyAt !== undefined) dateTimeValue(lastReplyAt, `${label} lastReplyAt`);
  if (preview !== undefined) {
    const text = boundedText(preview, `${label} preview`, AIDEN_REMOTE_HOST_FEED_BOT_PREVIEW_MAX);
    if (
      text.trim() !== text ||
      /[\p{Cc}\p{Cf}\u2028\u2029]/u.test(text.replace(/[\u200C\u200D]/gu, ""))
    ) {
      throw new Error(`${label} preview must be one trimmed plain line.`);
    }
  }
  return value;
}

function parseLegacyNonNegotiatingFixture(
  value: unknown,
  canonical: {
    instanceId: string;
  },
): AidenRemoteLegacyNonNegotiatingFixture {
  if (!isRecord(value) || !isRecord(value.pairingExchange) || !isRecord(value.server)) {
    throw new Error("Legacy non-negotiating fixture is invalid.");
  }
  assertExactKeys(value, ["pairingExchange", "server"], "Legacy non-negotiating fixture");
  const pairing = value.pairingExchange;
  assertExactKeys(
    pairing,
    [
      "protocolVersion",
      "instanceId",
      "deviceId",
      "credential",
      "capabilities",
      "displayName",
      "endpoint",
      "serverSpkiSha256",
    ],
    "Legacy pairing exchange",
  );
  const server = value.server;
  assertExactKeys(
    server,
    [
      "protocolVersion",
      "instanceId",
      "name",
      "appVersion",
      "capabilities",
      "connectionMode",
      "minimumClientVersion",
      "serverTime",
    ],
    "Legacy server projection",
  );
  if (pairing.protocolVersion !== 1 || server.protocolVersion !== 1) {
    throw new Error("Legacy fixture protocolVersion must be 1.");
  }
  if (pairing.instanceId !== canonical.instanceId || server.instanceId !== canonical.instanceId) {
    throw new Error("Legacy fixture instance does not match the canonical fixture.");
  }
  const legacyEndpoint = boundedText(pairing.endpoint, "Legacy pairing endpoint", 2_048);
  assertAidenRemoteEndpoint(legacyEndpoint);
  const legacyFingerprint = boundedText(pairing.serverSpkiSha256, "Legacy pairing fingerprint", 80);
  if (!/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(legacyFingerprint)) {
    throw new Error("Legacy pairing fingerprint must be a SHA-256 SPKI digest.");
  }
  const pairingCapabilities = parseCapabilityList(pairing.capabilities, "legacy pairing");
  const serverCapabilities = parseCapabilityList(server.capabilities, "legacy server device-grant");
  const isLegacy = (capability: AidenRemoteCapability) =>
    (AIDEN_REMOTE_LEGACY_CAPABILITIES as readonly string[]).includes(capability);
  if (
    pairingCapabilities.some((capability) => !isLegacy(capability)) ||
    serverCapabilities.some((capability) => !isLegacy(capability)) ||
    pairingCapabilities.length !== serverCapabilities.length ||
    pairingCapabilities.some((capability, index) => capability !== serverCapabilities[index])
  ) {
    throw new Error("Legacy non-negotiating fixture must contain only matching legacy grants.");
  }
  return {
    pairingExchange: {
      protocolVersion: 1,
      instanceId: boundedText(pairing.instanceId, "Legacy pairing instanceId", 128),
      deviceId: boundedText(pairing.deviceId, "Legacy pairing deviceId", 128),
      credential: (() => {
        const credential = boundedText(pairing.credential, "Legacy pairing credential", 43);
        assertBase64Url32(credential, "Legacy pairing credential");
        return credential;
      })(),
      capabilities: pairingCapabilities as (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][],
      ...(hasOwn(pairing, "displayName")
        ? { displayName: boundedText(pairing.displayName, "Legacy pairing displayName", 80) }
        : {}),
      endpoint: legacyEndpoint,
      serverSpkiSha256: legacyFingerprint,
    },
    server: {
      protocolVersion: 1,
      instanceId: boundedText(server.instanceId, "Legacy server instanceId", 128),
      name: boundedText(server.name, "Legacy server name", 80),
      appVersion: boundedText(server.appVersion, "Legacy server appVersion", 40),
      capabilities: serverCapabilities as (typeof AIDEN_REMOTE_LEGACY_CAPABILITIES)[number][],
      connectionMode: enumMember(
        server.connectionMode,
        ["lan", "tailscale", "both"] as const,
        "Legacy server connectionMode",
      ),
      ...(hasOwn(server, "minimumClientVersion")
        ? {
            minimumClientVersion: boundedText(
              server.minimumClientVersion,
              "Legacy server minimumClientVersion",
              40,
            ),
          }
        : {}),
      serverTime: dateTimeValue(server.serverTime, "Legacy serverTime"),
    },
  };
}

export interface AidenRemoteBotActivityFixture {
  /** §5 in order: every phase id with its word and mark. */
  phases: Array<{ id: string; word: string; mark: string }>;
  /** Phases that keep their word under Always "Thinking". */
  thinkingKeeps: string[];
  /** "Using {app}" with a sample label. */
  app: { app: string; word: string };
  /** Elapsed labels, including a phone whose clock is behind the Mac's. */
  elapsed: Array<{ startedAt: number; now: number; label: string | null }>;
  session: AidenRemoteBotSession;
  events: AidenRemoteBotSessionEvent[];
  /** A queued message placed in the turn: its bubble carries the same `submissionId`. */
  entryEvent: AidenRemoteBotSessionEvent;
  detail: AidenRemoteBotDetail;
  identityPatch: { request: AidenRemoteBotIdentityPatchRequest; response: AidenRemoteBotDetail };
  send: { request: AidenRemoteBotMessageRequest; response: AidenRemoteBotMessageReceipt };
}

/** Canonical revision 56 plan examples shared by host and native decoders. */
export interface AidenRemoteBotAllowedFixture {
  capability: "bot:allowed";
  list: AidenRemoteBotAllowedList;
  paginated: {
    firstPage: AidenRemoteBotAllowedList;
    nextPage: AidenRemoteBotAllowedList;
    afterRemove: AidenRemoteBotAllowedList;
    afterRemoveNextPage: AidenRemoteBotAllowedList;
  };
  remove: { request: Record<string, never>; response: AidenRemoteBotAllowedList };
  denied: AidenRemoteErrorEnvelope;
  approval: AidenRemoteBotApproval;
  legacyApproval: AidenRemoteBotApproval;
  accessRequest: AidenRemoteBotAccessRequest;
  legacyAccessRequest: AidenRemoteBotAccessRequest;
}

export interface AidenRemoteBotPlansFixture {
  capability: "bot:plans";
  pending: AidenRemoteBotPlan;
  active: AidenRemoteBotPlan;
  readOnlyFolderPlan: AidenRemoteBotPlan;
  session: AidenRemoteBotSession;
  events: AidenRemoteBotSessionEvent[];
  respond: {
    request: AidenRemoteBotPlanRespondRequest;
    response: AidenRemoteBotPlanRespondReceipt;
  };
  expired: AidenRemoteErrorEnvelope;
  legacy: { session: AidenRemoteBotSession; events: AidenRemoteBotSessionEvent[] };
}

export interface AidenRemoteBotAccessRequestsFixture {
  capability: "bot:access-requests";
  folder: AidenRemoteBotAccessRequest;
  wholeMac: AidenRemoteBotAccessRequest;
  session: AidenRemoteBotSession;
  events: AidenRemoteBotSessionEvent[];
  answer: {
    request: AidenRemoteBotAccessAnswerRequest;
    response: AidenRemoteBotAccessAnswerReceipt;
  };
  expired: AidenRemoteErrorEnvelope;
  issue: AidenRemoteBotIssue;
  legacy: {
    session: AidenRemoteBotSession;
    events: AidenRemoteBotSessionEvent[];
    settledSession: AidenRemoteBotSession;
  };
}

export interface AidenRemoteBotHandoffsFixture {
  capability: AidenRemoteBotHandoffCapability;
  /** Revision 40: a card a password-or-code rule opened, which takes no note. */
  noNoteHandoff: AidenRemoteBotHandoff;
  /** Revision 43: a step on the Bot's own screen, as a `bot:handoff-on-mac` holder sees it. */
  onMacHandoff: AidenRemoteBotHandoff;
  /** A running session waiting on a hand-off, as a holder sees it. */
  session: AidenRemoteBotSession;
  /** The hand-off opening, settling and the person's answer as their message. */
  events: AidenRemoteBotSessionEvent[];
  answer: {
    request: AidenRemoteBotHandoffAnswerRequest;
    response: AidenRemoteBotHandoffAnswerReceipt;
  };
  openOnMac: { request: Record<string, never>; response: AidenRemoteBotHandoffOpenOnMacReceipt };
  /** `POST /bots/{botId}/pause`. */
  pause: { request: Record<string, never>; response: AidenRemoteBotSessionStateView };
  /** `DELETE /bots/{botId}/pause` (no body). */
  unpause: { response: AidenRemoteBotSessionStateView };
  pausedSession: AidenRemoteBotSession;
  pausedSummary: AidenRemoteBotSummary;
  pausedDetail: AidenRemoteBotDetail;
  /** A write to a paused Bot from a holder. */
  pausedError: AidenRemoteErrorEnvelope;
  /** The same moments for a device without `bot:handoffs`. */
  legacy: {
    session: AidenRemoteBotSession;
    events: AidenRemoteBotSessionEvent[];
    pausedSession: AidenRemoteBotSession;
    pausedSummary: AidenRemoteBotSummary;
    pausedError: AidenRemoteErrorEnvelope;
  };
}

export interface AidenRemoteScheduleCardsFixture {
  capability: (typeof AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES)[number];
  /** `GET /streams/{id}/approval` as a `schedule:cards` holder sees it. */
  streamApproval: { approval: Record<string, unknown> & { schedule: AidenRemoteApprovalSchedule } };
  /** A phone run stream whose scheduled-task approval carries the card. */
  phoneRunEvents: unknown[];
  /** Named cards covering the layouts every client draws. */
  cards: Array<{ label: string; schedule: AidenRemoteApprovalSchedule }>;
  /** Cards every reader drops, falling back to the summary card. */
  rejected: Array<{ label: string; schedule: unknown }>;
}

/** Revision 45: one image a Bot shared, as each kind of device reads it. */
export interface AidenRemoteBotImagesFixture {
  capability: (typeof AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES)[number];
  /** What a `bot:images` device is sent. */
  entry: Extract<AidenRemoteBotSessionEntry, { type: "shared_image" }>;
  /** What every other device is sent for the same entry: an assistant line pointing to the Mac. */
  legacyEntry: Extract<AidenRemoteBotSessionEntry, { type: "message" }>;
  /** The path, under the base path, the device reads the bytes from. */
  imagePath: string;
}

/** Revision 46: a recording stop step as the timeline carries it, and where its video is read. */
export interface AidenRemoteBrowserRecordingsFixture {
  /** A completed `browser_recording_stop` tool step with its `recording` recap. */
  step: Record<string, unknown>;
  /** The path, under the base path, the device reads the video from. */
  recordingPath: string;
}

function parseBrowserRecordingsFixture(value: unknown): AidenRemoteBrowserRecordingsFixture {
  if (!isRecord(value)) throw new Error("Browser recordings fixture must be an object.");
  assertExactKeys(value, ["step", "recordingPath"], "Browser recordings fixture");
  if (!isRecord(value.step)) throw new Error("Browser recordings fixture step must be an object.");
  const timeline = parseGenerationTimeline({
    version: 3,
    generationId: "fixture",
    status: "completed",
    startedAt: 0,
    finishedAt: 0,
    steps: [value.step],
  });
  const step = timeline?.steps[0];
  if (!step || step.kind !== "tool" || !step.recording) {
    throw new Error(
      "Browser recordings fixture step must be a completed recording stop with its recap.",
    );
  }
  if (
    typeof value.recordingPath !== "string" ||
    !/^\/chats\/[A-Za-z0-9._:-]{1,128}\/recordings\/[A-Za-z0-9._:-]{1,128}$/u.test(
      value.recordingPath,
    ) ||
    !value.recordingPath.endsWith(`/${step.recording.id}`)
  ) {
    throw new Error("Browser recordings fixture recordingPath must name the recording.");
  }
  return { step: value.step, recordingPath: value.recordingPath };
}

function parseBotImagesFixture(value: unknown): AidenRemoteBotImagesFixture {
  if (!isRecord(value)) throw new Error("Bot images fixture must be an object.");
  assertExactKeys(value, ["capability", "entry", "legacyEntry", "imagePath"], "Bot images fixture");
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
    "Bot images fixture capability",
  );
  const entry = parseAidenRemoteBotSessionEntry(value.entry);
  if (entry.type !== "shared_image")
    throw new Error("Bot images fixture entry must be a shared image.");
  const legacyEntry = parseAidenRemoteBotSessionEntry(value.legacyEntry);
  if (
    legacyEntry.type !== "message" ||
    legacyEntry.role !== "assistant" ||
    legacyEntry.id !== entry.id
  ) {
    throw new Error(
      "Bot images fixture legacyEntry must be the same entry as an assistant message.",
    );
  }
  if (
    typeof value.imagePath !== "string" ||
    !/^\/bots\/[A-Za-z0-9._:-]{1,160}\/session\/images\/[A-Za-z0-9._:-]{1,128}$/u.test(
      value.imagePath,
    ) ||
    !value.imagePath.endsWith(`/${entry.id}`)
  ) {
    throw new Error("Bot images fixture imagePath must name the entry.");
  }
  return { capability, entry, legacyEntry, imagePath: value.imagePath };
}

function parseScheduleCardsFixture(value: unknown): AidenRemoteScheduleCardsFixture {
  if (!isRecord(value)) throw new Error("Schedule cards fixture must be an object.");
  assertExactKeys(
    value,
    ["capability", "streamApproval", "phoneRunEvents", "cards", "rejected"],
    "Schedule cards fixture",
  );
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
    "Schedule cards fixture capability",
  );
  if (!isRecord(value.streamApproval) || !isRecord(value.streamApproval.approval)) {
    throw new Error("Schedule cards streamApproval must carry an approval.");
  }
  const approval = value.streamApproval.approval;
  parseAidenRemotePhoneStreamApproval(approval);
  const schedule = parseAidenRemoteApprovalSchedule(approval.schedule);
  parseRunEventSequence(value.phoneRunEvents, "Schedule cards phone run events", "phone");
  const runApprovals = (value.phoneRunEvents as Array<Record<string, unknown>>).filter(
    (event) => event.type === "approval_required",
  );
  if (
    !runApprovals.some((event) => isRecord(event.payload) && event.payload.schedule !== undefined)
  ) {
    throw new Error("Schedule cards phone run events must carry a schedule card.");
  }
  const labelled = (entry: unknown, label: string): { label: string; schedule: unknown } => {
    if (!isRecord(entry)) throw new Error(`${label} must be an object.`);
    assertExactKeys(entry, ["label", "schedule"], label);
    return { label: assertBoundedString(entry, "label", 80), schedule: entry.schedule };
  };
  if (!Array.isArray(value.cards) || value.cards.length === 0)
    throw new Error("Schedule cards fixture needs cards.");
  const cards = value.cards.map((entry, index) => {
    const card = labelled(entry, `Schedule card ${index}`);
    return { label: card.label, schedule: parseAidenRemoteApprovalSchedule(card.schedule) };
  });
  if (!Array.isArray(value.rejected) || value.rejected.length === 0)
    throw new Error("Schedule cards fixture needs rejected cards.");
  const rejected = value.rejected.map((entry, index) => {
    const card = labelled(entry, `Rejected schedule card ${index}`);
    let accepted = false;
    try {
      parseAidenRemoteApprovalSchedule(card.schedule);
      accepted = true;
    } catch {
      // Expected: every reader drops these.
    }
    if (accepted) throw new Error(`Rejected schedule card ${card.label} must fail validation.`);
    return card;
  });
  return {
    capability,
    streamApproval: { approval: { ...approval, schedule } },
    phoneRunEvents: value.phoneRunEvents as unknown[],
    cards,
    rejected,
  };
}

function parseBotAllowedFixture(value: unknown): AidenRemoteBotAllowedFixture {
  if (!isRecord(value)) throw new Error("Bot allowed fixture must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "list",
      "paginated",
      "remove",
      "denied",
      "approval",
      "legacyApproval",
      "accessRequest",
      "legacyAccessRequest",
    ],
    "Bot allowed fixture",
  );
  if (value.capability !== "bot:allowed" || !isRecord(value.paginated) || !isRecord(value.remove))
    throw new Error("Invalid Bot allowed fixture.");
  assertExactKeys(
    value.paginated,
    ["firstPage", "nextPage", "afterRemove", "afterRemoveNextPage"],
    "Bot allowed pages",
  );
  assertExactKeys(value.remove, ["request", "response"], "Bot allowed remove fixture");
  const fixture: AidenRemoteBotAllowedFixture = {
    capability: value.capability,
    list: parseAidenRemoteBotAllowedList(value.list),
    paginated: {
      firstPage: parseAidenRemoteBotAllowedList(value.paginated.firstPage),
      nextPage: parseAidenRemoteBotAllowedList(value.paginated.nextPage),
      afterRemove: parseAidenRemoteBotAllowedList(value.paginated.afterRemove),
      afterRemoveNextPage: parseAidenRemoteBotAllowedList(value.paginated.afterRemoveNextPage),
    },
    remove: {
      request: parseAidenRemoteEmptyRequest(value.remove.request, "Bot allowed remove"),
      response: parseAidenRemoteBotAllowedList(value.remove.response),
    },
    denied: parseErrorEnvelopeFixture(value.denied, "Bot allowed refusal"),
    approval: parseAidenRemoteBotApproval(value.approval),
    legacyApproval: parseAidenRemoteBotApproval(value.legacyApproval),
    accessRequest: parseAidenRemoteBotAccessRequest(value.accessRequest),
    legacyAccessRequest: parseAidenRemoteBotAccessRequest(value.legacyAccessRequest),
  };
  if (
    fixture.denied.error.code !== "capability_denied" ||
    fixture.approval.alwaysCount === undefined ||
    fixture.accessRequest.approvalCount === undefined ||
    fixture.legacyApproval.alwaysCount !== undefined ||
    fixture.legacyAccessRequest.approvalCount !== undefined
  )
    throw new Error("Bot allowed fixture capability fields are invalid.");
  return fixture;
}

function parseBotPlansFixture(value: unknown): AidenRemoteBotPlansFixture {
  if (!isRecord(value)) throw new Error("Bot plan fixtures must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "pending",
      "active",
      "readOnlyFolderPlan",
      "session",
      "events",
      "respond",
      "expired",
      "legacy",
    ],
    "Bot plan fixtures",
  );
  if (value.capability !== "bot:plans" || !isRecord(value.respond) || !isRecord(value.legacy))
    throw new Error("Invalid Bot plan fixtures.");
  assertExactKeys(value.respond, ["request", "response"], "Bot plan response fixture");
  assertExactKeys(value.legacy, ["session", "events"], "Bot plan legacy fixture");
  const events = (items: unknown) => {
    if (!Array.isArray(items)) throw new Error("Bot plan events must be an array.");
    return items.map(parseAidenRemoteBotSessionEvent);
  };
  const fixture: AidenRemoteBotPlansFixture = {
    capability: value.capability,
    pending: parseAidenRemoteBotPlan(value.pending),
    active: parseAidenRemoteBotPlan(value.active),
    readOnlyFolderPlan: parseAidenRemoteBotPlan(value.readOnlyFolderPlan),
    session: parseAidenRemoteBotSession(value.session),
    events: events(value.events),
    respond: {
      request: parseAidenRemoteBotPlanRespondRequest(value.respond.request),
      response: parseAidenRemoteBotPlanRespondReceipt(value.respond.response),
    },
    expired: parseErrorEnvelopeFixture(value.expired, "Bot plan expired"),
    legacy: {
      session: parseAidenRemoteBotSession(value.legacy.session),
      events: events(value.legacy.events),
    },
  };
  if (
    fixture.readOnlyFolderPlan.status !== "pending" ||
    fixture.pending.status !== "pending" ||
    fixture.active.status !== "active" ||
    JSON.stringify(fixture.session.plan) !== JSON.stringify(fixture.pending) ||
    fixture.expired.error.code !== "plan_expired"
  )
    throw new Error("Bot plan fixture status is invalid.");
  if (
    fixture.legacy.session.plan !== undefined ||
    fixture.legacy.events.some(
      (e) => e.type === "plan" || (e.type === "snapshot" && e.payload.session.plan !== undefined),
    )
  )
    throw new Error("Legacy Bot plans must not carry holder fields or frames.");
  return fixture;
}

function parseBotAccessRequestsFixture(value: unknown): AidenRemoteBotAccessRequestsFixture {
  if (!isRecord(value)) throw new Error("Bot access fixtures must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "folder",
      "wholeMac",
      "session",
      "events",
      "answer",
      "expired",
      "issue",
      "legacy",
    ],
    "Bot access fixtures",
  );
  if (
    value.capability !== "bot:access-requests" ||
    !isRecord(value.answer) ||
    !isRecord(value.legacy)
  )
    throw new Error("Invalid Bot access fixtures.");
  assertExactKeys(value.answer, ["request", "response"], "Bot access answer fixture");
  assertExactKeys(
    value.legacy,
    ["session", "events", "settledSession"],
    "Bot access legacy fixture",
  );
  const events = (items: unknown) => {
    if (!Array.isArray(items)) throw new Error("Bot access fixture events must be an array.");
    return items.map(parseAidenRemoteBotSessionEvent);
  };
  const fixture: AidenRemoteBotAccessRequestsFixture = {
    capability: value.capability,
    folder: parseAidenRemoteBotAccessRequest(value.folder),
    wholeMac: parseAidenRemoteBotAccessRequest(value.wholeMac),
    session: parseAidenRemoteBotSession(value.session),
    events: events(value.events),
    answer: {
      request: parseAidenRemoteBotAccessAnswerRequest(value.answer.request),
      response: parseAidenRemoteBotAccessAnswerReceipt(value.answer.response),
    },
    expired: parseErrorEnvelopeFixture(value.expired, "Bot access expired"),
    issue: parseAidenRemoteBotIssue(value.issue),
    legacy: {
      session: parseAidenRemoteBotSession(value.legacy.session),
      events: events(value.legacy.events),
      settledSession: parseAidenRemoteBotSession(value.legacy.settledSession),
    },
  };
  if (
    fixture.folder.target !== "folder" ||
    fixture.wholeMac.target !== "whole_mac" ||
    JSON.stringify(fixture.session.accessRequest) !== JSON.stringify(fixture.folder)
  )
    throw new Error("Bot access fixture targets must match the waiting session.");
  if (
    fixture.expired.error.code !== "access_request_expired" ||
    fixture.issue.kind !== "access_needed"
  )
    throw new Error("Bot access fixture requires its capability vocabulary.");
  for (const session of [
    fixture.legacy.session,
    fixture.legacy.settledSession,
    ...fixture.legacy.events.flatMap((event) =>
      event.type === "snapshot" ? [event.payload.session] : [],
    ),
  ]) {
    if (
      session.accessRequest !== undefined ||
      session.issues?.some(
        (issue) =>
          issue.kind === "access_needed" ||
          issue.actions.some((action) => action.kind === "allow_folder"),
      )
    )
      throw new Error("Legacy Bot access fixtures must not carry holder fields.");
  }
  if (fixture.legacy.events.some((event) => event.type === "access_request"))
    throw new Error("Legacy Bot access fixtures must not carry access_request frames.");
  return fixture;
}

function parseBotHandoffsFixture(value: unknown): AidenRemoteBotHandoffsFixture {
  if (!isRecord(value)) throw new Error("Bot hand-offs fixture must be an object.");
  assertExactKeys(
    value,
    [
      "capability",
      "noNoteHandoff",
      "onMacHandoff",
      "session",
      "events",
      "answer",
      "openOnMac",
      "pause",
      "unpause",
      "pausedSession",
      "pausedSummary",
      "pausedDetail",
      "pausedError",
      "legacy",
    ],
    "Bot hand-offs fixture",
  );
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
    "Bot hand-offs fixture capability",
  );
  const noNoteHandoff = parseAidenRemoteBotHandoff(value.noNoteHandoff);
  if (noNoteHandoff.takesNote !== false)
    throw new Error("Bot hand-offs fixture noNoteHandoff must take no note.");
  const onMacHandoff = parseAidenRemoteBotHandoff(value.onMacHandoff);
  if (onMacHandoff.onMac !== true)
    throw new Error("Bot hand-offs fixture onMacHandoff must be on the Mac.");
  if (!Array.isArray(value.events))
    throw new Error("Bot hand-offs fixture events must be an array.");
  const answer = requestResponseRecord(value.answer, "Bot hand-off answer");
  const openOnMac = requestResponseRecord(value.openOnMac, "Bot hand-off open-on-Mac");
  const pause = requestResponseRecord(value.pause, "Bot pause");
  if (!isRecord(value.unpause)) throw new Error("Bot unpause fixture must be an object.");
  assertExactKeys(value.unpause, ["response"], "Bot unpause fixture");
  const session = parseAidenRemoteBotSession(value.session);
  if (!session.handoff) throw new Error("Bot hand-offs fixture session must wait on a hand-off.");
  const pausedSession = parseAidenRemoteBotSession(value.pausedSession);
  if (pausedSession.state !== "paused" || pausedSession.handoff === undefined) {
    throw new Error("Bot hand-offs fixture pausedSession must be paused, as a holder sees it.");
  }
  const pausedSummary = parseAidenRemoteBotSummary(value.pausedSummary);
  const pausedDetail = parseAidenRemoteBotDetail(value.pausedDetail);
  if (pausedSummary.paused !== true || pausedDetail.paused !== true) {
    throw new Error("Bot hand-offs fixture paused summary and detail must be paused.");
  }
  const pausedError = parseErrorEnvelopeFixture(
    value.pausedError,
    "Bot hand-offs fixture pausedError",
  );
  if (pausedError.error.code !== "bot_paused")
    throw new Error("A holder's paused refusal must be bot_paused.");
  if (!isRecord(value.legacy)) throw new Error("Bot hand-offs legacy fixture must be an object.");
  const legacyRecord = value.legacy;
  assertExactKeys(
    legacyRecord,
    ["session", "events", "pausedSession", "pausedSummary", "pausedError"],
    "Bot hand-offs legacy fixture",
  );
  if (!Array.isArray(legacyRecord.events))
    throw new Error("Bot hand-offs legacy events must be an array.");
  const legacy = {
    session: parseAidenRemoteBotSession(legacyRecord.session),
    events: legacyRecord.events.map(parseAidenRemoteBotSessionEvent),
    pausedSession: parseAidenRemoteBotSession(legacyRecord.pausedSession),
    pausedSummary: parseAidenRemoteBotSummary(legacyRecord.pausedSummary),
    pausedError: parseErrorEnvelopeFixture(
      legacyRecord.pausedError,
      "Bot hand-offs legacy pausedError",
    ),
  };
  // A device without `bot:handoffs` never sees a revision-37 word.
  for (const legacySession of [legacy.session, legacy.pausedSession]) {
    if (legacySession.handoff !== undefined || legacySession.state === "paused") {
      throw new Error("A legacy Bot session must not carry hand-off or paused fields.");
    }
  }
  for (const event of legacy.events) {
    const session = event.type === "snapshot" ? event.payload.session : undefined;
    if (
      event.type === "handoff" ||
      (event.type === "state" && event.payload.state === "paused") ||
      (session && (session.handoff !== undefined || session.state === "paused"))
    ) {
      throw new Error("Legacy Bot session frames must not carry hand-off or paused frames.");
    }
  }
  if (legacy.pausedSummary.paused !== undefined || legacy.pausedSummary.sessionState === "paused") {
    throw new Error("A legacy Bot summary must not carry paused fields.");
  }
  if (legacy.pausedError.error.code !== "operation_stale") {
    throw new Error("A legacy device's paused refusal must be operation_stale.");
  }
  return {
    capability,
    noNoteHandoff,
    onMacHandoff,
    session,
    events: value.events.map(parseAidenRemoteBotSessionEvent),
    answer: {
      request: parseAidenRemoteBotHandoffAnswerRequest(answer.request),
      response: parseAidenRemoteBotHandoffAnswerReceipt(answer.response),
    },
    openOnMac: {
      request: parseAidenRemoteEmptyRequest(openOnMac.request, "Bot hand-off open-on-Mac request"),
      response: parseAidenRemoteBotHandoffOpenOnMacReceipt(openOnMac.response),
    },
    pause: {
      request: parseAidenRemoteEmptyRequest(pause.request, "Bot pause request"),
      response: parseAidenRemoteBotSessionStateView(pause.response),
    },
    unpause: { response: parseAidenRemoteBotSessionStateView(value.unpause.response) },
    pausedSession,
    pausedSummary,
    pausedDetail,
    pausedError,
    legacy,
  };
}

export interface AidenRemoteBotAttachmentsFixture {
  send: { request: AidenRemoteBotMessageRequest; response: AidenRemoteBotMessageReceipt };
  attachmentsOnly: AidenRemoteBotMessageRequest;
}

/**
 * Revision 42: what a `bot:issues` device receives for a Bot that needs the
 * person, and the act route it answers a card with.
 */
export interface AidenRemoteBotIssuesFixture {
  capability: AidenRemoteBotIssueCapability;
  /** A session carrying one open card and one the person already settled. */
  session: AidenRemoteBotSession;
  /** The cards opening, settling, and a card that only opens settings on the Mac. */
  events: AidenRemoteBotSessionEvent[];
  act: { request: AidenRemoteBotIssueActRequest; response: AidenRemoteBotIssueActReceipt };
  /** The act route's other success: nothing was open under that id. */
  notOpen: AidenRemoteBotIssueActReceipt;
  /** A summary carrying `issueCount`. */
  summary: AidenRemoteBotSummary;
  /** A phone-feed item for the same Bot's card. */
  notification: AidenRemoteBotRoutineNotificationList;
}

function parseBotIssuesFixture(value: unknown): AidenRemoteBotIssuesFixture {
  if (!isRecord(value)) throw new Error("Bot issues fixture must be an object.");
  assertExactKeys(
    value,
    ["capability", "session", "events", "act", "notOpen", "summary", "notification"],
    "Bot issues fixture",
  );
  const capability = enumMember(
    value.capability,
    AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
    "Bot issues fixture capability",
  );
  const session = parseAidenRemoteBotSession(value.session);
  if (!session.issues || session.issues.length === 0) {
    throw new Error("Bot issues fixture session must carry its cards.");
  }
  const open = session.issues.filter((issue) => !issue.resolved);
  const settled = session.issues.filter((issue) => issue.resolved);
  if (open.length === 0 || settled.length === 0) {
    throw new Error("Bot issues fixture session must carry an open and a settled card.");
  }
  // A card that only the Mac can answer keeps its title and body but no action.
  if (!open.some((issue) => issue.actions.length === 0)) {
    throw new Error("Bot issues fixture session must carry a card with no phone action.");
  }
  if (!Array.isArray(value.events)) throw new Error("Bot issues fixture events must be an array.");
  const events = value.events.map(parseAidenRemoteBotSessionEvent);
  if (!events.some((event) => event.type === "issues")) {
    throw new Error("Bot issues fixture events must carry an issues frame.");
  }
  const act = requestResponseRecord(value.act, "Bot issue act");
  const summary = parseAidenRemoteBotSummary(value.summary);
  if (summary.issueCount === undefined || summary.issueCount < 1) {
    throw new Error("Bot issues fixture summary must carry a positive issueCount.");
  }
  const notification = parseAidenRemoteBotRoutineNotificationList(value.notification);
  if (!notification.notifications.some((item) => item.kind === "issue")) {
    throw new Error("Bot issues fixture notification must carry an issue item.");
  }
  return {
    capability,
    session,
    events,
    act: {
      request: parseAidenRemoteBotIssueActRequest(act.request),
      response: parseAidenRemoteBotIssueActReceipt(act.response),
    },
    notOpen: parseAidenRemoteBotIssueActReceipt(value.notOpen),
    summary,
    notification,
  };
}

function parseBotAttachmentsFixture(value: unknown): AidenRemoteBotAttachmentsFixture {
  if (!isRecord(value)) throw new Error("Bot attachments fixture must be an object.");
  assertExactKeys(
    value,
    ["note", "imageUpload", "textUpload", "send", "attachmentsOnly", "rejectedSends"],
    "Bot attachments fixture",
  );
  const send = requestResponseRecord(value.send, "Bot attachments send");
  const options = { allowWhenBusy: true, allowAttachments: true };
  return {
    send: {
      request: parseAidenRemoteBotMessageRequest(send.request, options),
      response: parseAidenRemoteBotMessageReceipt(send.response),
    },
    attachmentsOnly: parseAidenRemoteBotMessageRequest(value.attachmentsOnly, options),
  };
}

function parseBotActivityFixture(value: unknown): AidenRemoteBotActivityFixture {
  if (!isRecord(value)) throw new Error("Bot activity fixture must be an object.");
  assertExactKeys(
    value,
    [
      "phases",
      "thinkingKeeps",
      "app",
      "elapsed",
      "session",
      "events",
      "entryEvent",
      "detail",
      "identityPatch",
      "send",
    ],
    "Bot activity fixture",
  );
  if (!Array.isArray(value.events))
    throw new Error("Bot activity fixture events must be an array.");
  const identity = requestResponseRecord(value.identityPatch, "Bot activity identity patch");
  const send = requestResponseRecord(value.send, "Bot activity send");
  return {
    phases: value.phases as AidenRemoteBotActivityFixture["phases"],
    thinkingKeeps: value.thinkingKeeps as string[],
    app: value.app as AidenRemoteBotActivityFixture["app"],
    elapsed: value.elapsed as AidenRemoteBotActivityFixture["elapsed"],
    session: parseAidenRemoteBotSession(value.session),
    events: value.events.map(parseAidenRemoteBotSessionEvent),
    entryEvent: parseAidenRemoteBotSessionEvent(value.entryEvent),
    detail: parseAidenRemoteBotDetail(value.detail),
    identityPatch: {
      request: parseAidenRemoteBotIdentityPatchRequest(identity.request, {
        allowChatActivity: true,
      }),
      response: parseAidenRemoteBotDetail(identity.response),
    },
    send: {
      request: parseAidenRemoteBotMessageRequest(send.request, { allowWhenBusy: true }),
      response: parseAidenRemoteBotMessageReceipt(send.response),
    },
  };
}

export function parseAidenRemoteContractFixture(value: unknown): AidenRemoteContractFixture {
  if (!isRecord(value)) throw new Error("Aiden Remote contract fixture must be an object.");
  assertNoPrivateBotWireFields(value);
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Aiden Remote contract fixture protocolVersion must be 1.");
  }
  const contractRevision = requiredInteger(value, "contractRevision");
  if (contractRevision < 12) {
    throw new Error("The canonical progress fixture requires contractRevision 12 or newer.");
  }
  if (value.generated !== false) throw new Error("The canonical fixture must be synthetic.");
  const fixtureNotice = boundedText(value.notice, "Fixture notice", 280);
  const capabilities = parseCapabilityList(value.capabilities, "fixture");
  if (!isRecord(value.health) || value.health.ok !== true || value.health.protocolVersion !== 1) {
    throw new Error("Fixture health response is invalid.");
  }
  assertExactKeys(value.health, ["ok", "protocolVersion"], "Fixture health response");
  if (!isRecord(value.pairingBootstrap)) {
    throw new Error("Fixture pairing bootstrap is invalid.");
  }
  const pairingBootstrap = value.pairingBootstrap;
  assertExactKeys(
    pairingBootstrap,
    ["protocolVersion", "instanceId", "endpoint", "serverSpkiSha256", "secret", "expiresAt"],
    "Fixture pairing bootstrap",
  );
  if (pairingBootstrap.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Fixture pairing bootstrap protocolVersion must be 1.");
  }
  const instanceId = assertBoundedString(
    pairingBootstrap,
    "instanceId",
    AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH,
  );
  const endpoint = requiredString(pairingBootstrap, "endpoint");
  const fingerprint = requiredString(pairingBootstrap, "serverSpkiSha256");
  const secret = requiredString(pairingBootstrap, "secret");
  assertAidenRemoteEndpoint(endpoint);
  if (!/^sha256\/[A-Za-z0-9+/]{43}=$/.test(fingerprint)) {
    throw new Error("Pairing bootstrap fingerprint must be a SHA-256 SPKI digest.");
  }
  assertBase64Url32(secret, "Pairing bootstrap secret");
  const expiresAt = requiredString(pairingBootstrap, "expiresAt");
  const expiryTime = parseStrictRfc3339(expiresAt, "Pairing bootstrap expiry");
  if (!isRecord(value.server) || typeof value.server.serverTime !== "string") {
    throw new Error("Fixture serverTime must be a strict RFC 3339 date-time.");
  }
  const server = value.server;
  assertExactKeys(
    server,
    [
      "protocolVersion",
      "instanceId",
      "name",
      "deviceName",
      "appVersion",
      "capabilities",
      "serverCapabilities",
      "connectionMode",
      "minimumClientVersion",
      "features",
      "serverTime",
      "host",
    ],
    "Fixture server projection",
  );
  if (
    contractRevision >= AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION &&
    !hasOwn(server, "host")
  ) {
    throw new Error(
      `Fixture server must name its host from contract revision ${AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION}.`,
    );
  }
  const serverHost = hasOwn(server, "host") ? parseAidenRemoteServerHost(server.host) : undefined;
  if (server.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Fixture server protocolVersion must be 1.");
  }
  if (
    assertBoundedString(server, "instanceId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH) !== instanceId
  ) {
    throw new Error("Fixture server instance does not match bootstrap.");
  }
  assertBoundedString(server, "name", 80);
  if (server.deviceName !== undefined) {
    assertBoundedString(server, "deviceName", 80);
  }
  assertBoundedString(server, "appVersion", 40);
  if (server.minimumClientVersion !== undefined) {
    assertBoundedString(server, "minimumClientVersion", 40);
  }
  const deviceCapabilities = parseCapabilityList(server.capabilities, "server device-grant");
  const serverCapabilities = parseCapabilityList(server.serverCapabilities, "server-supported");
  if (
    !Array.isArray(server.features) ||
    server.features.length > AIDEN_REMOTE_MAX_SERVER_FEATURES
  ) {
    throw new Error("Fixture server features must be a bounded array.");
  }
  const serverFeatures = server.features.map((feature) => {
    if (
      typeof feature !== "string" ||
      feature.length > AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH ||
      !/^[a-z0-9][a-z0-9-]{0,63}$/u.test(feature)
    ) {
      throw new Error("Fixture server feature is invalid.");
    }
    return feature;
  });
  if (new Set(serverFeatures).size !== serverFeatures.length) {
    throw new Error("Fixture server features must be unique.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_SUMMARY_FEATURE)) {
    throw new Error("Fixture server must advertise chat summaries.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_RUN_INPUT_FEATURE)) {
    throw new Error("Fixture server must advertise chat run input.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_QUESTION_PROMPTS_FEATURE)) {
    throw new Error("Fixture server must advertise chat question prompts.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_SKILLS_FEATURE)) {
    throw new Error("Fixture server must advertise chat skills.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_AGENT_INTERRUPT_FEATURE)) {
    throw new Error("Fixture server must advertise chat agent interrupt.");
  }
  if (!serverFeatures.includes(AIDEN_REMOTE_CHAT_READ_STATE_FEATURE)) {
    throw new Error("Fixture server must advertise chat read state.");
  }
  if (
    contractRevision >= 34 &&
    !serverFeatures.includes(AIDEN_REMOTE_SPEECH_REQUEST_GZIP_FEATURE)
  ) {
    throw new Error("Fixture server must advertise gzip speech requests.");
  }
  for (const feature of AIDEN_REMOTE_PROGRESS_FEATURES) {
    if (!serverFeatures.includes(feature)) {
      throw new Error(`Fixture server must advertise ${feature}.`);
    }
  }
  if (!deviceCapabilities.every((capability) => serverCapabilities.includes(capability))) {
    throw new Error(
      "Fixture device capabilities must be a subset of server-supported capabilities.",
    );
  }
  if (!(["lan", "tailscale", "both"] as const).includes(server.connectionMode as never)) {
    throw new Error("Fixture server connectionMode is invalid.");
  }
  const serverTime = parseStrictRfc3339(requiredString(server, "serverTime"), "Fixture serverTime");
  if (expiryTime <= serverTime) throw new Error("Pairing bootstrap must not be expired.");
  if (expiryTime - serverTime > 5 * 60_000)
    throw new Error("Pairing bootstrap TTL must not exceed five minutes.");
  if (!isRecord(value.pairingExchange)) throw new Error("Fixture pairing exchange is invalid.");
  const pairingExchange = value.pairingExchange;
  assertExactKeys(
    pairingExchange,
    [
      "protocolVersion",
      "instanceId",
      "deviceId",
      "credential",
      "capabilities",
      "displayName",
      "endpoint",
      "serverSpkiSha256",
    ],
    "Fixture pairing exchange",
  );
  if (pairingExchange.protocolVersion !== 1)
    throw new Error("Pairing exchange protocolVersion must be 1.");
  if (
    assertBoundedString(pairingExchange, "instanceId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH) !==
    instanceId
  )
    throw new Error("Pairing exchange instance does not match bootstrap.");
  assertBoundedString(pairingExchange, "deviceId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  assertBase64Url32(requiredString(pairingExchange, "credential"), "Pairing device credential");
  const exchangeCapabilities = parseCapabilityList(pairingExchange.capabilities, "pairing");
  if (
    exchangeCapabilities.length !== deviceCapabilities.length ||
    exchangeCapabilities.some((capability, index) => capability !== deviceCapabilities[index])
  ) {
    throw new Error("Pairing exchange and server device capabilities must match.");
  }
  assertBoundedString(pairingExchange, "displayName", 80);
  if (
    requiredString(pairingExchange, "endpoint") !== endpoint ||
    requiredString(pairingExchange, "serverSpkiSha256") !== fingerprint
  )
    throw new Error("Pairing exchange identity does not match bootstrap.");

  const chat = parseAidenRemoteChatProjection(value.chat, "Fixture Chat response");
  const chatSummaries = parseAidenRemoteChatSummaryPage(
    value.chatSummaries,
    "Fixture Chat summary page",
  );
  const botSummary = parseAidenRemoteBotSummary(value.botSummary);
  const botList = parseAidenRemoteBotList(value.botList);
  const botDetail = parseAidenRemoteBotDetail(value.botDetail);
  const botAvatar = parseBotAvatarView(value.botAvatar);
  const botCreateRecord = isRecord(value.botCreate) ? value.botCreate : null;
  if (!botCreateRecord) throw new Error("Bot create fixture must be an object.");
  assertExactKeys(botCreateRecord, ["request", "response"], "Bot create fixture");
  const botCreate: AidenRemoteBotCreateFixture = {
    request: parseAidenRemoteBotCreateRequest(botCreateRecord.request),
    response: parseAidenRemoteBotDetail(botCreateRecord.response),
  };
  const botIdentityRecord = isRecord(value.botIdentity) ? value.botIdentity : null;
  if (!botIdentityRecord) throw new Error("Bot identity fixture must be an object.");
  assertExactKeys(botIdentityRecord, ["request", "response"], "Bot identity fixture");
  const botIdentity: AidenRemoteBotIdentityFixture = {
    request: parseAidenRemoteBotIdentityPatchRequest(botIdentityRecord.request),
    response: parseAidenRemoteBotDetail(botIdentityRecord.response),
  };
  const botConversation = parseBotConversationItem(value.botConversation);
  const botConversations = parseAidenRemoteBotConversationPage(value.botConversations);
  const botConversationQuery = parseAidenRemoteBotConversationQuery(value.botConversationQuery);
  const botChatCreateRecord = isRecord(value.botChatCreate) ? value.botChatCreate : null;
  if (!botChatCreateRecord) throw new Error("Bot chat create fixture must be an object.");
  assertExactKeys(botChatCreateRecord, ["request", "response"], "Bot chat create fixture");
  const botChatCreate: AidenRemoteBotChatCreateFixture = {
    request: parseAidenRemoteBotChatCreateRequest(botChatCreateRecord.request),
    response: parseAidenRemoteChatProjection(
      botChatCreateRecord.response,
      "Bot chat create response",
    ),
  };
  const botCapabilityCatalog = parseAidenRemoteBotCapabilityCatalog(value.botCapabilityCatalog);
  const botPolicy = parseAidenRemoteBotAccessView(value.botPolicy);
  const botPolicyUpdateRecord = isRecord(value.botPolicyUpdate) ? value.botPolicyUpdate : null;
  if (!botPolicyUpdateRecord) throw new Error("Bot policy update fixture must be an object.");
  assertExactKeys(botPolicyUpdateRecord, ["request", "response"], "Bot policy update fixture");
  const botPolicyUpdate: AidenRemoteBotPolicyUpdateFixture = {
    request: parseAidenRemoteBotAccessUpdateRequest(botPolicyUpdateRecord.request),
    response: parseAidenRemoteBotAccessView(botPolicyUpdateRecord.response),
  };

  const botSession = parseAidenRemoteBotSession(value.botSession);
  const botSessionNeedsModel = parseAidenRemoteBotSession(value.botSessionNeedsModel);
  if (botSessionNeedsModel.state !== "needs_model") {
    throw new Error("Bot needs-model session fixture must report needs_model.");
  }
  if (!Array.isArray(value.botSessionEvents))
    throw new Error("Bot session events fixture must be an array.");
  const botSessionEvents = value.botSessionEvents.map(parseAidenRemoteBotSessionEvent);
  const sendRecord = requestResponseRecord(value.botSessionSend, "Bot session send");
  const botSessionSend = {
    request: parseAidenRemoteBotMessageRequest(sendRecord.request),
    response: parseAidenRemoteBotMessageReceipt(sendRecord.response),
  };
  const resumeRecord = requestResponseRecord(value.botSessionResume, "Bot session resume");
  const botSessionResume = {
    request: parseAidenRemoteEmptyRequest(resumeRecord.request, "Bot resume request"),
    response: parseAidenRemoteBotSessionStateView(resumeRecord.response),
  };
  const dismissRecord = requestResponseRecord(value.botSessionDismiss, "Bot session dismiss");
  const botSessionDismiss = {
    request: parseAidenRemoteEmptyRequest(dismissRecord.request, "Bot dismiss request"),
    response: parseAidenRemoteBotSessionStateView(dismissRecord.response),
  };
  const questionAnswerRecord = requestResponseRecord(
    value.botSessionQuestionAnswer,
    "Bot question answer",
  );
  const botSessionQuestionAnswer = {
    request: parseAidenRemoteBotQuestionAnswerRequest(questionAnswerRecord.request),
    response: parseAidenRemoteBotQuestionAnswerReceipt(questionAnswerRecord.response),
  };
  const botRoutines = parseAidenRemoteBotRoutineList(value.botRoutines);
  const routineCreateRecord = requestResponseRecord(value.botRoutineCreate, "Bot routine create");
  const botRoutineCreate = {
    request: parseAidenRemoteBotRoutineCreateRequest(routineCreateRecord.request),
    response: parseAidenRemoteBotRoutine(routineCreateRecord.response),
  };
  const routineUpdateRecord = requestResponseRecord(value.botRoutineUpdate, "Bot routine update");
  const botRoutineUpdate = {
    request: parseAidenRemoteBotRoutineUpdateRequest(routineUpdateRecord.request),
    response: parseAidenRemoteBotRoutine(routineUpdateRecord.response),
  };
  const connectionRecord = requestResponseRecord(
    value.botConnectionRequest,
    "Bot connection request",
  );
  const botConnectionRequest = {
    request: parseAidenRemoteBotConnectionRequest(connectionRecord.request),
    response: parseAidenRemoteBotConnectionRequestReceipt(connectionRecord.response),
  };
  const botPresets = parseAidenRemoteBotPresetList(value.botPresets);
  const presetCreateRecord = requestResponseRecord(value.botPresetCreate, "Bot preset create");
  const botPresetCreate = {
    request: parseAidenRemoteBotPresetCreateRequest(presetCreateRecord.request),
    response: parseAidenRemoteBotPresetCreateResult(presetCreateRecord.response),
  };
  if (
    botConnectionRequest.request.pluginId !== botConnectionRequest.response.pluginId ||
    !botPresets.presets.some((preset) => preset.id === botPresetCreate.request.presetId) ||
    !botRoutines.routines.some((routine) => routine.id === botRoutineCreate.response.id) ||
    (botRoutineUpdate.request.enabled !== undefined &&
      botRoutineUpdate.response.enabled !== botRoutineUpdate.request.enabled)
  ) {
    throw new Error("Canonical Bot rev-26 fixtures do not agree.");
  }
  const botMemory = parseAidenRemoteBotMemory(value.botMemory);
  if (!isRecord(value.botMemoryEdit)) throw new Error("Bot memory edit fixture must be an object.");
  assertExactKeys(
    value.botMemoryEdit,
    ["request", "response", "errors"],
    "Bot memory edit fixture",
  );
  if (!Array.isArray(value.botMemoryEdit.errors))
    throw new Error("Bot memory edit fixture errors must be an array.");
  const botMemoryEdit = {
    request: parseAidenRemoteBotMemoryEditRequest(value.botMemoryEdit.request),
    response: parseAidenRemoteBotMemoryEditResponse(value.botMemoryEdit.response),
    errors: value.botMemoryEdit.errors.map((error) => {
      if (!isRecord(error)) throw new Error("Bot memory edit fixture error must be an object.");
      assertExactKeys(error, ["status", "code"], "Bot memory edit fixture error");
      const known = AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS.find(
        (candidate) => candidate.code === error.code && candidate.status === error.status,
      );
      if (!known) throw new Error("Bot memory edit fixture error is not a documented error.");
      return { status: known.status as number, code: known.code as string };
    }),
  };
  const proposalRespondRecord = requestResponseRecord(
    value.botRoutineProposalRespond,
    "Bot routine proposal respond",
  );
  const botRoutineProposalRespond = {
    request: parseAidenRemoteBotRoutineProposalRespondRequest(proposalRespondRecord.request),
    response: parseAidenRemoteBotRoutineProposalRespondResult(proposalRespondRecord.response),
  };
  const botRoutineSuggestions = parseAidenRemoteBotRoutineSuggestionList(
    value.botRoutineSuggestions,
  );
  const botRoutineNotifications = parseAidenRemoteBotRoutineNotificationList(
    value.botRoutineNotifications,
  );
  const botSessionCards = parseAidenRemoteBotSession(value.botSessionCards);
  if (
    botMemoryEdit.request.edit.kind === "replace" &&
    !botMemoryEdit.response.view[botMemoryEdit.request.edit.target].entries.some(
      (entry) =>
        botMemoryEdit.request.edit.kind === "replace" &&
        entry.text === botMemoryEdit.request.edit.text,
    )
  ) {
    throw new Error("Bot memory edit response does not apply the requested edit.");
  }
  if (
    (botRoutineProposalRespond.request.decision === "accept") !==
    (botRoutineProposalRespond.response.status === "accepted")
  ) {
    throw new Error("Bot routine proposal response does not apply the requested decision.");
  }
  const botAvatarUploadRecord = isRecord(value.botAvatarUpload) ? value.botAvatarUpload : null;
  if (!botAvatarUploadRecord) throw new Error("Bot avatar upload fixture must be an object.");
  assertExactKeys(botAvatarUploadRecord, ["request", "response"], "Bot avatar upload fixture");
  const botAvatarUpload: AidenRemoteBotAvatarUploadFixture = {
    request: parseAidenRemoteBotAvatarUploadRequest(botAvatarUploadRecord.request),
    response: parseBotAvatarAsset(botAvatarUploadRecord.response),
  };
  const botAvatarMetadata = parseBotAvatarAsset(value.botAvatarMetadata);
  const taskProgress = parseAidenRemoteChatTaskProgress(
    value.taskProgress,
    "Fixture chat task progress",
  );
  const agentRoster = parseAidenRemoteChatAgentRoster(
    value.agentRoster,
    "Fixture chat agent roster",
  );
  if (!isRecord(value.agentInterrupt)) {
    throw new Error("Agent interrupt fixture must be an object.");
  }
  assertExactKeys(value.agentInterrupt, ["agentId", "response"], "Agent interrupt fixture");
  const agentInterruptResponse = parseAidenRemoteChatAgentRoster(
    value.agentInterrupt.response,
    "Fixture chat agent interrupt roster",
  );
  const interruptedAgentId = value.agentInterrupt.agentId;
  const interruptedBefore = agentRoster.agents.find(
    (agent) => agent.agentId === interruptedAgentId,
  );
  const interruptedAfter = agentInterruptResponse.agents.find(
    (agent) => agent.agentId === interruptedAgentId,
  );
  if (
    !interruptedBefore ||
    !interruptedAfter ||
    agentInterruptResponse.chatId !== agentRoster.chatId ||
    agentInterruptResponse.turnId !== agentRoster.turnId ||
    agentInterruptResponse.epoch !== agentRoster.epoch ||
    agentInterruptResponse.revision <= agentRoster.revision ||
    interruptedAfter.revision <= interruptedBefore.revision ||
    interruptedAfter.state !== "stopped"
  ) {
    throw new Error("Agent interrupt fixture must stop an agent from the fixture roster.");
  }
  const agentInterrupt: AidenRemoteChatAgentInterruptFixture = {
    agentId: interruptedAgentId as string,
    response: agentInterruptResponse,
  };
  const deviceCapabilitiesUpdateRecord = isRecord(value.deviceCapabilitiesUpdate)
    ? value.deviceCapabilitiesUpdate
    : null;
  if (!deviceCapabilitiesUpdateRecord) {
    throw new Error("Device capabilities update fixture must be an object.");
  }
  assertExactKeys(
    deviceCapabilitiesUpdateRecord,
    ["request", "response"],
    "Device capabilities update fixture",
  );
  const deviceCapabilitiesUpdate: AidenRemoteDeviceCapabilitiesUpdateFixture = {
    request: parseAidenRemoteDeviceCapabilitiesUpdateRequest(
      deviceCapabilitiesUpdateRecord.request,
    ),
    response: (() => {
      const response = deviceCapabilitiesUpdateRecord.response;
      if (!isRecord(response)) {
        throw new Error("Device capabilities update response must be an object.");
      }
      assertExactKeys(response, ["capabilities"], "Device capabilities update response");
      return {
        capabilities: parseCapabilityList(response.capabilities, "device capabilities update"),
      };
    })(),
  };
  if (!Array.isArray(value.chatProgressEvents)) {
    throw new Error("Fixture chat progress events must be an array.");
  }
  const chatProgressEvents = value.chatProgressEvents
    .map(parseAidenRemoteStreamEvent)
    .filter((event): event is AidenRemoteStreamEvent => event !== null);
  assertOrderedAidenRemoteEvents(chatProgressEvents);
  const legacyNonNegotiating = parseLegacyNonNegotiatingFixture(value.legacyNonNegotiating, {
    instanceId,
  });

  const canonicalBotId = botSummary.id;
  const canonicalDetails = [botDetail, botCreate.response, botIdentity.response];
  if (
    canonicalDetails.some((detail) => detail.id !== canonicalBotId) ||
    !botList.bots.some((summary) => summary.id === canonicalBotId)
  ) {
    throw new Error("Canonical Bot fixture identities do not agree.");
  }
  const summaryProjections: AidenRemoteBotSummary[] = [botSummary, ...botList.bots, botDetail];
  for (let leftIndex = 0; leftIndex < summaryProjections.length; leftIndex += 1) {
    const left = summaryProjections[leftIndex]!;
    for (let rightIndex = leftIndex + 1; rightIndex < summaryProjections.length; rightIndex += 1) {
      const right = summaryProjections[rightIndex]!;
      if (
        left.id === right.id &&
        left.revision === right.revision &&
        !botSummaryFieldsEqual(left, right)
      ) {
        throw new Error("Same-revision Bot summary, list, and detail projections do not agree.");
      }
    }
  }
  if (
    botCreate.response.name !== botCreate.request.name ||
    botCreate.response.purpose !== botCreate.request.purpose ||
    botCreate.response.instructions !== botCreate.request.instructions ||
    JSON.stringify(botCreate.response.avatar.semantic) !== JSON.stringify(botCreate.request.avatar)
  ) {
    throw new Error("Bot create response does not apply the exact requested identity.");
  }
  if (
    (botIdentity.request.name !== undefined &&
      botIdentity.response.name !== botIdentity.request.name) ||
    (botIdentity.request.purpose !== undefined &&
      botIdentity.response.purpose !== botIdentity.request.purpose) ||
    (botIdentity.request.instructions !== undefined &&
      botIdentity.response.instructions !== botIdentity.request.instructions) ||
    (botIdentity.request.avatar !== undefined &&
      JSON.stringify(botIdentity.response.avatar.semantic) !==
        JSON.stringify(botIdentity.request.avatar))
  ) {
    throw new Error("Bot identity response does not apply the exact requested patch.");
  }
  if (
    botConversation.botId !== canonicalBotId ||
    botConversations.conversations.some(
      (conversation) => !botList.bots.some((bot) => bot.id === conversation.botId),
    ) ||
    (botConversationQuery.botId !== undefined &&
      !botList.bots.some((bot) => bot.id === botConversationQuery.botId)) ||
    botChatCreate.response.botId !== canonicalBotId
  ) {
    throw new Error("Canonical Bot conversation identities do not agree.");
  }
  const matchingConversation = botConversations.conversations.find(
    (conversation) =>
      conversation.chatId === botConversation.chatId &&
      conversation.revision === botConversation.revision,
  );
  if (
    !matchingConversation ||
    JSON.stringify(matchingConversation) !== JSON.stringify(botConversation)
  ) {
    throw new Error("Same-revision Bot conversation and page projections do not agree.");
  }
  if (
    chat.botId !== canonicalBotId ||
    (botChatCreate.request.providerId !== undefined &&
      botChatCreate.response.providerId !== botChatCreate.request.providerId) ||
    (botChatCreate.request.modelId !== undefined &&
      botChatCreate.response.modelId !== botChatCreate.request.modelId)
  ) {
    throw new Error("Canonical Chat response selections or Bot identity do not agree.");
  }
  if (
    botPolicy.botId !== canonicalBotId ||
    botPolicyUpdate.response.botId !== canonicalBotId ||
    botDetail.access.botId !== canonicalBotId ||
    (botPolicy.revision === botDetail.access.revision &&
      !botAccessViewsEqual(botPolicy, botDetail.access))
  ) {
    throw new Error("Canonical Bot policy identities do not agree.");
  }
  if (JSON.stringify(botAvatar) !== JSON.stringify(botDetail.avatar)) {
    throw new Error("Canonical Bot avatar and detail projections do not agree.");
  }
  assertAvailableBotChatModel(
    botChatCreate.request.providerId,
    botChatCreate.request.modelId,
    botCapabilityCatalog,
    "Bot chat create request",
  );
  assertAvailableBotChatModel(
    botChatCreate.response.providerId,
    botChatCreate.response.modelId,
    botCapabilityCatalog,
    "Bot chat create response",
  );
  assertAvailableBotChatModel(
    chat.providerId,
    chat.modelId,
    botCapabilityCatalog,
    "Canonical Bot Chat",
  );
  if (botCreate.request.access?.accessMode === "full") {
    assertAvailableBotChatModel(
      botCreate.request.access.providerId,
      botCreate.request.access.modelId,
      botCapabilityCatalog,
      "Bot create Full Access model",
    );
  }
  if (botPolicyUpdate.request.accessMode === "full") {
    assertAvailableBotChatModel(
      botPolicyUpdate.request.providerId,
      botPolicyUpdate.request.modelId,
      botCapabilityCatalog,
      "Bot policy Full Access model",
    );
  }
  for (const [label, detail] of [
    ["Bot detail", botDetail],
    ["Bot create response", botCreate.response],
    ["Bot identity response", botIdentity.response],
  ] as const) {
    assertAvailableBotChatModel(
      detail.modelSelection?.providerId,
      detail.modelSelection?.modelId,
      botCapabilityCatalog,
      label,
    );
  }
  const responseSelections: Array<readonly [string, AidenRemoteBotCustomSelection | undefined]> = [
    ["Bot detail", botDetail.access.custom],
    ["Bot create response", botCreate.response.access.custom],
    ["Bot identity response", botIdentity.response.access.custom],
    ["Bot policy", botPolicy.custom],
    ["Bot policy update response", botPolicyUpdate.response.custom],
  ];
  for (const [label, selection] of responseSelections) {
    if (selection) {
      validateBotSelectionAgainstCatalog(selection, botCapabilityCatalog, label, false);
    }
  }
  const requestSelections: Array<readonly [string, AidenRemoteBotCustomSelection | undefined]> = [
    [
      "Bot create request",
      botCreate.request.access?.accessMode === "custom"
        ? botCreate.request.access.custom
        : undefined,
    ],
    [
      "Bot policy update request",
      botPolicyUpdate.request.accessMode === "custom" ? botPolicyUpdate.request.custom : undefined,
    ],
  ];
  for (const [label, selection] of requestSelections) {
    if (selection) {
      validateBotSelectionAgainstCatalog(selection, botCapabilityCatalog, label, true);
    }
  }
  for (const [label, revision] of [
    ["Bot create request", botCreate.request.access?.catalogRevision],
    ["Bot policy update request", botPolicyUpdate.request.catalogRevision],
  ] as const) {
    if (revision !== undefined && revision !== botCapabilityCatalog.revision) {
      throw new Error(`${label} does not target the canonical catalog revision.`);
    }
  }
  if (botCreate.request.access) {
    assertBotAccessRequestMatchesView(
      botCreate.request.access,
      botCreate.response.access,
      "Bot create",
    );
  } else if (botCreate.response.access.accessMode !== "full") {
    throw new Error("A Bot created without access must default to Full access.");
  }
  assertBotAccessRequestMatchesView(
    botPolicyUpdate.request,
    botPolicyUpdate.response,
    "Bot policy update",
  );
  if (
    JSON.stringify(botAvatarUpload.response) !== JSON.stringify(botAvatarMetadata) ||
    (botAvatar.asset !== undefined &&
      JSON.stringify(botAvatar.asset) !== JSON.stringify(botAvatarMetadata))
  ) {
    throw new Error("Canonical Bot avatar metadata fixtures do not agree.");
  }
  if (taskProgress.chatId !== chat.id || agentRoster.chatId !== chat.id) {
    throw new Error("Canonical chat progress fixtures must target the canonical Chat.");
  }
  if (taskProgress.epoch !== agentRoster.epoch) {
    throw new Error("Canonical chat progress fixtures must share one projection epoch.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.turnId === "string" &&
    agentRoster.turnId !== undefined &&
    agentRoster.turnId !== value.turnStart.turnId
  ) {
    throw new Error("Canonical agent roster must target the canonical turn.");
  }
  const streamInputRecord = isRecord(value.streamInput) ? value.streamInput : null;
  if (!streamInputRecord) throw new Error("Stream input fixture must be an object.");
  assertExactKeys(streamInputRecord, ["request", "response"], "Stream input fixture");
  const streamInput = {
    request: parseAidenRemoteStreamInputRequest(streamInputRecord.request),
    response: parseAidenRemoteStreamInputResult(streamInputRecord.response),
  };
  if (
    streamInput.response.chatId !== chat.id ||
    streamInput.response.mode !== streamInput.request.mode
  ) {
    throw new Error("Canonical stream input fixture must target the canonical Chat.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.streamId === "string" &&
    streamInput.response.streamId !== value.turnStart.streamId
  ) {
    throw new Error("Canonical stream input fixture must target the canonical stream.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.turnId === "string" &&
    streamInput.response.turnId !== value.turnStart.turnId
  ) {
    throw new Error("Canonical stream input fixture must target the canonical turn.");
  }
  const questionRecord = isRecord(value.question) ? value.question : null;
  if (!questionRecord) throw new Error("Question fixture must be an object.");
  assertExactKeys(
    questionRecord,
    ["pending", "respondRequest", "respondResponse"],
    "Question fixture",
  );
  const question = {
    pending: parseAidenRemotePendingQuestion(questionRecord.pending),
    respondRequest: parseAidenRemoteQuestionRespondRequest(questionRecord.respondRequest),
    respondResponse: parseAidenRemoteQuestionRespondResponse(questionRecord.respondResponse),
  };
  if (question.pending.chatId !== chat.id) {
    throw new Error("Canonical question fixture must target the canonical Chat.");
  }
  if (
    isRecord(value.turnStart) &&
    typeof value.turnStart.streamId === "string" &&
    question.pending.streamId !== value.turnStart.streamId
  ) {
    throw new Error("Canonical question fixture must target the canonical stream.");
  }
  if (question.respondResponse.promptId !== question.pending.promptId) {
    throw new Error("Canonical question fixture must answer the pending prompt.");
  }
  const chatSkills = parseAidenRemoteSkillCatalog(value.chatSkills, "Fixture skill catalog");
  if (chatSkills.skills.length === 0) {
    throw new Error("Canonical skill catalog fixture must list at least one skill.");
  }
  if (
    JSON.stringify(deviceCapabilitiesUpdate.response.capabilities) !==
      JSON.stringify(deviceCapabilities) ||
    !deviceCapabilitiesUpdate.request.accepts.every((capability) =>
      deviceCapabilities.includes(capability),
    )
  ) {
    throw new Error("Device capabilities update fixture must return the canonical device grants.");
  }
  const progressEventTypes = new Set<AidenRemoteEventType>([
    "task_update",
    "agents_update",
    "app_controls_changed",
  ]);
  for (const event of chatProgressEvents) {
    if (event.terminal || !progressEventTypes.has(event.type) || event.streamId !== chat.id) {
      throw new Error(
        "Chat progress events must be nonterminal updates on the canonical Chat channel.",
      );
    }
    if (
      (event.type === "task_update" &&
        JSON.stringify(parseAidenRemoteChatTaskProgress(event.payload, "Chat progress event")) !==
          JSON.stringify(taskProgress)) ||
      (event.type === "agents_update" &&
        JSON.stringify(parseAidenRemoteChatAgentRoster(event.payload, "Chat progress event")) !==
          JSON.stringify(agentRoster))
    ) {
      throw new Error("Chat progress events must carry the canonical projections.");
    }
  }
  if (
    !chatProgressEvents.some((event) => event.type === "task_update") ||
    !chatProgressEvents.some((event) => event.type === "agents_update")
  ) {
    throw new Error("Canonical chat progress events must include task and agent projections.");
  }
  if (!Array.isArray(value.events)) throw new Error("Fixture events must be an array.");
  const events = value.events
    .map(parseAidenRemoteStreamEvent)
    .filter((event): event is AidenRemoteStreamEvent => event !== null);
  assertOrderedAidenRemoteEvents(events);
  if (
    events.some(
      (event) =>
        event.type === "task_update" ||
        event.type === "agents_update" ||
        event.type === "app_controls_changed",
    )
  ) {
    throw new Error("Ordinary turn streams must not carry chat progress projections.");
  }
  const error = parseErrorEnvelopeFixture(value.error, "Fixture error envelope");
  const revision19 =
    contractRevision >= 19 ? parseRevision19Fixture(value, { instanceId, contractRevision }) : {};
  if (value.pairingRequests !== undefined) {
    if (contractRevision < 20)
      throw new Error("Pairing request fixtures require contract revision 20.");
    parsePairingRequestsFixture(value.pairingRequests);
  }
  if (value.phoneRunEvents !== undefined) {
    if (contractRevision < 24) throw new Error("Phone run fixtures require contract revision 24.");
    parseRunEventSequence(value.phoneRunEvents, "Fixture phone run events", "phone");
  }
  if (value.chatFork !== undefined) {
    if (contractRevision < 21) throw new Error("Chat fork fixtures require contract revision 21.");
    parseChatForkFixture(value.chatFork);
  }
  if (value.mobileSimulators !== undefined) {
    if (contractRevision < 26)
      throw new Error("Mobile simulator fixtures require contract revision 26.");
    parseMobileSimulatorsFixture(value.mobileSimulators);
  }
  if (chat.messages.some((message) => message.visuals?.length) && contractRevision < 28) {
    throw new Error("Chat visuals fixtures require contract revision 28.");
  }
  let botAttachments: AidenRemoteBotAttachmentsFixture | undefined;
  if (value.botAttachments !== undefined) {
    if (contractRevision < 33)
      throw new Error("Bot attachment fixtures require contract revision 33.");
    botAttachments = parseBotAttachmentsFixture(value.botAttachments);
  }
  let botActivity: AidenRemoteBotActivityFixture | undefined;
  if (value.botActivity !== undefined) {
    if (contractRevision < 30)
      throw new Error("Bot activity fixtures require contract revision 30.");
    botActivity = parseBotActivityFixture(value.botActivity);
  }
  let botHandoffs: AidenRemoteBotHandoffsFixture | undefined;
  if (value.botHandoffs !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION) {
      throw new Error(
        `Bot hand-off fixtures require contract revision ${AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION}.`,
      );
    }
    botHandoffs = parseBotHandoffsFixture(value.botHandoffs);
  }
  let botIssues: AidenRemoteBotIssuesFixture | undefined;
  if (value.botIssues !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION) {
      throw new Error(
        `Bot issue fixtures require contract revision ${AIDEN_REMOTE_BOT_ISSUES_CONTRACT_REVISION}.`,
      );
    }
    botIssues = parseBotIssuesFixture(value.botIssues);
  }
  let scheduleCards: AidenRemoteScheduleCardsFixture | undefined;
  if (value.scheduleCards !== undefined) {
    if (contractRevision < AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION) {
      throw new Error(
        `Schedule card fixtures require contract revision ${AIDEN_REMOTE_SCHEDULE_CARDS_CONTRACT_REVISION}.`,
      );
    }
    scheduleCards = parseScheduleCardsFixture(value.scheduleCards);
  }
  let botImages: AidenRemoteBotImagesFixture | undefined;
  if (value.botImages !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION) {
      throw new Error(
        `Bot image fixtures require contract revision ${AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION}.`,
      );
    }
    botImages = parseBotImagesFixture(value.botImages);
  }
  let browserRecordings: AidenRemoteBrowserRecordingsFixture | undefined;
  if (value.browserRecordings !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION) {
      throw new Error(
        `Browser recording fixtures require contract revision ${AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION}.`,
      );
    }
    browserRecordings = parseBrowserRecordingsFixture(value.browserRecordings);
  }
  let spending: AidenRemoteSpendingFixture | undefined;
  if (value.spending !== undefined) {
    if (contractRevision < AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION) {
      throw new Error(
        `Spending fixtures require contract revision ${AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION}.`,
      );
    }
    spending = parseSpendingFixture(value.spending);
  }
  let backgroundJobs: AidenRemoteBackgroundJobsFixture | undefined;
  if (value.backgroundJobs !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION) {
      throw new Error(
        `Background job fixtures require contract revision ${AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION}.`,
      );
    }
    backgroundJobs = parseBackgroundJobsFixture(value.backgroundJobs);
  }
  let rawUploads: AidenRemoteRawUploadsFixture | undefined;
  if (value.rawUploads !== undefined) {
    if (contractRevision < AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION) {
      throw new Error(
        `Raw upload fixtures require contract revision ${AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION}.`,
      );
    }
    rawUploads = parseRawUploadsFixture(value.rawUploads);
  }
  let chatNewWorktree: AidenRemoteChatNewWorktreeFixture | undefined;
  if (value.chatNewWorktree !== undefined) {
    if (contractRevision < AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION) {
      throw new Error(
        `New worktree fixtures require contract revision ${AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION}.`,
      );
    }
    chatNewWorktree = parseChatNewWorktreeFixture(value.chatNewWorktree);
  }
  let continueInNewChat: AidenRemoteContinueInNewChatFixture | undefined;
  if (value.continueInNewChat !== undefined) {
    if (contractRevision < AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION) {
      throw new Error(
        `Continue in a new chat fixtures require contract revision ${AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION}.`,
      );
    }
    continueInNewChat = parseContinueInNewChatFixture(value.continueInNewChat);
  }
  let streamRecovery: AidenRemoteStreamRecoveryFixture | undefined;
  if (value.streamRecovery !== undefined) {
    if (contractRevision < AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION) {
      throw new Error(
        `Stream recovery fixtures require contract revision ${AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION}.`,
      );
    }
    streamRecovery = parseStreamRecoveryFixture(value.streamRecovery);
  }
  let agentSlider: AidenRemoteAgentSliderFixture | undefined;
  if (value.agentSlider !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION) {
      throw new Error(
        `Agent Slider fixtures require contract revision ${AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION}.`,
      );
    }
    agentSlider = parseAgentSliderFixture(value.agentSlider);
  }
  let phoneDirection: AidenRemotePhoneDirectionFixture | undefined;
  if (value.phoneDirection !== undefined) {
    if (contractRevision < AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION) {
      throw new Error(
        `Phone direction fixtures require contract revision ${AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION}.`,
      );
    }
    phoneDirection = parseAidenRemotePhoneDirectionFixture(value.phoneDirection);
  }
  let liveVoice: AidenRemoteLiveVoiceFixture | undefined;
  if (value.liveVoice !== undefined) {
    if (contractRevision < AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION) {
      throw new Error(
        `Live voice fixtures require contract revision ${AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION}.`,
      );
    }
    liveVoice = parseLiveVoiceFixture(value.liveVoice);
  }
  let agentWorktrees: AidenRemoteAgentWorktreesFixture | undefined;
  if (value.agentWorktrees !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION) {
      throw new Error(
        `Agent worktree fixtures require contract revision ${AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION}.`,
      );
    }
    agentWorktrees = parseAgentWorktreesFixture(value.agentWorktrees);
  }
  let agentBackground: AidenRemoteAgentBackgroundFixture | undefined;
  if (value.agentBackground !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION) {
      throw new Error(
        `Agent background fixtures require contract revision ${AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION}.`,
      );
    }
    agentBackground = parseAgentBackgroundFixture(value.agentBackground);
  }
  let agentControl: AidenRemoteAgentControlFixture | undefined;
  if (value.agentControl !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION) {
      throw new Error(
        `Agent control fixtures require contract revision ${AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION}.`,
      );
    }
    agentControl = parseAgentControlFixture(value.agentControl);
  }
  let agentQuestions: AidenRemoteAgentQuestionsFixture | undefined;
  if (value.agentQuestions !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION) {
      throw new Error(
        `Agent questions fixtures require contract revision ${AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION}.`,
      );
    }
    agentQuestions = parseAgentQuestionsFixture(value.agentQuestions);
  }
  let agentAcceptance: AidenRemoteAgentAcceptanceFixture | undefined;
  if (value.agentAcceptance !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION) {
      throw new Error(
        `Agent acceptance fixtures require contract revision ${AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION}.`,
      );
    }
    agentAcceptance = parseAgentAcceptanceFixture(value.agentAcceptance);
  }
  let agentCustom: AidenRemoteAgentCustomFixture | undefined;
  if (value.agentCustom !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION) {
      throw new Error(
        `Agent custom fixtures require contract revision ${AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION}.`,
      );
    }
    agentCustom = parseAgentCustomFixture(value.agentCustom);
  }
  let agentUsage: AidenRemoteAgentUsageFixture | undefined;
  if (value.agentUsage !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION) {
      throw new Error(
        `Agent usage fixtures require contract revision ${AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION}.`,
      );
    }
    agentUsage = parseAgentUsageFixture(value.agentUsage);
  }
  let agentWatchdog: AidenRemoteAgentWatchdogFixture | undefined;
  if (value.agentWatchdog !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION) {
      throw new Error(
        `Agent watchdog fixtures require contract revision ${AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION}.`,
      );
    }
    agentWatchdog = parseAgentWatchdogFixture(value.agentWatchdog);
  }
  let agentWorkflows: AidenRemoteAgentWorkflowsFixture | undefined;
  if (value.agentWorkflows !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION) {
      throw new Error(
        `Agent workflows fixtures require contract revision ${AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION}.`,
      );
    }
    agentWorkflows = parseAgentWorkflowsFixture(value.agentWorkflows);
  }
  let agentWorkflowResume: AidenRemoteAgentWorkflowResumeFixture | undefined;
  if (value.agentWorkflowResume !== undefined) {
    if (contractRevision < AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CONTRACT_REVISION) {
      throw new Error(
        `Agent workflow resume fixtures require contract revision ${AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CONTRACT_REVISION}.`,
      );
    }
    agentWorkflowResume = parseAgentWorkflowResumeFixture(value.agentWorkflowResume);
  }
  let seamlessSync: AidenRemoteSeamlessSyncFixture | undefined;
  if (value.seamlessSync !== undefined) {
    if (contractRevision < AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION) {
      throw new Error(
        `Seamless sync fixtures require contract revision ${AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION}.`,
      );
    }
    seamlessSync = parseAidenRemoteSeamlessSyncFixture(value.seamlessSync);
  }
  if (value.appProposals !== undefined) {
    if (contractRevision < AIDEN_REMOTE_APP_PROPOSALS_CONTRACT_REVISION) {
      throw new Error(
        `App proposals fixtures require contract revision ${AIDEN_REMOTE_APP_PROPOSALS_CONTRACT_REVISION}.`,
      );
    }
    if (!isRecord(value.appProposals)) {
      throw new Error("App proposals fixture must be an object.");
    }
  }
  let voiceInput: AidenRemoteVoiceInputFixture | undefined;
  if (value.voiceInput !== undefined) {
    if (contractRevision < AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION) {
      throw new Error(
        `Voice input fixtures require contract revision ${AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION}.`,
      );
    }
    voiceInput = parseVoiceInputFixture(value.voiceInput);
  }
  let stoppedSteps: AidenRemoteStoppedStepsFixture | undefined;
  if (value.stoppedSteps !== undefined) {
    if (contractRevision < AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION) {
      throw new Error(
        `Stopped step fixtures require contract revision ${AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION}.`,
      );
    }
    stoppedSteps = parseStoppedStepsFixture(value.stoppedSteps);
  }
  let backgroundJobsChatSettled: AidenRemoteBackgroundJobsChatSettledFixture | undefined;
  if (value.backgroundJobsChatSettled !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION) {
      throw new Error(
        `Chat-settled background job fixtures require contract revision ${AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION}.`,
      );
    }
    backgroundJobsChatSettled = parseBackgroundJobsChatSettledFixture(
      value.backgroundJobsChatSettled,
    );
  }
  let botAllowed: AidenRemoteBotAllowedFixture | undefined;
  if (value.botAllowed !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_ALLOWED_CONTRACT_REVISION)
      throw new Error("Bot allowed fixtures require revision 57.");
    botAllowed = parseBotAllowedFixture(value.botAllowed);
  }
  let botPlans: AidenRemoteBotPlansFixture | undefined;
  if (value.botPlans !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_PLANS_CONTRACT_REVISION)
      throw new Error("Bot plan fixtures require revision 56.");
    botPlans = parseBotPlansFixture(value.botPlans);
  }
  let botAccessRequests: AidenRemoteBotAccessRequestsFixture | undefined;
  if (value.botAccessRequests !== undefined) {
    if (contractRevision < AIDEN_REMOTE_BOT_ACCESS_REQUESTS_CONTRACT_REVISION)
      throw new Error("Bot access fixtures require revision 55.");
    botAccessRequests = parseBotAccessRequestsFixture(value.botAccessRequests);
  }
  if (value.peerRouteAdvertisement !== undefined) {
    if (contractRevision < 31 || !isRecord(value.peerRouteAdvertisement))
      throw new Error("Peer routes require contract revision 31.");
    const advertisement = value.peerRouteAdvertisement;
    if (
      advertisement.feature !== "peer-routes-v1" ||
      !Array.isArray(advertisement.routes) ||
      advertisement.routes.length > 2
    )
      throw new Error("Invalid peer route advertisement.");
    for (const route of advertisement.routes) {
      if (!isRecord(route)) throw new Error("Invalid peer route.");
      const endpoint = requiredString(route, "endpoint");
      assertAidenRemoteEndpoint(endpoint);
      if (
        !new URL(endpoint).hostname.endsWith(".ts.net") ||
        !/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(requiredString(route, "serverSpkiSha256"))
      )
        throw new Error("Invalid synthetic peer route trust.");
    }
  }
  assertNoForbiddenWireKeys(value);
  return {
    ...value,
    contractRevision,
    ...(value.botMessagingDetail === undefined
      ? {}
      : { botMessagingDetail: parseAidenRemoteBotDetail(value.botMessagingDetail) }),
    ...(value.botMessagingPatch === undefined
      ? {}
      : {
          botMessagingPatch: parseAidenRemoteBotIdentityPatchRequest(value.botMessagingPatch, {
            allowBotMessaging: true,
          }),
        }),
    ...(value.botMessagingSettings === undefined
      ? {}
      : { botMessagingSettings: parseAidenRemoteBotMessagingSettings(value.botMessagingSettings) }),
    ...(value.botMessageNotification === undefined
      ? {}
      : {
          botMessageNotification: parseAidenRemoteBotRoutineNotificationList({
            notifications: [value.botMessageNotification],
            now: botRoutineNotifications.now,
          }).notifications[0]!,
        }),
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    generated: false,
    notice: fixtureNotice,
    capabilities,
    health: { ok: true, protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION },
    pairingBootstrap: pairingBootstrap as unknown as AidenRemoteContractFixture["pairingBootstrap"],
    pairingExchange: {
      ...(pairingExchange as unknown as AidenRemoteContractFixture["pairingExchange"]),
      capabilities: exchangeCapabilities,
    },
    server: {
      ...(server as unknown as AidenRemoteContractFixture["server"]),
      capabilities: deviceCapabilities,
      serverCapabilities,
      features: serverFeatures,
      ...(serverHost ? { host: serverHost } : {}),
    },
    chatSummaries,
    workspaces: value.workspaces,
    browser: value.browser,
    chat,
    turnStart: value.turnStart,
    streamStatus: value.streamStatus,
    streamApproval: value.streamApproval,
    streamInput,
    question,
    chatSkills,
    fileIndex: value.fileIndex,
    fileDocument: value.fileDocument,
    git: value.git,
    scheduledTask: value.scheduledTask,
    scheduleSettings: value.scheduleSettings,
    scheduleRunAccepted: value.scheduleRunAccepted,
    scheduleRun: value.scheduleRun,
    scheduleRunNotification: value.scheduleRunNotification,
    speechStatus: value.speechStatus,
    speechTranscription: value.speechTranscription,
    botSummary,
    botList,
    botDetail,
    botAvatar,
    botCreate,
    botIdentity,
    botConversation,
    botConversations,
    botConversationQuery,
    botChatCreate,
    botCapabilityCatalog,
    botPolicy,
    botPolicyUpdate,
    botSession,
    botSessionNeedsModel,
    botSessionEvents,
    botSessionSend,
    botSessionResume,
    botSessionDismiss,
    botSessionQuestionAnswer,
    botRoutines,
    botRoutineCreate,
    botRoutineUpdate,
    botConnectionRequest,
    botPresets,
    botPresetCreate,
    botMemory,
    botMemoryEdit,
    botRoutineProposalRespond,
    botRoutineSuggestions,
    botRoutineNotifications,
    botSessionCards,
    botAvatarUpload,
    botAvatarMetadata,
    taskProgress,
    agentRoster,
    agentInterrupt,
    deviceCapabilitiesUpdate,
    chatProgressEvents,
    legacyNonNegotiating,
    events,
    error,
    ...revision19,
    ...(botActivity ? { botActivity } : {}),
    ...(botAttachments ? { botAttachments } : {}),
    ...(botHandoffs ? { botHandoffs } : {}),
    ...(botAccessRequests ? { botAccessRequests } : {}),
    ...(botPlans ? { botPlans } : {}),
    ...(botAllowed ? { botAllowed } : {}),
    ...(botIssues ? { botIssues } : {}),
    ...(scheduleCards ? { scheduleCards } : {}),
    ...(botImages ? { botImages } : {}),
    ...(browserRecordings ? { browserRecordings } : {}),
    ...(spending ? { spending } : {}),
    ...(backgroundJobs ? { backgroundJobs } : {}),
    ...(rawUploads ? { rawUploads } : {}),
    ...(chatNewWorktree ? { chatNewWorktree } : {}),
    ...(voiceInput ? { voiceInput } : {}),
    ...(stoppedSteps ? { stoppedSteps } : {}),
    ...(backgroundJobsChatSettled ? { backgroundJobsChatSettled } : {}),
    ...(continueInNewChat ? { continueInNewChat } : {}),
    ...(streamRecovery ? { streamRecovery } : {}),
    ...(agentSlider ? { agentSlider } : {}),
    ...(phoneDirection ? { phoneDirection } : {}),
    ...(liveVoice ? { liveVoice } : {}),
    ...(agentWorktrees ? { agentWorktrees } : {}),
    ...(agentBackground ? { agentBackground } : {}),
    ...(agentControl ? { agentControl } : {}),
    ...(agentQuestions ? { agentQuestions } : {}),
    ...(agentAcceptance ? { agentAcceptance } : {}),
    ...(agentCustom ? { agentCustom } : {}),
    ...(agentUsage ? { agentUsage } : {}),
    ...(agentWatchdog ? { agentWatchdog } : {}),
    ...(agentWorkflows ? { agentWorkflows } : {}),
    ...(agentWorkflowResume ? { agentWorkflowResume } : {}),
    ...(seamlessSync ? { seamlessSync } : {}),
  };
}

export interface AidenRemoteLiveVoiceFixture {
  capability: (typeof AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES)[number];
  status: AidenRemoteLiveVoiceStatus;
  statusUnavailable: AidenRemoteLiveVoiceStatus;
  start: AidenRemoteLiveVoiceStartResponse;
  events: AidenRemoteLiveVoiceEvent[];
}

function parseLiveVoiceFixture(value: unknown): AidenRemoteLiveVoiceFixture {
  const section = requiredFixtureRecord(value, "Live voice fixture", [
    "capability",
    "status",
    "statusUnavailable",
    "start",
    "events",
  ]);
  if (section.capability !== AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES[0])
    throw new Error("Live voice fixture must name live:voice.");
  const status = parseAidenRemoteLiveVoiceStatus(section.status);
  const statusUnavailable = parseAidenRemoteLiveVoiceStatus(section.statusUnavailable);
  if (!status.available || statusUnavailable.available)
    throw new Error("Live voice fixture needs one available and one unavailable status.");
  if (!Array.isArray(section.events) || section.events.length === 0)
    throw new Error("Live voice fixture events must be a list.");
  const events = section.events.map((event) => parseAidenRemoteLiveVoiceEvent(event));
  if (events[0]?.type !== "ready" || events[events.length - 1]?.type !== "ended")
    throw new Error("Live voice fixture events run from ready to ended.");
  return {
    capability: AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES[0],
    status,
    statusUnavailable,
    start: parseAidenRemoteLiveVoiceStartResponse(section.start),
    events,
  };
}

export interface AidenRemoteAgentSliderFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES)[number];
  /** A `GET /models` body carrying the slider. */
  models: {
    providers: unknown[];
    defaults: Record<string, string>;
    agentSlider: AidenRemoteAgentSlider;
  };
  /**
   * The `POST /chats/{chatId}/turns` body a ready stop sends: exactly its
   * provider, model and level, with `saveSelection` so the host keeps it.
   */
  turnRequest: {
    text: string;
    providerId: string;
    modelId: string;
    thinkingLevel?: GenerationThinkingLevel;
    saveSelection: true;
  };
  /** The chat afterwards: the stop's selection saved as the chat's own. */
  chat: AidenRemoteChatProjection;
}

function parseAgentSliderFixture(value: unknown): AidenRemoteAgentSliderFixture {
  const section = requiredFixtureRecord(value, "Agent Slider fixture", [
    "capability",
    "models",
    "turnRequest",
    "chat",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES[0]) {
    throw new Error("Agent Slider fixture must name chat:agent-slider.");
  }
  const models = requiredFixtureRecord(section.models, "Agent Slider models", [
    "providers",
    "defaults",
    "agentSlider",
  ]);
  if (!Array.isArray(models.providers) || !isRecord(models.defaults)) {
    throw new Error("Agent Slider models must carry providers and defaults.");
  }
  const agentSlider = parseAidenRemoteAgentSlider(
    models.agentSlider,
    "Agent Slider models agentSlider",
  );
  const turn = requiredFixtureRecord(
    section.turnRequest,
    "Agent Slider turnRequest",
    ["text", "providerId", "modelId", "saveSelection"],
    ["thinkingLevel"],
  );
  if (turn.saveSelection !== true)
    throw new Error("Agent Slider turnRequest saves its stop with saveSelection true.");
  const chat = parseAidenRemoteChatProjection(section.chat, "Agent Slider chat");
  const sent = agentSlider.stops.find(
    (stop) =>
      stop.availability === "ready" &&
      stop.providerId === turn.providerId &&
      stop.modelId === turn.modelId &&
      stop.thinkingLevel === turn.thinkingLevel,
  );
  if (!sent)
    throw new Error("Agent Slider turnRequest must send exactly a ready stop's selection.");
  if (
    chat.providerId !== sent.providerId ||
    chat.modelId !== sent.modelId ||
    chat.thinkingLevel !== sent.thinkingLevel
  ) {
    throw new Error("Agent Slider chat must carry the sent stop's selection.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_SLIDER_CAPABILITIES[0],
    models: models as AidenRemoteAgentSliderFixture["models"],
    turnRequest: turn as AidenRemoteAgentSliderFixture["turnRequest"],
    chat,
  };
}

export interface AidenRemoteAgentWorktreesFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWorktreesFixture(value: unknown): AidenRemoteAgentWorktreesFixture {
  const section = requiredFixtureRecord(value, "Agent worktrees fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES[0]) {
    throw new Error("Agent worktrees fixture must name agents:worktrees.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent worktrees fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.worktree !== undefined)
  ) {
    throw new Error("Agent worktrees fixture must include at least one agent worktree summary.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentBackgroundFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentBackgroundFixture(value: unknown): AidenRemoteAgentBackgroundFixture {
  const section = requiredFixtureRecord(value, "Agent background fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES[0]) {
    throw new Error("Agent background fixture must name agents:background-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent background fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.execution === "background")
  ) {
    throw new Error("Agent background fixture must include at least one background agent.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentControlFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES)[number];
  steerRequest: AidenRemoteAgentSteerRequest;
  discardWorktreeRequest: AidenRemoteAgentDiscardWorktreeRequest;
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentControlFixture(value: unknown): AidenRemoteAgentControlFixture {
  const section = requiredFixtureRecord(value, "Agent control fixture", [
    "capability",
    "steerRequest",
    "discardWorktreeRequest",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES[0]) {
    throw new Error("Agent control fixture must name agents:control-v1.");
  }
  const steerRequest = parseAidenRemoteAgentSteerRequest(
    section.steerRequest,
    "Agent control fixture steerRequest",
  );
  const discardWorktreeRequest = parseAidenRemoteAgentDiscardWorktreeRequest(
    section.discardWorktreeRequest,
    "Agent control fixture discardWorktreeRequest",
  );
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent control fixture roster",
  );
  if (agentRoster.availability !== "ready" || agentRoster.agents.length === 0) {
    throw new Error("Agent control fixture roster must be ready with at least one agent.");
  }
  return {
    capability: AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES[0],
    steerRequest,
    discardWorktreeRequest,
    agentRoster,
  };
}

export interface AidenRemoteAgentQuestionsFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES)[number];
  answerRequest: AidenRemoteAgentQuestionAnswerRequest;
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentQuestionsFixture(value: unknown): AidenRemoteAgentQuestionsFixture {
  const section = requiredFixtureRecord(value, "Agent questions fixture", [
    "capability",
    "answerRequest",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES[0]) {
    throw new Error("Agent questions fixture must name agents:questions-v1.");
  }
  const answerRequest = parseAidenRemoteAgentQuestionAnswerRequest(
    section.answerRequest,
    "Agent questions fixture answerRequest",
  );
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent questions fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.pendingQuestion !== undefined)
  ) {
    throw new Error(
      "Agent questions fixture roster must be ready with at least one agent carrying pendingQuestion.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES[0],
    answerRequest,
    agentRoster,
  };
}

export interface AidenRemoteAgentAcceptanceFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentAcceptanceFixture(value: unknown): AidenRemoteAgentAcceptanceFixture {
  const section = requiredFixtureRecord(value, "Agent acceptance fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES[0]) {
    throw new Error("Agent acceptance fixture must name agents:acceptance-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent acceptance fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) =>
        agent.acceptanceStatus !== undefined && agent.milestones?.includes("verifying") === true,
    )
  ) {
    throw new Error(
      "Agent acceptance fixture roster must be ready with at least one agent carrying acceptanceStatus and verifying milestone.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentCustomFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentCustomFixture(value: unknown): AidenRemoteAgentCustomFixture {
  const section = requiredFixtureRecord(value, "Agent custom fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES[0]) {
    throw new Error("Agent custom fixture must name agents:custom-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent custom fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => typeof agent.agentName === "string")
  ) {
    throw new Error(
      "Agent custom fixture roster must be ready with at least one agent carrying agentName.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentUsageFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentUsageFixture(value: unknown): AidenRemoteAgentUsageFixture {
  const section = requiredFixtureRecord(value, "Agent usage fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES[0]) {
    throw new Error("Agent usage fixture must name agents:usage-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent usage fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) => agent.usage !== undefined && typeof agent.modelLabel === "string",
    )
  ) {
    throw new Error(
      "Agent usage fixture roster must be ready with at least one agent carrying modelLabel and usage.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentWatchdogFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWatchdogFixture(value: unknown): AidenRemoteAgentWatchdogFixture {
  const section = requiredFixtureRecord(value, "Agent watchdog fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES[0]) {
    throw new Error("Agent watchdog fixture must name agents:watchdog-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent watchdog fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some((agent) => agent.watchdogStatus !== undefined)
  ) {
    throw new Error(
      "Agent watchdog fixture roster must be ready with at least one agent carrying watchdogStatus.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentWorkflowsFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWorkflowsFixture(value: unknown): AidenRemoteAgentWorkflowsFixture {
  const section = requiredFixtureRecord(value, "Agent workflows fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES[0]) {
    throw new Error("Agent workflows fixture must name agents:workflows-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent workflows fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) =>
        agent.workflow !== undefined &&
        agent.milestones?.some(
          (milestone) =>
            milestone === "workflow_started" ||
            milestone === "stage_completed" ||
            milestone === "lane_blocked" ||
            milestone === "stage_skipped",
        ) === true,
    )
  ) {
    throw new Error(
      "Agent workflows fixture roster must be ready with at least one agent carrying workflow metadata and a workflow milestone.",
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteAgentWorkflowResumeFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

function parseAgentWorkflowResumeFixture(value: unknown): AidenRemoteAgentWorkflowResumeFixture {
  const section = requiredFixtureRecord(value, "Agent workflow resume fixture", [
    "capability",
    "agentRoster",
  ]);
  if (section.capability !== AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES[0]) {
    throw new Error("Agent workflow resume fixture must name agents:workflow-resume-v1.");
  }
  const agentRoster = parseAidenRemoteChatAgentRoster(
    section.agentRoster,
    "Agent workflow resume fixture roster",
  );
  if (
    agentRoster.availability !== "ready" ||
    !agentRoster.agents.some(
      (agent) =>
        agent.workflow !== undefined &&
        agent.canResumeWorkflow === true &&
        agent.milestones?.includes("stage_reused") === true,
    )
  ) {
    throw new Error(
      'Agent workflow resume fixture roster must be ready with at least one agent carrying workflow metadata, canResumeWorkflow: true, and the "stage_reused" milestone.',
    );
  }
  return {
    capability: AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES[0],
    agentRoster,
  };
}

export interface AidenRemoteStreamRecoveryFixture {
  capability: (typeof AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES)[number];
  gapEvents: AidenRemoteStreamEvent[];
  legacyGapSnapshot: AidenRemoteStreamEvent;
  resetEvents: AidenRemoteStreamEvent[];
}

function parseStreamRecoveryFixture(value: unknown): AidenRemoteStreamRecoveryFixture {
  const section = requiredFixtureRecord(value, "Stream recovery fixture", [
    "capability",
    "gapEvents",
    "legacyGapSnapshot",
    "resetEvents",
  ]);
  if (section.capability !== AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES[0]) {
    throw new Error("Stream recovery fixture must name stream:snapshot-reasons.");
  }
  const parseSequence = (rawList: unknown, label: string): AidenRemoteStreamEvent[] => {
    if (!Array.isArray(rawList) || rawList.length < 2) {
      throw new Error(`${label} must be a non-empty event sequence.`);
    }
    const parsed = rawList.map((entry) => {
      const event = parseAidenRemoteStreamEvent(entry);
      if (!event) throw new Error(`${label} must contain known stream events.`);
      return event;
    });
    assertOrderedAidenRemoteEvents(parsed);
    return parsed;
  };
  const gapEvents = parseSequence(section.gapEvents, "Stream recovery gapEvents");
  if (
    gapEvents[0]?.type !== "snapshot" ||
    gapEvents[0].payload.reason !== "gap" ||
    gapEvents[0].sequence <= 1 ||
    !gapEvents[gapEvents.length - 1]?.terminal
  ) {
    throw new Error(
      "Stream recovery gapEvents must start with a lagging gap snapshot and end terminally.",
    );
  }
  const legacyGapSnapshot = parseAidenRemoteStreamEvent(section.legacyGapSnapshot);
  if (
    !legacyGapSnapshot ||
    legacyGapSnapshot.type !== "snapshot" ||
    "reason" in legacyGapSnapshot.payload ||
    legacyGapSnapshot.streamId !== gapEvents[0].streamId ||
    legacyGapSnapshot.sequence !== gapEvents[0].sequence ||
    legacyGapSnapshot.payload.nextSequence !== gapEvents[0].payload.nextSequence
  ) {
    throw new Error("Stream recovery legacyGapSnapshot must omit reason for the same boundary.");
  }
  const resetEvents = parseSequence(section.resetEvents, "Stream recovery resetEvents");
  const resetSnapshot = resetEvents.find((event) => event.type === "snapshot");
  if (
    !resetSnapshot ||
    resetSnapshot.payload.reason !== "reset" ||
    resetEvents[0]?.sequence !== 1 ||
    !resetEvents[resetEvents.length - 1]?.terminal
  ) {
    throw new Error(
      "Stream recovery resetEvents must contain a contiguous provider reset snapshot and end terminally.",
    );
  }
  return {
    capability: AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES[0],
    gapEvents,
    legacyGapSnapshot,
    resetEvents,
  };
}

/**
 * Revision 62 fixture: a timeline the person stopped, with a step cancelled
 * earlier for another reason. Every client must read `stoppedStepIds` as
 * "stopped" and `issueStepIds` as issues.
 */
export interface AidenRemoteStoppedStepsFixture {
  timeline: GenerationTimeline;
  stoppedStepIds: string[];
  issueStepIds: string[];
}

function parseStoppedStepsFixture(value: unknown): AidenRemoteStoppedStepsFixture {
  if (!isRecord(value)) throw new Error("Stopped step fixture must be an object.");
  assertExactKeys(value, ["timeline", "stoppedStepIds", "issueStepIds"], "Stopped step fixture");
  const timeline = parseGenerationTimeline(value.timeline);
  if (!timeline) throw new Error("Stopped step fixture timeline must be a valid timeline.");
  const ids = (field: "stoppedStepIds" | "issueStepIds") => {
    const list = value[field];
    if (!Array.isArray(list) || !list.every((id) => typeof id === "string")) {
      throw new Error(`Stopped step fixture ${field} must be strings.`);
    }
    return list as string[];
  };
  const stoppedStepIds = ids("stoppedStepIds");
  const issueStepIds = ids("issueStepIds");
  const named = new Set(timeline.claimCheck?.stepIds ?? []);
  const stopped: string[] = [];
  const issues: string[] = [];
  for (const step of timeline.steps) {
    if (step.kind !== "tool") continue;
    if (step.status === "cancelled" && step.stoppedByUser === true && !named.has(step.id))
      stopped.push(step.id);
    else if (step.status === "failed" || step.status === "blocked" || step.status === "cancelled")
      issues.push(step.id);
  }
  const same = (left: string[], right: string[]) =>
    left.length === right.length && left.every((id, index) => id === right[index]);
  if (!same(stopped, stoppedStepIds) || !same(issues, issueStepIds)) {
    throw new Error("Stopped step fixture marks different steps than the parser.");
  }
  return { timeline, stoppedStepIds, issueStepIds };
}

/** Revision 60 fixture: the chat as sent, and which of its messages read as "By voice". */
export interface AidenRemoteVoiceInputFixture {
  chat: AidenRemoteChatProjection;
  voiceMessageIds: string[];
}

function parseVoiceInputFixture(value: unknown): AidenRemoteVoiceInputFixture {
  if (!isRecord(value)) throw new Error("Voice input fixture must be an object.");
  assertExactKeys(value, ["chat", "voiceMessageIds"], "Voice input fixture");
  const chat = parseAidenRemoteChatProjection(value.chat, "Voice input chat");
  if (
    !Array.isArray(value.voiceMessageIds) ||
    !value.voiceMessageIds.every((id) => typeof id === "string")
  ) {
    throw new Error("Voice input fixture voiceMessageIds must be strings.");
  }
  const expected = value.voiceMessageIds as string[];
  const marked = chat.messages
    .filter((message) => message.inputSource === "voice")
    .map((message) => message.id);
  if (marked.length !== expected.length || marked.some((id, index) => id !== expected[index])) {
    throw new Error("Voice input fixture marks different messages than the parser.");
  }
  return { chat, voiceMessageIds: expected };
}

export interface AidenRemoteContinueInNewChatFixture {
  capability: (typeof AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES)[number];
  /** The refusal a device holding the capability hears. */
  refused: AidenRemoteErrorEnvelope;
  /** The same refusal to a device without it: the plain sentence, no details. */
  plainRefusal: AidenRemoteErrorEnvelope;
  request: { continueIn: { workspaceId: string } };
  response: AidenRemoteChatForkResult;
}

function parseContinueInNewChatFixture(value: unknown): AidenRemoteContinueInNewChatFixture {
  const section = requiredFixtureRecord(value, "Continue in a new chat fixture", [
    "capability",
    "refused",
    "plainRefusal",
    "request",
    "response",
  ]);
  if (section.capability !== AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES[0]) {
    throw new Error("Continue in a new chat fixture must name chat:continue-in-new-chat.");
  }
  const refused = parseErrorEnvelopeFixture(section.refused, "Continue in a new chat refused");
  const plainRefusal = parseErrorEnvelopeFixture(
    section.plainRefusal,
    "Continue in a new chat plainRefusal",
  );
  for (const [label, envelope] of [
    ["refused", refused],
    ["plainRefusal", plainRefusal],
  ] as const) {
    if (envelope.error.code !== "workspace_unavailable")
      throw new Error(`Continue in a new chat ${label} must be workspace_unavailable.`);
    if (PATH_LIKE.test(envelope.error.message))
      throw new Error(`Continue in a new chat ${label} must not name a path.`);
  }
  if (!refused.error.details?.reason || refused.error.details.canContinueInNewChat === undefined) {
    throw new Error("Continue in a new chat refused must carry reason and canContinueInNewChat.");
  }
  if (plainRefusal.error.details !== undefined)
    throw new Error("Continue in a new chat plainRefusal must carry no details.");
  if (plainRefusal.error.message !== refused.error.message) {
    throw new Error(
      "Continue in a new chat refusals must say the same sentence with and without details.",
    );
  }
  const request = requiredFixtureRecord(section.request, "Continue in a new chat request", [
    "continueIn",
  ]);
  const continueIn = requiredFixtureRecord(
    request.continueIn,
    "Continue in a new chat request continueIn",
    ["workspaceId"],
  );
  const workspaceId = boundedText(
    continueIn.workspaceId,
    "Continue in a new chat request workspaceId",
    128,
  );
  if (!REMOTE_SAFE_ID.test(workspaceId))
    throw new Error("Continue in a new chat request workspaceId is invalid.");
  const response = parseAidenRemoteChatForkResult(
    section.response,
    "Continue in a new chat response",
  );
  if (response.prefill) throw new Error("Continue in a new chat response carries no prefill.");
  if (response.chat.workspaceId !== workspaceId)
    throw new Error("Continue in a new chat response must be in the chosen workspace.");
  const lineage = response.chat.forkedFrom;
  if (!lineage || lineage.position !== "after" || lineage.summary) {
    throw new Error(
      "Continue in a new chat response must fork after the newest reply, without a summary.",
    );
  }
  if (lineage.chatId === response.chat.id)
    throw new Error("Continue in a new chat response must be a new chat.");
  return {
    capability: AIDEN_REMOTE_CHAT_CONTINUE_CAPABILITIES[0],
    refused,
    plainRefusal,
    request: { continueIn: { workspaceId } },
    response,
  };
}

export interface AidenRemoteSpendingFixture {
  chat: AidenRemoteSpendingStatus;
  chatReached: AidenRemoteSpendingStatus;
  chatAllowMore: { request: Record<string, never>; response: AidenRemoteSpendingStatus };
  bot: AidenRemoteSpendingStatus;
  none: AidenRemoteSpendingStatus;
  /** A turn or Bot message over its limit. */
  refusal: AidenRemoteErrorEnvelope;
  /** Allow more with a revision that is no longer current. */
  conflict: AidenRemoteErrorEnvelope;
}

function parseSpendingFixture(value: unknown): AidenRemoteSpendingFixture {
  if (!isRecord(value)) throw new Error("Spending fixture must be an object.");
  assertExactKeys(
    value,
    ["chat", "chatReached", "chatAllowMore", "bot", "none", "refusal", "conflict"],
    "Spending fixture",
  );
  const allowMore = requestResponseRecord(value.chatAllowMore, "Spending Allow more");
  if (!isRecord(allowMore.request) || Object.keys(allowMore.request).length > 0) {
    throw new Error("Allow more takes an empty object.");
  }
  const fixture: AidenRemoteSpendingFixture = {
    chat: parseAidenRemoteSpendingStatus(value.chat),
    chatReached: parseAidenRemoteSpendingStatus(value.chatReached),
    chatAllowMore: { request: {}, response: parseAidenRemoteSpendingStatus(allowMore.response) },
    bot: parseAidenRemoteSpendingStatus(value.bot),
    none: parseAidenRemoteSpendingStatus(value.none),
    refusal: parseErrorEnvelopeFixture(value.refusal, "Spending refusal"),
    conflict: parseErrorEnvelopeFixture(value.conflict, "Spending conflict"),
  };
  if (fixture.chatReached.spending?.state !== "reached")
    throw new Error("chatReached must be reached.");
  if (fixture.bot.spending?.period !== "month") throw new Error("The Bot fixture must be a month.");
  if (fixture.none.spending !== null) throw new Error("The none fixture has no limit.");
  // An older phone shows the refusal as it shows a paused Bot's: no new error code.
  if (fixture.refusal.error.code !== "operation_stale")
    throw new Error("A spending refusal must be operation_stale.");
  if (
    fixture.conflict.error.code !== "revision_conflict" ||
    !fixture.conflict.error.details?.currentRevision
  ) {
    throw new Error("A spending conflict must be revision_conflict with currentRevision.");
  }
  return fixture;
}

export interface AidenRemoteBackgroundJobsFixture {
  list: AidenRemoteBackgroundJobs;
  stop: { jobId: string; request: Record<string, never>; response: AidenRemoteBackgroundJobs };
  /** Stop or read of a job the chat does not have. */
  notFound: AidenRemoteErrorEnvelope;
}

/** Revision 62: a chat's job list with a job stopped after the chat went quiet. */
export interface AidenRemoteBackgroundJobsChatSettledFixture {
  list: AidenRemoteBackgroundJobs;
}

function parseBackgroundJobsChatSettledFixture(
  value: unknown,
): AidenRemoteBackgroundJobsChatSettledFixture {
  if (!isRecord(value)) throw new Error("Chat-settled background jobs fixture must be an object.");
  assertExactKeys(value, ["list"], "Chat-settled background jobs fixture");
  const list = parseAidenRemoteBackgroundJobs(value.list);
  if (!list.jobs.some((job) => job.endReason === "chat-settled")) {
    throw new Error(
      "Chat-settled background jobs fixture must include a job stopped after the chat went quiet.",
    );
  }
  return { list };
}

function parseBackgroundJobsFixture(value: unknown): AidenRemoteBackgroundJobsFixture {
  if (!isRecord(value)) throw new Error("Background jobs fixture must be an object.");
  assertExactKeys(value, ["list", "stop", "notFound"], "Background jobs fixture");
  if (!isRecord(value.stop)) throw new Error("Background job stop fixture must be an object.");
  assertExactKeys(value.stop, ["jobId", "request", "response"], "Background job stop fixture");
  const jobId = requiredString(value.stop, "jobId");
  if (!isRecord(value.stop.request) || Object.keys(value.stop.request).length > 0)
    throw new Error("Stop takes an empty object.");
  const fixture: AidenRemoteBackgroundJobsFixture = {
    list: parseAidenRemoteBackgroundJobs(value.list),
    stop: { jobId, request: {}, response: parseAidenRemoteBackgroundJobs(value.stop.response) },
    notFound: parseErrorEnvelopeFixture(value.notFound, "Background job not found"),
  };
  if (!fixture.list.jobs.some((job) => job.id === jobId && job.state === "running")) {
    throw new Error("The stop fixture stops a running job from the list.");
  }
  if (fixture.stop.response.jobs.find((job) => job.id === jobId)?.state !== "stopped") {
    throw new Error("After a stop the job is stopped.");
  }
  if (fixture.notFound.error.code !== "not_found") throw new Error("An unknown job is not_found.");
  return fixture;
}

export interface AidenRemoteRawUploadsFixture {
  capability: "attachments:raw";
  request: {
    method: "POST";
    path: string;
    contentType: string;
    contentLength: number;
    nameHeader: typeof AIDEN_REMOTE_ATTACHMENT_NAME_HEADER;
    name: string;
    encodedName: string;
    bodyBase64: string;
  };
  /** The staged reference, the same as for the JSON envelope. */
  response: {
    id: string;
    name: string;
    mimeType: string;
    kind: "image";
    size: number;
    expiresAt: string;
  };
  /** Raw bytes from a device without the grant. */
  withoutGrant: AidenRemoteErrorEnvelope;
}

function parseRawUploadsFixture(value: unknown): AidenRemoteRawUploadsFixture {
  if (!isRecord(value)) throw new Error("Raw uploads fixture must be an object.");
  assertExactKeys(
    value,
    ["capability", "request", "response", "withoutGrant"],
    "Raw uploads fixture",
  );
  if (value.capability !== "attachments:raw") throw new Error("Raw uploads need attachments:raw.");
  const request = value.request;
  if (!isRecord(request)) throw new Error("Raw upload request must be an object.");
  assertExactKeys(
    request,
    [
      "method",
      "path",
      "contentType",
      "contentLength",
      "nameHeader",
      "name",
      "encodedName",
      "bodyBase64",
    ],
    "Raw upload request",
  );
  const contentType = requiredString(request, "contentType");
  const name = requiredString(request, "name");
  const encodedName = requiredString(request, "encodedName");
  const bodyBase64 = requiredString(request, "bodyBase64");
  const path = requiredString(request, "path");
  const body = Buffer.from(bodyBase64, "base64");
  if (
    request.method !== "POST" ||
    !/^\/(?:chats|bots)\/[A-Za-z0-9._:-]+\/attachments$/u.test(path)
  ) {
    throw new Error("A raw upload posts to a chat or Bot upload route.");
  }
  if (!AIDEN_REMOTE_RAW_UPLOAD_MIME_TYPES.has(contentType))
    throw new Error("A raw upload is a PNG or JPEG.");
  if (request.contentLength !== body.length || body.toString("base64") !== bodyBase64) {
    throw new Error("A raw upload declares its exact length.");
  }
  if (request.nameHeader !== AIDEN_REMOTE_ATTACHMENT_NAME_HEADER)
    throw new Error("A raw upload names its header.");
  if (
    encodeAidenRemoteAttachmentName(name) !== encodedName ||
    decodeURIComponent(encodedName) !== name
  ) {
    throw new Error("The encoded name is the name, percent-encoded.");
  }
  const response = value.response;
  if (!isRecord(response)) throw new Error("Raw upload response must be an object.");
  assertExactKeys(
    response,
    ["id", "name", "mimeType", "kind", "size", "expiresAt"],
    "Raw upload response",
  );
  const id = requiredString(response, "id");
  if (!/^att_[A-Za-z0-9_-]{43}$/u.test(id)) throw new Error("A staged upload has an att_ id.");
  if (
    response.name !== name ||
    response.mimeType !== contentType ||
    response.kind !== "image" ||
    response.size !== body.length
  ) {
    throw new Error("The staged reference describes the picture sent.");
  }
  const expiresAt = requiredString(response, "expiresAt");
  if (!Number.isFinite(Date.parse(expiresAt))) throw new Error("A staged upload expires.");
  const withoutGrant = parseErrorEnvelopeFixture(
    value.withoutGrant,
    "Raw upload without the grant",
  );
  if (withoutGrant.error.code !== "capability_denied")
    throw new Error("Raw bytes without the grant are capability_denied.");
  return {
    capability: "attachments:raw",
    request: {
      method: "POST",
      path,
      contentType,
      contentLength: body.length,
      nameHeader: AIDEN_REMOTE_ATTACHMENT_NAME_HEADER,
      name,
      encodedName,
      bodyBase64,
    },
    response: { id, name, mimeType: contentType, kind: "image", size: body.length, expiresAt },
    withoutGrant,
  };
}

export interface AidenRemoteChatNewWorktreeFixture {
  request: AidenRemoteChatNewWorktreeRequest;
  response: AidenRemoteChatNewWorktreeResponse;
  /** The chat already has messages, so it stays where it is. */
  notEmpty: AidenRemoteErrorEnvelope;
  /** Git could not make the worktree (for example the base could not be fetched). */
  failed: AidenRemoteErrorEnvelope;
}

function parseChatNewWorktreeFixture(value: unknown): AidenRemoteChatNewWorktreeFixture {
  if (!isRecord(value)) throw new Error("New worktree fixture must be an object.");
  assertExactKeys(value, ["request", "response", "notEmpty", "failed"], "New worktree fixture");
  const fixture: AidenRemoteChatNewWorktreeFixture = {
    request: parseAidenRemoteChatNewWorktreeRequest(value.request),
    response: parseAidenRemoteChatNewWorktreeResponse(value.response),
    notEmpty: parseErrorEnvelopeFixture(value.notEmpty, "New worktree for a chat with messages"),
    failed: parseErrorEnvelopeFixture(value.failed, "New worktree that Git could not make"),
  };
  if (fixture.notEmpty.error.code !== "operation_stale")
    throw new Error("A chat with messages is operation_stale.");
  if (fixture.failed.error.code !== "git_capability_denied")
    throw new Error("A worktree Git could not make is git_capability_denied.");
  return fixture;
}

function parseErrorEnvelopeFixture(value: unknown, label: string): AidenRemoteErrorEnvelope {
  if (!isRecord(value) || !isRecord(value.error)) throw new Error(`${label} is invalid.`);
  assertExactKeys(value, ["error"], label);
  const errorBody = value.error;
  assertExactKeys(
    errorBody,
    ["code", "message", "requestId", "retryable", "details"],
    `${label} error`,
  );
  const code = requiredString(errorBody, "code");
  if (!(AIDEN_REMOTE_ERROR_CODES as readonly string[]).includes(code)) {
    throw new Error(`Unknown Aiden Remote error code ${code}.`);
  }
  if (characterLength(requiredString(errorBody, "message")) > 2_000)
    throw new Error("Error message is too long.");
  if (characterLength(requiredString(errorBody, "requestId")) > 128)
    throw new Error("Error requestId is too long.");
  if (typeof errorBody.retryable !== "boolean") throw new Error("Error retryable must be boolean.");
  if (errorBody.details !== undefined) {
    if (!isRecord(errorBody.details)) throw new Error("Error details must be an object.");
    const details = errorBody.details;
    assertExactKeys(
      details,
      [
        "currentRevision",
        "retryAfterSeconds",
        "chatId",
        "minimumClientVersion",
        "limit",
        "field",
        "decision",
        "outcome",
        "resolvedAt",
        "reason",
        "canContinueInNewChat",
      ],
      "Error details",
    );
    const stringDetailMaxima = {
      currentRevision: 128,
      chatId: 128,
      minimumClientVersion: 40,
      field: 120,
    } as const;
    for (const [key, maximum] of Object.entries(stringDetailMaxima)) {
      const detail = details[key];
      if (
        detail !== undefined &&
        (typeof detail !== "string" || detail.length === 0 || characterLength(detail) > maximum)
      )
        throw new Error(`Error detail ${key} is invalid.`);
    }
    const boundedNumericDetails = {
      retryAfterSeconds: 86_400,
      limit: 1_000_000,
    } as const;
    for (const [key, maximum] of Object.entries(boundedNumericDetails)) {
      const detail = details[key];
      if (
        detail !== undefined &&
        (!Number.isSafeInteger(detail) || (detail as number) < 0 || (detail as number) > maximum)
      )
        throw new Error(`Error detail ${key} is invalid.`);
    }
    if (
      details.decision !== undefined &&
      !(ERROR_DETAIL_DECISIONS as readonly unknown[]).includes(details.decision)
    ) {
      throw new Error("Error detail decision is invalid.");
    }
    if (
      details.outcome !== undefined &&
      !(ERROR_DETAIL_OUTCOMES as readonly unknown[]).includes(details.outcome)
    ) {
      throw new Error("Error detail outcome is invalid.");
    }
    if (details.resolvedAt !== undefined) {
      if (typeof details.resolvedAt !== "string")
        throw new Error("Error detail resolvedAt is invalid.");
      parseStrictRfc3339(details.resolvedAt, "Error detail resolvedAt");
    }
    if (
      details.reason !== undefined &&
      !(AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS as readonly unknown[]).includes(details.reason)
    ) {
      throw new Error("Error detail reason is invalid.");
    }
    if (
      details.canContinueInNewChat !== undefined &&
      typeof details.canContinueInNewChat !== "boolean"
    ) {
      throw new Error("Error detail canContinueInNewChat is invalid.");
    }
    if (
      (details.reason !== undefined || details.canContinueInNewChat !== undefined) &&
      code !== "workspace_unavailable"
    ) {
      throw new Error(
        "Error details reason and canContinueInNewChat belong to workspace_unavailable.",
      );
    }
  }
  return value as unknown as AidenRemoteErrorEnvelope;
}

function parseHostFeedWorkspaceRepository(workspace: unknown, label: string): void {
  if (!isRecord(workspace) || workspace.repository === undefined) return;
  const repository = workspace.repository;
  if (!isRecord(repository)) throw new Error(`${label} repository must be an object.`);
  assertExactKeys(repository, ["canonicalKey", "relativePath"], `${label} repository`);
  const canonicalKey = boundedText(
    repository.canonicalKey,
    `${label} repository canonicalKey`,
    512,
  );
  if (!REPOSITORY_CANONICAL_KEY.test(canonicalKey)) {
    throw new Error(
      `${label} repository canonicalKey is not a credential-free host/owner/name key.`,
    );
  }
  const relativePath = boundedText(
    repository.relativePath,
    `${label} repository relativePath`,
    1_024,
    true,
  );
  if (relativePath.startsWith("/") || relativePath.split("/").some((part) => part === "..")) {
    throw new Error(`${label} repository relativePath must stay inside the repository.`);
  }
}

const PAIRING_REQUEST_FIXTURE_ID = /^pairreq_[A-Za-z0-9_-]{32}$/u;

const PAIRING_REQUEST_FIXTURE_STATES = [
  "pending",
  "approved",
  "denied",
  "expired",
  "cancelled",
] as const;

/** Unpadded base64url carrying exactly `bytes` bytes. */
function fixtureBase64Url(value: unknown, label: string, bytes: number): string {
  const length = Math.ceil((bytes * 4) / 3);
  if (typeof value !== "string" || value.length !== length || !/^[A-Za-z0-9_-]+$/u.test(value)) {
    throw new Error(`${label} must be ${bytes} bytes of unpadded base64url.`);
  }
  return value;
}

function fixturePairingRequestId(value: unknown, label: string): string {
  if (typeof value !== "string" || !PAIRING_REQUEST_FIXTURE_ID.test(value)) {
    throw new Error(`${label} requestId is invalid.`);
  }
  return value;
}

function fixtureTimestamp(value: unknown, label: string): string {
  if (typeof value !== "string" || Number.isNaN(Date.parse(value)) || !value.endsWith("Z")) {
    throw new Error(`${label} expiresAt must be an RFC 3339 UTC timestamp.`);
  }
  return value;
}

function parseChatForkFixtureExchange(
  value: unknown,
  label: string,
): AidenRemoteChatForkFixtureExchange {
  const exchange = requiredFixtureRecord(value, label, ["request", "response"]);
  const request = requiredFixtureRecord(
    exchange.request,
    `${label} request`,
    ["messageId", "position"],
    ["summary"],
  );
  const messageId = boundedText(request.messageId, `${label} request messageId`, 128);
  if (!REMOTE_SAFE_ID.test(messageId)) throw new Error(`${label} request messageId is invalid.`);
  const position = enumMember(
    request.position,
    ["after", "before"] as const,
    `${label} request position`,
  );
  let summary: { focus?: string } | undefined;
  if (request.summary !== undefined) {
    const body = requiredFixtureRecord(request.summary, `${label} request summary`, [], ["focus"]);
    summary =
      body.focus === undefined
        ? {}
        : {
            focus: boundedText(
              body.focus,
              `${label} request summary focus`,
              MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS,
            ),
          };
  }
  const response = parseAidenRemoteChatForkResult(exchange.response, `${label} response`);
  const lineage = response.chat.forkedFrom!;
  if (lineage.messageId !== messageId || lineage.position !== position) {
    throw new Error(`${label} response must record the requested fork point.`);
  }
  if (Boolean(summary) !== Boolean(lineage.summary)) {
    throw new Error(`${label} response must carry a summary exactly when one was requested.`);
  }
  return { request: { messageId, position, ...(summary ? { summary } : {}) }, response };
}

function parseChatForkFixture(value: unknown): AidenRemoteChatForkFixture {
  const section = requiredFixtureRecord(value, "Chat fork fixture", [
    "features",
    "fork",
    "editFork",
    "summaryStates",
    "summaryCancel",
  ]);
  const features = section.features;
  if (
    !Array.isArray(features) ||
    features.length !== 2 ||
    !features.includes(AIDEN_REMOTE_CHAT_FORK_FEATURE) ||
    !features.includes(AIDEN_REMOTE_CHAT_FORK_SUMMARY_FEATURE)
  ) {
    throw new Error("Chat fork fixture must name chat-fork-v1 and chat-fork-summary-v1.");
  }
  const fork = parseChatForkFixtureExchange(section.fork, "Chat fork fixture fork");
  if (fork.response.chat.forkedFrom?.summary?.state !== "pending") {
    throw new Error("Chat fork fixture fork must start with a pending summary.");
  }
  const editFork = parseChatForkFixtureExchange(section.editFork, "Chat fork fixture editFork");
  if (!editFork.response.prefill)
    throw new Error("Chat fork fixture editFork must return the prompt to edit.");
  if (!Array.isArray(section.summaryStates))
    throw new Error("Chat fork fixture summaryStates must be an array.");
  const summaryStates = section.summaryStates.map((summary, index) =>
    parseChatForkSummaryProjection(summary, `Chat fork fixture summaryStates[${index}]`),
  );
  const states = summaryStates.map(({ state }) => state);
  if (!states.includes("ready") || !states.includes("failed")) {
    throw new Error("Chat fork fixture summaryStates must include ready and failed summaries.");
  }
  const cancel = requiredFixtureRecord(section.summaryCancel, "Chat fork fixture summaryCancel", [
    "cancelled",
  ]);
  if (typeof cancel.cancelled !== "boolean")
    throw new Error("Chat fork fixture summaryCancel cancelled must be boolean.");
  return {
    features: [...features],
    fork,
    editFork,
    summaryStates,
    summaryCancel: { cancelled: cancel.cancelled },
  };
}

function decodedFixtureBytes(value: unknown, label: string): Buffer {
  if (typeof value !== "string" || !/^[A-Za-z0-9+/]+={0,2}$/u.test(value)) {
    throw new Error(`${label} must be base64.`);
  }
  return Buffer.from(value, "base64");
}

function parseMobileSimulatorsFixture(value: unknown): AidenRemoteMobileSimulatorsFixture {
  const section = requiredFixtureRecord(value, "Mobile simulators fixture", [
    "feature",
    "capability",
    "listing",
    "sharingOff",
    "openResponse",
    "shutdownResponse",
    "hubRoutes",
    "inputMessages",
    "screenConfigs",
    "mjpeg",
    "refusal",
  ]);
  if (section.feature !== AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE) {
    throw new Error("Mobile simulators fixture must name mobile-simulators-v1.");
  }
  if (section.capability !== AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES[0]) {
    throw new Error("Mobile simulators fixture must name simulators:mobile.");
  }
  const listing = parseMobileSimulatorListing(section.listing, "Mobile simulators listing");
  const sharingOff = parseMobileSimulatorListing(
    section.sharingOff,
    "Mobile simulators sharingOff",
  );
  if (sharingOff.sharing !== false)
    throw new Error("Mobile simulators sharingOff must report sharing off.");
  const open = requiredFixtureRecord(section.openResponse, "Mobile simulators openResponse", [
    "device",
  ]);
  parseMobileSimulatorListing(
    { sharing: true, status: "ready", devices: [open.device] },
    "Mobile simulators openResponse",
  );
  const shutdown = requiredFixtureRecord(
    section.shutdownResponse,
    "Mobile simulators shutdownResponse",
    ["ok"],
  );
  if (shutdown.ok !== true) throw new Error("Mobile simulators shutdownResponse must be ok.");
  const routes = requiredFixtureRecord(section.hubRoutes, "Mobile simulators hubRoutes", [
    "mjpeg",
    "config",
    "input",
  ]);
  for (const [name, route] of Object.entries(routes)) {
    if (
      typeof route !== "string" ||
      !route.startsWith(MOBILE_SIMULATOR_HUB_ROUTE_PREFIX) ||
      !route.includes("{deviceId}")
    ) {
      throw new Error(`Mobile simulators hubRoutes.${name} is invalid.`);
    }
  }
  if (!Array.isArray(section.inputMessages) || section.inputMessages.length === 0) {
    throw new Error("Mobile simulators inputMessages must be a non-empty array.");
  }
  section.inputMessages.forEach((entry, index) => {
    const vector = requiredFixtureRecord(
      entry,
      `Mobile simulators input ${index}`,
      ["command", "tag", "payload"],
      ["screen"],
    );
    if (!isRecord(vector.command) || typeof vector.command.kind !== "string") {
      throw new Error(`Mobile simulators input ${index} command is invalid.`);
    }
    if (typeof vector.tag !== "number" || !MOBILE_SIMULATOR_INPUT_TAGS.has(vector.tag)) {
      throw new Error(`Mobile simulators input ${index} uses a tag phones never send.`);
    }
    if (!isRecord(vector.payload))
      throw new Error(`Mobile simulators input ${index} payload is invalid.`);
  });
  if (!Array.isArray(section.screenConfigs))
    throw new Error("Mobile simulators screenConfigs must be an array.");
  section.screenConfigs.forEach((entry, index) => {
    const config = requiredFixtureRecord(entry, `Mobile simulators screen config ${index}`, [
      "tag",
      "payload",
      "screen",
    ]);
    if (typeof config.tag !== "number" || !isRecord(config.payload)) {
      throw new Error(`Mobile simulators screen config ${index} is invalid.`);
    }
    if (config.screen !== null && !isRecord(config.screen)) {
      throw new Error(`Mobile simulators screen config ${index} screen is invalid.`);
    }
  });
  const mjpeg = requiredFixtureRecord(section.mjpeg, "Mobile simulators mjpeg", [
    "contentType",
    "streamBase64",
    "framesBase64",
    "unlengthedStreamBase64",
    "unlengthedFramesBase64",
  ]);
  if (!/^multipart\/x-mixed-replace;\s*boundary=frame$/u.test(String(mjpeg.contentType))) {
    throw new Error("Mobile simulators mjpeg contentType is invalid.");
  }
  for (const [streamKey, framesKey] of [
    ["streamBase64", "framesBase64"],
    ["unlengthedStreamBase64", "unlengthedFramesBase64"],
  ] as const) {
    const stream = decodedFixtureBytes(mjpeg[streamKey], `Mobile simulators mjpeg ${streamKey}`);
    const frames = mjpeg[framesKey];
    if (!Array.isArray(frames) || frames.length === 0)
      throw new Error(`Mobile simulators mjpeg ${framesKey} is empty.`);
    for (const frame of frames) {
      const bytes = decodedFixtureBytes(frame, `Mobile simulators mjpeg ${framesKey}`);
      if (
        bytes[0] !== 0xff ||
        bytes[1] !== 0xd8 ||
        bytes[bytes.length - 2] !== 0xff ||
        bytes[bytes.length - 1] !== 0xd9
      ) {
        throw new Error(`Mobile simulators mjpeg ${framesKey} must hold complete JPEGs.`);
      }
      if (!stream.includes(bytes))
        throw new Error(`Mobile simulators mjpeg ${streamKey} must carry each frame.`);
    }
  }
  const refusal = parseErrorEnvelopeFixture(section.refusal, "Mobile simulators refusal");
  if (refusal.error.code !== "capability_denied") {
    throw new Error("Mobile simulators refusal must be capability_denied.");
  }
  return {
    ...(section as unknown as AidenRemoteMobileSimulatorsFixture),
    listing,
    sharingOff,
    refusal,
  };
}

/**
 * Validates the `pairing-requests-v1` section: unauthenticated request,
 * reveal and poll shapes, the sealed grant envelope and the match-code
 * vectors. The cryptographic vectors themselves are checked by the
 * sealed-envelope tests; this keeps the shapes fail-closed for every client.
 */
function parsePairingRequestsFixture(value: unknown): AidenRemotePairingRequestsFixture {
  const section = requiredFixtureRecord(value, "Pairing requests fixture", [
    "feature",
    "create",
    "reveal",
    "status",
    "error",
    "matchCodeVectors",
  ]);
  if (section.feature !== AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE) {
    throw new Error("Pairing requests fixture names another feature.");
  }

  const create = requiredFixtureRecord(section.create, "Pairing request create", [
    "request",
    "response",
  ]);
  const createRequest = requiredFixtureRecord(
    create.request,
    "Pairing request create body",
    ["deviceName", "deviceType", "publicKey"],
    ["clientVersion"],
  );
  boundedText(createRequest.deviceName, "Pairing request deviceName", 80);
  if (createRequest.deviceType !== "mac" && createRequest.deviceType !== "linux") {
    throw new Error("Pairing requests come only from mac or linux devices.");
  }
  fixtureBase64Url(createRequest.publicKey, "Pairing request publicKey", 32);
  if (createRequest.clientVersion !== undefined)
    boundedText(createRequest.clientVersion, "Pairing request clientVersion", 40);
  const created = requiredFixtureRecord(create.response, "Pairing request create response", [
    "requestId",
    "pollSecret",
    "expiresAt",
    "hostCommitment",
  ]);
  const requestId = fixturePairingRequestId(created.requestId, "Pairing request create response");
  fixtureBase64Url(created.pollSecret, "Pairing request pollSecret", 32);
  const expiresAt = fixtureTimestamp(created.expiresAt, "Pairing request create response");
  fixtureBase64Url(created.hostCommitment, "Pairing request hostCommitment", 32);

  const reveal = requiredFixtureRecord(section.reveal, "Pairing request reveal", [
    "request",
    "response",
  ]);
  fixtureBase64Url(
    requiredFixtureRecord(reveal.request, "Pairing request reveal body", ["requesterNonce"])
      .requesterNonce,
    "Pairing request requesterNonce",
    32,
  );
  fixtureBase64Url(
    requiredFixtureRecord(reveal.response, "Pairing request reveal response", ["hostNonce"])
      .hostNonce,
    "Pairing request hostNonce",
    32,
  );

  if (!Array.isArray(section.status) || section.status.length === 0) {
    throw new Error("Pairing request status fixtures must be a non-empty array.");
  }
  section.status.forEach((entry, index) => {
    const label = `Pairing request status ${index}`;
    const status = requiredFixtureRecord(
      entry,
      label,
      ["requestId", "state", "expiresAt"],
      ["envelope"],
    );
    if (fixturePairingRequestId(status.requestId, label) !== requestId)
      throw new Error(`${label} names another request.`);
    if (fixtureTimestamp(status.expiresAt, label) !== expiresAt)
      throw new Error(`${label} changes the expiry.`);
    if (!(PAIRING_REQUEST_FIXTURE_STATES as readonly unknown[]).includes(status.state)) {
      throw new Error(`${label} state is invalid.`);
    }
    if ((status.state === "approved") !== (status.envelope !== undefined)) {
      throw new Error("Only an approved pairing request carries an envelope, and it always does.");
    }
    if (status.envelope === undefined) return;
    const envelope = requiredFixtureRecord(status.envelope, `${label} envelope`, [
      "kind",
      "protocolVersion",
      "requestId",
      "expiresAt",
      "hostPublicKey",
      "salt",
      "nonce",
      "ciphertext",
      "tag",
    ]);
    if (envelope.kind !== "aiden-pairing-request-v1" || envelope.protocolVersion !== 1) {
      throw new Error(`${label} envelope kind is invalid.`);
    }
    if (envelope.requestId !== requestId || envelope.expiresAt !== expiresAt) {
      throw new Error(`${label} envelope must be bound to its request and expiry.`);
    }
    fixtureBase64Url(envelope.hostPublicKey, `${label} envelope hostPublicKey`, 32);
    fixtureBase64Url(envelope.salt, `${label} envelope salt`, 16);
    fixtureBase64Url(envelope.nonce, `${label} envelope nonce`, 12);
    fixtureBase64Url(envelope.tag, `${label} envelope tag`, 16);
    if (
      typeof envelope.ciphertext !== "string" ||
      envelope.ciphertext.length === 0 ||
      envelope.ciphertext.length > 10_923 ||
      !/^[A-Za-z0-9_-]+$/u.test(envelope.ciphertext)
    ) {
      throw new Error(`${label} envelope ciphertext must be bounded unpadded base64url.`);
    }
  });

  const error = parseErrorEnvelopeFixture(section.error, "Pairing request error");

  if (!Array.isArray(section.matchCodeVectors) || section.matchCodeVectors.length === 0) {
    throw new Error("Pairing request match-code vectors must be a non-empty array.");
  }
  section.matchCodeVectors.forEach((entry, index) => {
    const label = `Pairing request match-code vector ${index}`;
    const vector = requiredFixtureRecord(entry, label, [
      "requesterPublicKey",
      "serverSpkiSha256",
      "requestId",
      "requesterNonce",
      "hostNonce",
      "hostCommitment",
      "matchCode",
    ]);
    fixtureBase64Url(vector.requesterPublicKey, `${label} requesterPublicKey`, 32);
    if (
      typeof vector.serverSpkiSha256 !== "string" ||
      !/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(vector.serverSpkiSha256)
    ) {
      throw new Error(`${label} serverSpkiSha256 is invalid.`);
    }
    fixturePairingRequestId(vector.requestId, label);
    fixtureBase64Url(vector.requesterNonce, `${label} requesterNonce`, 32);
    fixtureBase64Url(vector.hostNonce, `${label} hostNonce`, 32);
    fixtureBase64Url(vector.hostCommitment, `${label} hostCommitment`, 32);
    if (typeof vector.matchCode !== "string" || !/^[0-9]{6}$/u.test(vector.matchCode)) {
      throw new Error(`${label} matchCode must be six digits.`);
    }
  });

  return { ...(section as unknown as AidenRemotePairingRequestsFixture), error };
}

function parseRevision19Fixture(
  value: Record<string, unknown>,
  context: { instanceId: string; contractRevision: number },
): Required<
  Pick<
    AidenRemoteContractFixture,
    "hostHealth" | "hostFeedEvents" | "runEvents" | "messagesWindow" | "runControlError"
  >
> {
  const health = value.hostHealth;
  if (
    !isRecord(health) ||
    health.ok !== true ||
    health.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION
  ) {
    throw new Error("Fixture host health response is invalid.");
  }
  assertExactKeys(
    health,
    [
      "ok",
      "protocolVersion",
      "instanceId",
      "displayName",
      "platform",
      "contractRevision",
      "pairingRequests",
    ],
    "Fixture host health response",
  );
  if (health.instanceId !== context.instanceId)
    throw new Error("Fixture host health names another instance.");
  boundedText(health.displayName, "Fixture host health displayName", 80);
  if (
    health.platform !== undefined &&
    !(AIDEN_REMOTE_HOST_PLATFORMS as readonly unknown[]).includes(health.platform)
  ) {
    throw new Error("Fixture host health platform is invalid.");
  }
  if (health.contractRevision !== context.contractRevision) {
    throw new Error("Fixture host health contractRevision must match the fixture.");
  }
  if (typeof health.pairingRequests !== "boolean")
    throw new Error("Fixture host health pairingRequests must be boolean.");

  if (!Array.isArray(value.hostFeedEvents) || value.hostFeedEvents.length === 0) {
    throw new Error("Fixture host feed events must be a non-empty array.");
  }
  let feedSequence = -1;
  value.hostFeedEvents.forEach((entry, index) => {
    const event = parseHostEnvelope(
      entry,
      `Host feed event ${index}`,
      AIDEN_REMOTE_HOST_FEED_EVENT_TYPES,
    );
    if (event.streamId !== "host" || event.terminal)
      throw new Error("Host feed events use stream host and never end.");
    if (index === 0 ? event.type !== "snapshot" : event.sequence !== feedSequence + 1) {
      throw new Error(
        "Host feed fixture must open with a snapshot and then advance one sequence at a time.",
      );
    }
    feedSequence = event.sequence;
    if (event.type === "snapshot") {
      assertExactKeys(
        event.payload,
        ["epoch", "sequence", "summaries", "workspaces", "bots"],
        "Host feed snapshot",
      );
      boundedText(event.payload.epoch, "Host feed epoch", 64);
      if (event.payload.sequence !== event.sequence)
        throw new Error("Host feed snapshot sequence must match its envelope.");
      if (
        !Array.isArray(event.payload.summaries) ||
        !Array.isArray(event.payload.workspaces) ||
        !Array.isArray(event.payload.bots)
      ) {
        throw new Error("Host feed snapshot lists must be arrays.");
      }
      event.payload.workspaces.forEach((workspace) =>
        parseHostFeedWorkspaceRepository(workspace, "Host feed workspace"),
      );
      event.payload.bots.forEach((bot) => parseAidenRemoteHostFeedBot(bot));
    } else if (event.type === "workspace.upsert") {
      parseHostFeedWorkspaceRepository(event.payload, "Host feed workspace");
    } else if (event.type === "bot.upsert") {
      parseAidenRemoteHostFeedBot(event.payload);
    } else if (event.type === "run.state") {
      assertExactKeys(
        event.payload,
        [
          "chatId",
          "runId",
          "state",
          "unread",
          ...(hasOwn(event.payload, "attentionSummary") ? ["attentionSummary"] : []),
        ],
        "Host feed run state",
      );
      if (hasOwn(event.payload, "attentionSummary")) {
        // Revision 52: only a waiting run's, for `runs:observe` devices.
        if (event.payload.state !== "needs_approval" && event.payload.state !== "needs_input") {
          throw new Error("Host feed run attentionSummary belongs to a waiting run.");
        }
        const summary = boundedText(
          event.payload.attentionSummary,
          "Host feed run attentionSummary",
          AIDEN_REMOTE_ATTENTION_SUMMARY_MAX,
        );
        if (summary.trim() !== summary)
          throw new Error("Host feed run attentionSummary must be trimmed.");
      }
      boundedText(event.payload.chatId, "Host feed run chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
      boundedText(event.payload.runId, "Host feed runId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
      if (!(AIDEN_REMOTE_RUN_STATES as readonly unknown[]).includes(event.payload.state)) {
        throw new Error("Host feed run state is invalid.");
      }
      if (typeof event.payload.unread !== "boolean")
        throw new Error("Host feed run unread must be boolean.");
    } else if (event.type.endsWith(".remove")) {
      assertExactKeys(event.payload, ["id"], "Host feed removal");
      boundedText(event.payload.id, "Host feed removal id", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
    }
  });

  parseRunEventSequence(value.runEvents, "Fixture run events", "host");

  const window = value.messagesWindow;
  if (!isRecord(window)) throw new Error("Fixture messages window is invalid.");
  const withMetadata = context.contractRevision >= 23;
  assertExactKeys(
    window,
    [
      "chatId",
      "revision",
      "messages",
      "hasOlder",
      ...(withMetadata ? AIDEN_REMOTE_MESSAGES_WINDOW_METADATA_KEYS : []),
    ],
    "Fixture messages window",
  );
  boundedText(window.chatId, "Messages window chatId", AIDEN_REMOTE_MAX_IDENTIFIER_LENGTH);
  boundedRevision(window.revision, "Messages window revision");
  if (
    !Array.isArray(window.messages) ||
    window.messages.length > AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT
  ) {
    throw new Error("Messages window messages must be a bounded array.");
  }
  if (typeof window.hasOlder !== "boolean")
    throw new Error("Messages window hasOlder must be boolean.");
  if (withMetadata) {
    // Revision 23: the window's metadata is the chat projection's, so it is
    // held to the same rules (paired provider/model, ordered timestamps,
    // Bot transcripts without reasoning).
    const { chatId, hasOlder: _hasOlder, ...projection } = window;
    parseAidenRemoteChatProjection({ ...projection, id: chatId }, "Fixture messages window");
  }

  const runControlError = parseErrorEnvelopeFixture(
    value.runControlError,
    "Fixture run control error",
  );
  return {
    hostHealth: health as unknown as AidenRemoteHostHealth,
    hostFeedEvents: value.hostFeedEvents as AidenRemoteContractFixture["hostFeedEvents"] & object,
    runEvents: value.runEvents as AidenRemoteContractFixture["runEvents"] & object,
    messagesWindow: window as unknown as AidenRemoteContractFixture["messagesWindow"] & object,
    runControlError,
  };
}

/** Revision 71: the shapes the phone direction batch adds, as a host sends them. */
export interface AidenRemotePhoneDirectionFixture {
  capabilities: ["bot:last-active", "bot:memory-text"];
  /** A `GET /bots` summary for a `bot:last-active` device. */
  botSummary: AidenRemoteBotSummary;
  /** A `memory_update` entry for a `bot:cards` + `bot:memory-text` device. */
  memoryUpdate: Extract<AidenRemoteBotSessionEntry, { type: "memory_update" }>;
  keepAwake: AidenRemoteKeepAwakeStatus;
  keepAwakeUpdate: AidenRemoteKeepAwakeUpdate;
  /** `GET /server/keep-awake` on a computer that can't keep itself awake. */
  keepAwakeUnsupported: AidenRemoteKeepAwakeStatus;
  botSpending: AidenRemoteBotSpendingList;
  workspaceArtifacts: AidenRemoteWorkspaceArtifactList;
}

export function parseAidenRemotePhoneDirectionFixture(
  value: unknown,
): AidenRemotePhoneDirectionFixture {
  if (!isRecord(value)) throw new Error("Phone direction fixture must be an object.");
  assertExactKeys(
    value,
    [
      "capabilities",
      "botSummary",
      "memoryUpdate",
      "keepAwake",
      "keepAwakeUpdate",
      "keepAwakeUnsupported",
      "botSpending",
      "workspaceArtifacts",
    ],
    "Phone direction fixture",
  );
  const expected = [
    ...AIDEN_REMOTE_BOT_LAST_ACTIVE_CAPABILITIES,
    ...AIDEN_REMOTE_BOT_MEMORY_TEXT_CAPABILITIES,
  ];
  if (!Array.isArray(value.capabilities) || value.capabilities.join(",") !== expected.join(",")) {
    throw new Error("Phone direction fixture must name bot:last-active and bot:memory-text.");
  }
  const botSummary = parseAidenRemoteBotSummary(value.botSummary);
  if (botSummary.lastActiveAt === undefined)
    throw new Error("Phone direction Bot summary must carry lastActiveAt.");
  const memoryUpdate = parseAidenRemoteBotSessionEntry(value.memoryUpdate);
  if (memoryUpdate.type !== "memory_update" || memoryUpdate.text === undefined) {
    throw new Error("Phone direction memoryUpdate must be a memory_update entry with text.");
  }
  const keepAwake = parseAidenRemoteKeepAwakeStatus(value.keepAwake);
  if (!keepAwake.supported) throw new Error("Phone direction keepAwake must be a supported host.");
  const keepAwakeUnsupported = parseAidenRemoteKeepAwakeStatus(value.keepAwakeUnsupported);
  if (keepAwakeUnsupported.supported)
    throw new Error("Phone direction keepAwakeUnsupported must be an unsupported host.");
  if (!isRecord(value.keepAwakeUpdate))
    throw new Error("Phone direction keepAwakeUpdate must be an object.");
  assertExactKeys(
    value.keepAwakeUpdate,
    ["enabled", "confirmedForeground"],
    "Phone direction keepAwakeUpdate",
  );
  if (value.keepAwakeUpdate.confirmedForeground !== true) {
    throw new Error("Phone direction keepAwakeUpdate must confirm the foreground switch.");
  }
  const keepAwakeUpdate: AidenRemoteKeepAwakeUpdate = {
    enabled: requiredBooleanValue(
      value.keepAwakeUpdate.enabled,
      "Phone direction keepAwakeUpdate enabled",
    ),
    confirmedForeground: true,
  };
  const botSpending = parseAidenRemoteBotSpendingList(value.botSpending);
  if (botSpending.bots.length === 0 || botSpending.periodStart === undefined) {
    throw new Error("Phone direction botSpending must carry a period and at least one Bot.");
  }
  if (botSpending.bots.some((row) => row.periodStart !== botSpending.periodStart)) {
    throw new Error("Phone direction botSpending rows share the list's period.");
  }
  const workspaceArtifacts = parseAidenRemoteWorkspaceArtifactList(value.workspaceArtifacts);
  if (workspaceArtifacts.artifacts.length === 0)
    throw new Error("Phone direction workspaceArtifacts must list a page.");
  const times = workspaceArtifacts.artifacts.map((artifact) => Date.parse(artifact.updatedAt));
  if (times.some((time, index) => index > 0 && time > times[index - 1]!)) {
    throw new Error("Phone direction workspaceArtifacts are newest first.");
  }
  return {
    capabilities: ["bot:last-active", "bot:memory-text"],
    botSummary,
    memoryUpdate,
    keepAwake,
    keepAwakeUpdate,
    keepAwakeUnsupported,
    botSpending,
    workspaceArtifacts,
  };
}

// ---------------------------------------------------------------------------
// Contract revision 73: seamless desktop ↔ mobile sync.
// ---------------------------------------------------------------------------

/** Revision 73: invalidation hint domains emitted on `GET /inbox/events`. */
export const AIDEN_REMOTE_INBOX_HINT_DOMAINS = [
  "chats",
  "bots",
  "workspaces",
  "runs",
  "models",
  "schedules",
  "keep_awake",
  "routine_feed",
] as const;

export type AidenRemoteInboxHintDomain = (typeof AIDEN_REMOTE_INBOX_HINT_DOMAINS)[number];

/** Revision 73: one event frame on `GET /inbox/events`. */
export type AidenRemoteInboxHintEvent =
  | {
      protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
      type: "ready";
    }
  | {
      protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
      type: "hint";
      domains: AidenRemoteInboxHintDomain[];
    };

export function parseAidenRemoteInboxHintEvent(value: unknown): AidenRemoteInboxHintEvent {
  if (!isRecord(value)) throw new Error("Inbox hint event must be an object.");
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Inbox hint event protocolVersion is invalid.");
  }
  if (value.type === "ready") {
    assertExactKeys(value, ["protocolVersion", "type"], "Inbox hint ready event");
    return {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "ready",
    };
  }
  if (value.type === "hint") {
    assertExactKeys(value, ["protocolVersion", "type", "domains"], "Inbox hint event");
    if (
      !Array.isArray(value.domains) ||
      value.domains.length < 1 ||
      value.domains.length > AIDEN_REMOTE_INBOX_HINT_DOMAINS.length
    ) {
      throw new Error("Inbox hint event domains must be a non-empty bounded list.");
    }
    const seen = new Set<AidenRemoteInboxHintDomain>();
    const domains: AidenRemoteInboxHintDomain[] = [];
    for (const entry of value.domains) {
      const domain = enumMember(entry, AIDEN_REMOTE_INBOX_HINT_DOMAINS, "Inbox hint domain");
      if (seen.has(domain)) throw new Error(`Inbox hint domain "${domain}" is duplicated.`);
      seen.add(domain);
      domains.push(domain);
    }
    return {
      protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
      type: "hint",
      domains,
    };
  }
  throw new Error("Inbox hint event type is invalid.");
}

export interface AidenRemoteSeamlessSyncFixture {
  capabilities: [
    (typeof AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES)[number],
    (typeof AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES)[number],
  ];
  inboxEvents: AidenRemoteInboxHintEvent[];
  currentRunPrompt: {
    waiting: AidenRemoteCurrentRunPromptProjection;
    idle: AidenRemoteCurrentRunPromptProjection;
  };
}

export function parseAidenRemoteSeamlessSyncFixture(
  value: unknown,
): AidenRemoteSeamlessSyncFixture {
  const section = requiredFixtureRecord(value, "Seamless sync fixture", [
    "capabilities",
    "inboxEvents",
    "currentRunPrompt",
  ]);
  const expectedCapabilities = [
    ...AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
    ...AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
  ];
  if (
    !Array.isArray(section.capabilities) ||
    section.capabilities.join(",") !== expectedCapabilities.join(",")
  ) {
    throw new Error("Seamless sync fixture must name inbox:events and runs:prompt-snapshot.");
  }
  if (!Array.isArray(section.inboxEvents) || section.inboxEvents.length < 2) {
    throw new Error("Seamless sync fixture inboxEvents must include ready and hint events.");
  }
  const inboxEvents = section.inboxEvents.map((event) => parseAidenRemoteInboxHintEvent(event));
  if (inboxEvents[0]?.type !== "ready") {
    throw new Error("Seamless sync fixture inboxEvents must start with a ready event.");
  }
  if (!inboxEvents.some((event) => event.type === "hint")) {
    throw new Error("Seamless sync fixture inboxEvents must include a hint event.");
  }
  const promptSection = requiredFixtureRecord(
    section.currentRunPrompt,
    "Seamless sync currentRunPrompt fixture",
    ["waiting", "idle"],
  );
  const waiting = parseAidenRemoteCurrentRunPromptProjection(promptSection.waiting);
  if (
    waiting.runId === null ||
    waiting.state === null ||
    (waiting.approvals.length === 0 && waiting.questions.length === 0)
  ) {
    throw new Error(
      "Seamless sync waiting prompt fixture must carry an active run and pending prompt.",
    );
  }
  const idle = parseAidenRemoteCurrentRunPromptProjection(promptSection.idle);
  if (
    idle.runId !== null ||
    idle.state !== null ||
    idle.approvals.length > 0 ||
    idle.questions.length > 0
  ) {
    throw new Error(
      "Seamless sync idle prompt fixture must carry null runId/state and empty prompt lists.",
    );
  }
  return {
    capabilities: [
      AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES[0],
      AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES[0],
    ],
    inboxEvents,
    currentRunPrompt: { waiting, idle },
  };
}
