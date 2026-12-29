import type { Static } from "typebox";
import type { KeepAwakeStatusSchema, ServerHostSchema } from "./schemas/server-pairing.js";
import {
  type ChatRunInputMode,
  type ChatRunInputRejectionReason,
} from "../../../renderer/shared/chat-run-input.js";
import {
  type SubagentWorkflowLaneStatus,
  type SubagentWorkflowIsolation,
  type SubagentRunUsageSummaryV2,
  type SubagentWatchdogStatus,
} from "../../../renderer/shared/subagent-runs.js";
import { type GenerationThinkingLevel } from "../../../renderer/shared/generation-thinking.js";
import {
  type AidenRemoteChatProjection,
  type AidenRemoteChatSummaryPage,
  type AidenRemoteChatForkResult,
  type AidenRemoteChatForkSummaryProjection,
} from "../aiden-remote-chats.js";
import { type AidenRemoteBotUxEntry } from "../aiden-remote-bot-ux.js";
import {
  type BotChatActivityLevel,
  type BotChatActivityWording,
} from "../../../renderer/shared/bots.js";
import { type ApprovalCard } from "../../../renderer/shared/approval-card-model.js";
import { type BotAccessChoice } from "../../../renderer/shared/bot-access-requests.js";
import { type BotIssueAction } from "../../../renderer/shared/bot-issues.js";
import {
  type AskUserQuestionV1,
  type AskUserQuestionAnswerV1,
} from "../../../renderer/shared/ask-user-question.js";
import { type AidenRemoteApprovalSchedule } from "../aiden-remote-approval-schedule.js";
import {
  type AidenRemoteLiveVoiceStatus,
  type AidenRemoteLiveVoiceStartResponse,
  type AidenRemoteLiveVoiceEvent,
} from "../aiden-remote-live-voice-protocol.js";
import { type GenerationTimeline } from "../../../renderer/shared/generation-timeline.js";
import {
  AIDEN_REMOTE_PROGRESS_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_HOST_CAPABILITIES,
  AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES,
  AIDEN_REMOTE_CAPABILITIES,
  AIDEN_REMOTE_HOST_PLATFORMS,
  AIDEN_REMOTE_HOST_FEED_EVENT_TYPES,
  AIDEN_REMOTE_RUN_STATES,
  AIDEN_REMOTE_EVENT_TYPES,
  AIDEN_REMOTE_ERROR_CODES,
  AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  AIDEN_REMOTE_CHAT_TASK_STATUSES,
  AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS,
  AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION,
  AIDEN_REMOTE_CHAT_AGENT_STATES,
  AIDEN_REMOTE_CHAT_AGENT_ROLES,
  AIDEN_REMOTE_CHAT_AGENT_MILESTONES,
  AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES,
  AIDEN_REMOTE_CHAT_AGENT_NOTICES,
  AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS,
  AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS,
  AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS,
  AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS,
  AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION,
  AIDEN_REMOTE_BOT_SESSION_STATES,
  AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS,
  AIDEN_REMOTE_BOT_HEALTH_STATES,
  AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES,
  AIDEN_REMOTE_BOT_LAST_TURN_ENDS,
  AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES,
  AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES,
  AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS,
  AIDEN_REMOTE_BOT_WHEN_BUSY_MODES,
  AIDEN_REMOTE_BOT_HANDOFF_KINDS,
  AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES,
  AIDEN_REMOTE_BOT_ISSUE_KINDS,
  AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES,
  AIDEN_REMOTE_BOT_ROUTINE_RESULTS,
  AIDEN_REMOTE_LEGACY_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE,
  AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE,
  AIDEN_REMOTE_SKILL_SOURCES,
  AIDEN_REMOTE_SCHEDULE_CARD_CAPABILITIES,
  AIDEN_REMOTE_BOT_IMAGE_CAPABILITIES,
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
  AIDEN_REMOTE_ATTACHMENT_NAME_HEADER,
  AIDEN_REMOTE_SERVER_HOST_PLATFORMS,
  AIDEN_REMOTE_SERVER_HOST_KINDS,
  AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS,
  AIDEN_REMOTE_INBOX_HINT_DOMAINS,
  AIDEN_REMOTE_INBOX_EVENTS_CAPABILITIES,
  AIDEN_REMOTE_RUN_PROMPT_SNAPSHOT_CAPABILITIES,
} from "./revisions.js";

export type AidenRemoteProgressCapability = (typeof AIDEN_REMOTE_PROGRESS_CAPABILITIES)[number];

export type AidenRemoteMobileSimulatorCapability =
  (typeof AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES)[number];

export type AidenRemoteHostCapability = (typeof AIDEN_REMOTE_HOST_CAPABILITIES)[number];

export type AidenRemoteBotHandoffCapability =
  (typeof AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES)[number];

export type AidenRemoteBotIssueCapability = (typeof AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES)[number];

export type AidenRemoteNegotiableCapability = (typeof AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES)[number];

export type AidenRemoteCapability = (typeof AIDEN_REMOTE_CAPABILITIES)[number];

export type AidenRemoteHostPlatform = (typeof AIDEN_REMOTE_HOST_PLATFORMS)[number];

export type AidenRemoteHostFeedEventType = (typeof AIDEN_REMOTE_HOST_FEED_EVENT_TYPES)[number];

export type AidenRemoteRunState = (typeof AIDEN_REMOTE_RUN_STATES)[number];

export type AidenRemoteRunInputMode = ChatRunInputMode;

export type AidenRemoteEventType = (typeof AIDEN_REMOTE_EVENT_TYPES)[number];

export type AidenRemoteErrorCode = (typeof AIDEN_REMOTE_ERROR_CODES)[number];

export interface AidenRemoteErrorEnvelope {
  error: {
    code: AidenRemoteErrorCode;
    message: string;
    requestId: string;
    retryable: boolean;
    details?: {
      currentRevision?: string;
      retryAfterSeconds?: number;
      chatId?: string;
      minimumClientVersion?: string;
      limit?: number;
      field?: string;
      /** The winning decision on `approval_resolved` (run control only). */
      decision?: AidenRemoteResolvedApprovalDecision;
      /** The winning outcome on a run-control `question_already_resolved`. */
      outcome?: AidenRemoteResolvedQuestionOutcome;
      /** When the winning resolution was committed, on either of the above. */
      resolvedAt?: string;
      /**
       * Revision 64, only to a device holding `chat:continue-in-new-chat`: which
       * folder is gone on a turn's `workspace_unavailable`. Never a path.
       */
      reason?: AidenRemoteWorkspaceUnavailableReason;
      /** Revision 64: whether `POST /chats/{chatId}/fork` with `continueIn` can continue this chat. */
      canContinueInNewChat?: boolean;
    };
  };
}

export type AidenRemoteWorkspaceUnavailableReason =
  (typeof AIDEN_REMOTE_WORKSPACE_UNAVAILABLE_REASONS)[number];

export type AidenRemoteResolvedApprovalDecision = "allow" | "deny" | "expired" | "cancelled";

export type AidenRemoteResolvedQuestionOutcome = "answered" | "expired" | "cancelled";

export interface AidenRemoteStreamEvent {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  streamId: string;
  sequence: number;
  timestamp: string;
  type: AidenRemoteEventType;
  terminal: boolean;
  payload: Record<string, unknown>;
}

export type AidenRemoteChatTaskStatus = (typeof AIDEN_REMOTE_CHAT_TASK_STATUSES)[number];

export type AidenRemoteChatTaskUnavailableReason =
  (typeof AIDEN_REMOTE_CHAT_TASK_UNAVAILABLE_REASONS)[number];

export interface AidenRemoteChatTask {
  id: number;
  subject: string;
  status: AidenRemoteChatTaskStatus;
  activeForm?: string;
  blockedBy?: number[];
}

interface AidenRemoteChatTaskProgressBase {
  version: typeof AIDEN_REMOTE_CHAT_TASK_PROGRESS_VERSION;
  chatId: string;
  /**
   * Opaque projection-authority epoch. It changes when the Mac rebuilds its
   * progress projection (for example after restart); clients reset revision
   * comparisons whenever it changes.
   */
  epoch: string;
  revision: number;
  updatedAt: string;
}

export type AidenRemoteChatTaskProgress = AidenRemoteChatTaskProgressBase &
  (
    | {
        availability: "ready";
        tasks: AidenRemoteChatTask[];
      }
    | {
        availability: "unavailable";
        unavailableReason: AidenRemoteChatTaskUnavailableReason;
        tasks: [];
      }
  );

export type AidenRemoteChatAgentState = (typeof AIDEN_REMOTE_CHAT_AGENT_STATES)[number];

export type AidenRemoteChatAgentRole = (typeof AIDEN_REMOTE_CHAT_AGENT_ROLES)[number];

export type AidenRemoteChatAgentMilestone = (typeof AIDEN_REMOTE_CHAT_AGENT_MILESTONES)[number];

export type AidenRemoteChatAgentAcceptanceStatus =
  (typeof AIDEN_REMOTE_CHAT_AGENT_ACCEPTANCE_STATUSES)[number];

export type AidenRemoteChatAgentNotice = (typeof AIDEN_REMOTE_CHAT_AGENT_NOTICES)[number];

export type AidenRemoteChatAgentRosterUnavailableReason =
  (typeof AIDEN_REMOTE_CHAT_AGENT_ROSTER_UNAVAILABLE_REASONS)[number];

export type AidenRemoteChatAgentWorktreeDisposition =
  (typeof AIDEN_REMOTE_CHAT_AGENT_WORKTREE_DISPOSITIONS)[number];

/**
 * Contract revision 71 (`agents:worktrees`): sanitized, host-path-free summary
 * of a delegated agent's isolated Git worktree.
 */
export interface AidenRemoteChatAgentWorktree {
  branch: string;
  disposition: AidenRemoteChatAgentWorktreeDisposition;
  changedFileCount: number;
  aheadCommitCount: number;
  changedFiles: string[];
  truncated: boolean;
  statLine?: string;
}

export type AidenRemoteChatAgentExecution = (typeof AIDEN_REMOTE_CHAT_AGENT_EXECUTIONS)[number];

export type AidenRemoteChatAgentQuestionKind =
  (typeof AIDEN_REMOTE_CHAT_AGENT_QUESTION_KINDS)[number];

/**
 * Contract revision 74 (`agents:questions-v1`): pending blocking question from
 * a delegated agent via `contact_supervisor`. `questionId` is a
 * projection-minted opaque public identifier; private escalation/run/workspace
 * identifiers never cross this boundary.
 */
export interface AidenRemoteChatAgentQuestion {
  questionId: string;
  kind: AidenRemoteChatAgentQuestionKind;
  summary: string;
  options?: string[];
  askedAt: string;
  expiresAt: string;
}

/**
 * One delegated-agent record in the public roster. `agentId` is a
 * projection-minted public identifier; private run/session/group/generation/
 * child/workspace identifiers never cross this boundary.
 */
/**
 * Contract revision 79 (`agents:workflows-v1`): closed display-only workflow lane
 * and stage progress summary. Raw stage handoffs, prompts, `outputSchema`, paths,
 * and `skipReason` free-text never enter this contract.
 */
export interface AidenRemoteChatAgentWorkflow {
  workflowId: string;
  workflowLabel?: string;
  laneId: string;
  laneLabel?: string;
  laneIndex: number;
  stageKey: string;
  stageIndex: number;
  stageCount: number;
  laneStatus: SubagentWorkflowLaneStatus;
  blockedByStageKey?: string;
  isolation?: SubagentWorkflowIsolation;
}

export interface AidenRemoteChatAgent {
  agentId: string;
  parentAgentId?: string;
  depth: number;
  revision: number;
  role: AidenRemoteChatAgentRole;
  label: string;
  taskPreview: string;
  state: AidenRemoteChatAgentState;
  activity?: string;
  startedAt: string;
  updatedAt: string;
  finishedAt?: string;
  modelId: string;
  turns: number;
  tools: number;
  tokens: number;
  milestones?: AidenRemoteChatAgentMilestone[];
  notices?: AidenRemoteChatAgentNotice[];
  error?: string;
  warnings?: string[];
  /** Contract revision 71, only for devices holding `agents:worktrees` with `agents:read`. */
  worktree?: AidenRemoteChatAgentWorktree;
  /** Contract revision 72, only for devices holding `agents:background-v1` with `agents:read`. */
  execution?: AidenRemoteChatAgentExecution;
  /** Contract revision 74, only for devices holding `agents:questions-v1` with `agents:read`. */
  pendingQuestion?: AidenRemoteChatAgentQuestion;
  /** Contract revision 75, only for devices holding `agents:acceptance-v1` with `agents:read`. */
  acceptanceStatus?: AidenRemoteChatAgentAcceptanceStatus;
  /** Contract revision 76, only for devices holding `agents:custom-v1` with `agents:read`. */
  agentName?: string;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  modelLabel?: string;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  effort?: GenerationThinkingLevel;
  /** Contract revision 77, only for devices holding `agents:usage-v1` with `agents:read`. */
  usage?: SubagentRunUsageSummaryV2;
  /** Contract revision 78, only for devices holding `agents:watchdog-v1` with `agents:read`. */
  watchdogStatus?: SubagentWatchdogStatus;
  /** Contract revision 79, only for devices holding `agents:workflows-v1` with `agents:read`. */
  workflow?: AidenRemoteChatAgentWorkflow;
  /** Contract revision 80, only for devices holding `agents:workflow-resume-v1` with `agents:workflows-v1` and `agents:read`. */
  canResumeWorkflow?: boolean;
}

/**
 * One historical public turn that can be selected when reloading an agent
 * roster. It carries no transcript or private generation identity.
 */
export interface AidenRemoteChatPreviousTurn {
  turnId: string;
  startedAt: string;
}

interface AidenRemoteChatAgentRosterBase {
  version: typeof AIDEN_REMOTE_CHAT_AGENT_ROSTER_VERSION;
  chatId: string;
  turnId?: string;
  previousTurns?: AidenRemoteChatPreviousTurn[];
  epoch: string;
  revision: number;
  updatedAt: string;
}

export type AidenRemoteChatAgentRoster = AidenRemoteChatAgentRosterBase &
  (
    | {
        availability: "ready";
        agents: AidenRemoteChatAgent[];
      }
    | {
        availability: "unavailable";
        unavailableReason: AidenRemoteChatAgentRosterUnavailableReason;
        agents: [];
      }
  );

/**
 * Additive post-pairing capability negotiation. `accepts` may only name
 * members of `AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES`; the response returns the
 * device's complete updated grant list.
 */
export interface AidenRemoteDeviceCapabilitiesUpdateRequest {
  accepts: AidenRemoteNegotiableCapability[];
}

export interface AidenRemoteDeviceCapabilitiesUpdateResponse {
  capabilities: AidenRemoteCapability[];
  lastEventLoopStall?: AidenRemoteEventLoopStall;
}

export type AidenRemoteBotSessionStateKind = (typeof AIDEN_REMOTE_BOT_SESSION_STATES)[number];

export type AidenRemoteBotSessionBlockedReason =
  (typeof AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS)[number];

export type AidenRemoteBotHealth = (typeof AIDEN_REMOTE_BOT_HEALTH_STATES)[number];

/**
 * Colour plus shape (contract revision 25). Clients may still send the retired
 * `eyes`/`detail` axes; the host accepts and ignores them and never emits them.
 */
export interface AidenRemoteBotAvatarRecipe {
  version: 1;
  shape: "wisp" | "orb" | "drop" | "hex" | "cloud" | "peak" | "squircle" | "capsule";
  color: (typeof AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES)[number];
}

/** Legacy string avatar ids were retired in contract revision 25. */
export type AidenRemoteBotSemanticAvatar = AidenRemoteBotAvatarRecipe;

export interface AidenRemoteBotAvatarAsset {
  assetRevision: string;
  mimeType: "image/png";
  width: 512;
  height: 512;
  byteSize: number;
}

export interface AidenRemoteBotAvatarView {
  semantic: AidenRemoteBotSemanticAvatar;
  asset?: AidenRemoteBotAvatarAsset;
}

export interface AidenRemoteBotSummaryBase {
  id: string;
  name: string;
  purpose: string;
  avatar: AidenRemoteBotAvatarView;
  createdAt: string;
  updatedAt: string;
  revision: string;
}

export type AidenRemoteBotSummary = AidenRemoteBotSummaryBase & {
  health: AidenRemoteBotHealth;
  /** Present when the host advertises `bot-durable-session-v1`. */
  sessionState?: AidenRemoteBotSessionStateKind;
  /**
   * Contract revision 37, only for `bot:handoffs` devices: whether the person
   * paused the Bot. A summary carries it only as `true`; a detail always
   * carries it for those devices.
   */
  paused?: boolean;
  /**
   * Contract revision 42, only for `bot:issues` devices: how many open issues
   * the Bot's card list holds. Sent only while it is above zero.
   */
  issueCount?: number;
  /**
   * Contract revision 68, only on `GET /bots` for `bot:needs-you` devices: an
   * approval, a question, a hand-off or an open issue waits on the person.
   * Sent only as `true`.
   */
  needsYou?: true;
  /**
   * Contract revision 71, only on `GET /bots` for `bot:last-active` devices:
   * when the Bot last did something (a message, a turn, a routine run).
   */
  lastActiveAt?: string;
  /**
   * Contract revision 71, only on `GET /bots` for `bot:last-active` devices:
   * how the Bot's last turn ended when it did not finish cleanly.
   */
  lastTurnEnd?: AidenRemoteBotLastTurnEnd;
};

export type AidenRemoteBotLastTurnEnd = (typeof AIDEN_REMOTE_BOT_LAST_TURN_ENDS)[number];

export interface AidenRemoteBotCustomSelection {
  fileScopeIds: string[];
  shellEnabled: boolean;
  connectionIds: string[];
  skillIds: string[];
  otherCapabilityIds: string[];
  providerId: string;
  modelId: string;
}

export interface AidenRemoteBotAccessViewBase {
  botId: string;
  revision: string;
  policyEpoch: string;
  summary: string;
}

export type AidenRemoteBotAccessView = AidenRemoteBotAccessViewBase &
  (
    | { accessMode: "full"; custom?: never }
    | { accessMode: "custom"; custom: AidenRemoteBotCustomSelection }
  );

export type AidenRemoteBotDetail = AidenRemoteBotSummary & {
  instructions: string;
  access: AidenRemoteBotAccessView;
  modelSelection?: { providerId: string; modelId: string };
  visionModelSelection?: { providerId: string; modelId: string };
  /** Contract revision 30, only for devices holding `bot:activity`. */
  chatActivity?: AidenRemoteBotChatActivity;
  botMessaging?: { receive: boolean; send: boolean };
};

export interface AidenRemoteBotList {
  messaging?: { enabled: boolean };
  bots: AidenRemoteBotSummary[];
  maxBots: number;
}

export interface AidenRemoteBotCreateRequest {
  name: string;
  /** Optional on the wire (revision 61); absent reads as "". */
  purpose: string;
  /** Optional on the wire (revision 61); absent reads as `BOT_STARTER_INSTRUCTIONS`. */
  instructions: string;
  avatar: AidenRemoteBotSemanticAvatar;
  /** Omitted means Full access (contract revision 25 dropped the notice wall). */
  access?: AidenRemoteBotAccessUpdateRequest;
}

export interface AidenRemoteBotIdentityPatchRequest {
  name?: string;
  purpose?: string;
  instructions?: string;
  avatar?: AidenRemoteBotSemanticAvatar;
  /** Contract revision 30, only on hosts announcing `bot-activity-v1`. Absent keeps the saved choice. */
  chatActivity?: AidenRemoteBotChatActivity;
  botMessaging?: { receive?: boolean; send?: boolean };
}

export interface AidenRemoteBotConversationItemBase {
  chatId: string;
  botId: string;
  title: string;
  createdAt: string;
  updatedAt: string;
  revision: string;
  preview?: string;
}

export type AidenRemoteBotConversationItem = AidenRemoteBotConversationItemBase &
  (
    | {
        activityState: "waiting_for_approval";
        canRespondToApproval: boolean;
      }
    | {
        activityState: "idle" | "queued" | "running" | "reconciling";
        canRespondToApproval: false;
      }
  );

export interface AidenRemoteBotConversationPage {
  conversations: AidenRemoteBotConversationItem[];
  nextCursor?: string;
}

export interface AidenRemoteBotConversationQuery {
  cursor?: string;
  query?: string;
  botId?: string;
  limit?: number;
}

export type AidenRemoteBotChatCreateRequest =
  | { providerId?: never; modelId?: never }
  | { providerId: string; modelId: string };

export interface AidenRemoteBotCapabilityOption {
  id: string;
  label: string;
  available: boolean;
  description?: string;
}

export interface AidenRemoteBotFileScopeOption extends AidenRemoteBotCapabilityOption {
  kind: "full_mac" | "bot_home" | "approved_location";
}

export interface AidenRemoteBotModelOption {
  id: string;
  label: string;
  available: boolean;
  supportsImages: boolean;
}

export interface AidenRemoteBotProviderOption {
  id: string;
  label: string;
  available: boolean;
  models: AidenRemoteBotModelOption[];
}

export interface AidenRemoteBotCapabilityCatalog {
  revision: string;
  providers: AidenRemoteBotProviderOption[];
  fileScopes: AidenRemoteBotFileScopeOption[];
  shellAvailable: boolean;
  connections: AidenRemoteBotCapabilityOption[];
  skills: AidenRemoteBotCapabilityOption[];
  /** Legacy omission means enabled; false temporarily suppresses saved grants. */
  skillsEnabled?: boolean;
  otherCapabilities: AidenRemoteBotCapabilityOption[];
}

export type AidenRemoteBotAccessUpdateRequest =
  | {
      accessMode: "full";
      catalogRevision: string;
      confirmedForeground: true;
      providerId?: string;
      modelId?: string;
      visionModel?: { providerId: string; modelId: string } | null;
    }
  | {
      accessMode: "custom";
      catalogRevision: string;
      custom: AidenRemoteBotCustomSelection;
      visionModel?: { providerId: string; modelId: string } | null;
    };

export interface AidenRemoteBotAvatarUploadRequest {
  mimeType: "image/png" | "image/jpeg";
  data: string;
}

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

export type AidenRemoteConnectCardStatus = "pending" | "connected" | "dismissed";

export type AidenRemoteBotSessionEntry =
  | {
      type: "message";
      id: string;
      role: "user" | "assistant";
      text: string;
      createdAt?: string;
      /** Routine name shown above a routine's turn. */
      label?: string;
      /** An assistant answer that was cut off. */
      interrupted?: true;
      /**
       * Contract revision 30, only for devices holding `bot:activity`: the
       * submission this person's own message was sent as (the send receipt's
       * and the queued list's `submissionId`), so a phone settles its
       * optimistic bubble exactly. Never on a routine's input or a question
       * answer, and omitted when the Mac no longer knows it.
       */
      submissionId?: string;
    }
  | {
      type: "connect_card";
      id: string;
      pluginId: string;
      name: string;
      iconId: string;
      reason: string;
      status: AidenRemoteConnectCardStatus;
    }
  | { type: "notice"; id: string; notice: "session_reset" }
  /**
   * A reply that failed. Clients show "I couldn't finish that reply."; on the
   * newest entry, Retry posts `retryText` as a new message with a new key.
   * `retryText` is omitted when there is nothing to resend.
   */
  | { type: "failed_turn"; id: string; createdAt?: string; retryText?: string }
  /** Revision 59, only for `bot:peers`: quiet exchange navigation, never message authority. */
  | {
      type: "peer";
      id: string;
      exchangeId: string;
      direction: "sent" | "received";
      peerBotId: string;
      peerName: string;
      messageKind: "request" | "question" | "status" | "fyi" | "result";
      createdAt?: string;
      final?: true;
    }
  /**
   * Contract revision 27, only for devices holding `bot:cards`: the Bot saved
   * something to its memory. Clients show a quiet "Memory updated" line.
   */
  /**
   * `text` (contract revision 71, only for `bot:memory-text` devices): what
   * the Bot wrote to its memory in that save, at most
   * `AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS` characters.
   */
  | { type: "memory_update"; id: string; createdAt?: string; text?: string }
  /**
   * Contract revision 27, only for devices holding `bot:cards`: a routine the
   * Bot suggested. A pending card is answered through
   * `POST /bots/{botId}/routine-proposals/{proposalId}/respond`.
   */
  | {
      type: "routine_proposal";
      id: string;
      proposalId: string;
      name: string;
      prompt: string;
      label: string;
      status: AidenRemoteBotRoutineProposalStatus;
      routineId?: string;
      createdAt?: string;
    }
  /**
   * Contract revision 45, only for devices holding `bot:images`: an image the
   * Bot shared. The bytes are read from
   * `GET /bots/{botId}/session/images/{id}`, never sent in the session.
   */
  | {
      type: "shared_image";
      id: string;
      name: string;
      mimeType: AidenRemoteBotSharedImageMimeType;
      /** Bytes, at most `AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES`. */
      size: number;
    }
  /**
   * Contract revision 61: `settings_change` only for `bot:settings-changes`
   * devices; `skill_proposal`, `lesson` and `memory_tidy` only for
   * `bot:suggestions` devices (`aiden-remote-bot-ux.ts`).
   */
  | AidenRemoteBotUxEntry;

export type AidenRemoteBotSharedImageMimeType =
  (typeof AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES)[number];

export type AidenRemoteBotRoutineProposalStatus =
  (typeof AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES)[number];

export interface AidenRemoteBotMemoryEntry {
  /** Content-addressed: first 16 hex of sha256(target + "\0" + text). */
  id: string;
  text: string;
}

export interface AidenRemoteBotMemoryStore {
  entries: AidenRemoteBotMemoryEntry[];
  usedChars: number;
  limitChars: number;
  overBudget: boolean;
}

/** `GET /bots/{botId}/memory`: what the Bot remembers (`bot:read` + `chat:read`). */
export interface AidenRemoteBotMemory {
  botId: string;
  revision: string;
  /** False when a memory file could not be read; only `clear` is offered. */
  readable: boolean;
  /** The Bot's own notes (MEMORY.md). */
  memory: AidenRemoteBotMemoryStore;
  /** What it knows about the person (USER.md). */
  user: AidenRemoteBotMemoryStore;
  /** Newest write, or null when nothing was ever saved. */
  updatedAt: string | null;
}

export type AidenRemoteBotMemoryTarget = "memory" | "user";

export type AidenRemoteBotMemoryEdit =
  | {
      kind: "replace";
      target: AidenRemoteBotMemoryTarget;
      entryId: string;
      text: string;
    }
  | { kind: "remove"; target: AidenRemoteBotMemoryTarget; entryId: string }
  | { kind: "clear" };

/** `POST /bots/{botId}/memory/edits` body (`Idempotency-Key` required). */
export interface AidenRemoteBotMemoryEditRequest {
  edit: AidenRemoteBotMemoryEdit;
}

export interface AidenRemoteBotMemoryEditResponse {
  ok: true;
  view: AidenRemoteBotMemory;
}

/** `POST /bots/{botId}/routine-proposals/{proposalId}/respond` body. */
export interface AidenRemoteBotRoutineProposalRespondRequest {
  decision: "accept" | "dismiss";
}

/** The settled answer; the same on every repeat, from any device. */
export interface AidenRemoteBotRoutineProposalRespondResult {
  status: Exclude<AidenRemoteBotRoutineProposalStatus, "pending">;
  routineId?: string;
}

export interface AidenRemoteBotRoutineSuggestion {
  id: "daily-check-in";
  name: string;
  prompt: string;
  schedule: AidenRemoteBotRoutineSchedule;
  /** Host-formatted friendly schedule. */
  label: string;
}

/** `GET /bots/{botId}/routine-suggestions`: empty once the Bot has any routine. */
export interface AidenRemoteBotRoutineSuggestionList {
  suggestions: AidenRemoteBotRoutineSuggestion[];
}

export type AidenRemoteBotNotificationKind =
  (typeof AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS)[number];

/**
 * One item the phone feed may announce once. Routine results are the
 * revision-27 shape (`kind` absent means `"routine"`); contract revision 42
 * adds `kind: "issue"` for a "Needs you" card a `bot:issues` device receives,
 * whose `routineName` is the card's title and which carries no `routineId` or
 * `status`.
 */
export interface AidenRemoteBotRoutineNotification {
  /** The routine run id; clients post `aiden.bot-routine.<id>` once. */
  id: string;
  /** Revision 42 adds issue; revision 54 adds message; absent means routine. */
  kind?: AidenRemoteBotNotificationKind;
  botId: string;
  botName: string;
  /** Routine results only. */
  routineId?: string;
  /** The item's title: the routine's name, or an issue's title. */
  routineName: string;
  /** Routine results only: how the run ended. */
  status?: "succeeded" | "failed";
  finishedAt: string;
  /** First 160 characters of the reply (redacted), or a fixed failure line. */
  preview: string;
}

/** `GET /bots/routine-notifications?since=`: newest first, at most 100. */
export interface AidenRemoteBotRoutineNotificationList {
  notifications: AidenRemoteBotRoutineNotification[];
  /** Host time; pass it as the next `since`. */
  now: string;
}

export type AidenRemoteBotWhenBusy = (typeof AIDEN_REMOTE_BOT_WHEN_BUSY_MODES)[number];

/** What a Bot in a running turn is doing (spec §5). Exactly these keys cross the wire (§11). */
export interface AidenRemoteBotSessionActivity {
  /** A §5 phase id. Clients render an id they do not know as `working`. */
  phase: string;
  /** The connection's label for `app`, at most 40 code points. */
  app?: string;
  /** When the turn started: the Mac's clock, milliseconds since 1970. */
  startedAt: number;
}

/** A message waiting for the running turn: `steer` joins it, `queue` runs after it. */
export interface AidenRemoteBotQueuedMessage {
  submissionId: string;
  mode: AidenRemoteBotWhenBusy;
  text: string;
}

/** A Bot's Chat activity choice (spec §7). */
export interface AidenRemoteBotChatActivity {
  level: BotChatActivityLevel;
  wording: BotChatActivityWording;
}

/** State of a Bot's one durable conversation. */
export interface AidenRemoteBotSessionStateView {
  state: AidenRemoteBotSessionStateKind;
  /** True exactly when `state` is `interrupted`. */
  interrupted: boolean;
  /** Only while interrupted: why Resume is refused. */
  blocked?: AidenRemoteBotSessionBlockedReason;
}

/** One option of an A–E quick-reply question. */
export interface AidenRemoteBotQuestionOption {
  label: string;
  description: string;
}

/** One question of a Bot's quick-reply card (the legacy `ask_user_question` shape). */
export interface AidenRemoteBotQuestionItem {
  question: string;
  header: string;
  multiSelect: boolean;
  options: AidenRemoteBotQuestionOption[];
}

/** A question the Bot is waiting on. Answered by `waitId`, once. */
export interface AidenRemoteBotQuestion {
  waitId: string;
  toolCallId: string;
  questions: AidenRemoteBotQuestionItem[];
}

/**
 * A tool call the Bot is waiting to have approved. Answered once, by `waitId`,
 * through `POST /approvals/{waitId}/respond` (`approval:respond` plus
 * `bot:read` and `bot:write`). `canAllow` false: a phone may only deny it
 * (Computer Use is allowed on the Mac).
 */
export type AidenRemoteBotAllowedEntry =
  | {
      id: string;
      kind: "rule";
      what: string;
      addedAt: string;
      uses: number;
      lastUsedAt?: string;
    }
  | { id: string; kind: "folder"; what: string; addedAt: string };

export interface AidenRemoteBotAllowedList {
  botId: string;
  entries: AidenRemoteBotAllowedEntry[];
  nextCursor?: string;
}

export interface AidenRemoteBotApproval {
  waitId: string;
  toolCallId: string;
  toolName: string;
  summary: string;
  canAllow: boolean;
  /** Only bot:allowed holders, on an offered card. Never the private class key. */
  alwaysCount?: number;
  /** Contract revision 61, only for `approval:cards` holders: the typed card. Its Always button only for `bot:allowed` holders. */
  card?: ApprovalCard;
}

/**
 * `POST /bots/{botId}/questions/{waitId}/answer`: the same body as a workspace
 * chat's question response. The `Idempotency-Key` header is the request UUID.
 */
export type AidenRemoteBotQuestionAnswerRequest = AidenRemoteQuestionRespondRequest;

/** The same receipt on every repeat of one request UUID. */
export interface AidenRemoteBotQuestionAnswerReceipt {
  waitId: string;
}

export type AidenRemoteBotHandoffKind = (typeof AIDEN_REMOTE_BOT_HANDOFF_KINDS)[number];

export type AidenRemoteBotHandoffOutcome = (typeof AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES)[number];

/**
 * Contract revision 37, only for `bot:handoffs` devices: a step the Bot hands
 * back to the person ("Your turn: …"), answered once by `waitId` with Done or
 * Skip. A `sign_in` hand-off is finished on the Mac (the Bot's own browser);
 * a phone may only skip it or ask the Mac to open it.
 */
export interface AidenRemoteBotHandoff {
  waitId: string;
  kind: AidenRemoteBotHandoffKind;
  /** The card's title after "Your turn: ". */
  action: string;
  why?: string;
  /** An https page that helps. */
  open?: { url: string };
  /**
   * Contract revision 40: present, as `false`, only on a card whose answer
   * may carry no note (a password-or-code rule opened it). Absent means a
   * note is welcome.
   */
  takesNote?: false;
  /**
   * Contract revision 43: present, as `true`, only on an action card whose
   * step is on the Bot's own browser or computer, for a device holding
   * `bot:handoff-on-mac`. Such a card never carries `open`; the device offers
   * Finish on your Mac (`open-on-mac`) beside Done and Skip.
   */
  onMac?: true;
}

/** `POST /bots/{botId}/handoffs/{waitId}/answer`. A non-blank `note` is at most 4,000 characters. */
export interface AidenRemoteBotHandoffAnswerRequest {
  outcome: AidenRemoteBotHandoffOutcome;
  note?: string;
}

/** The same receipt on every repeat of one request UUID. */
export interface AidenRemoteBotHandoffAnswerReceipt {
  waitId: string;
}

/**
 * `POST /bots/{botId}/handoffs/{waitId}/open-on-mac`: whether the Mac brought
 * the card forward (the Bot's chat, and for a sign-in the Bot's own browser
 * when it has one). It posts no notification.
 */
export interface AidenRemoteBotHandoffOpenOnMacReceipt {
  waitId: string;
  opened: boolean;
}

/** Revision 55, only for devices holding bot:access-requests. */
export interface AidenRemoteBotAccessRequest {
  waitId: string;
  target: "folder" | "whole_mac";
  label: string;
  place?: string;
  why: string;
  choices: BotAccessChoice[];
  /** Revision 57, only holders of both bot:allowed and bot:access-requests. */
  approvalCount?: number;
}

export interface AidenRemoteBotAccessAnswerRequest {
  choice: BotAccessChoice;
}

export interface AidenRemoteBotAccessAnswerReceipt {
  answered: true;
  savedForFuture?: true;
}

export type AidenRemoteBotIssueKind = (typeof AIDEN_REMOTE_BOT_ISSUE_KINDS)[number];

/**
 * One action a phone may take on a card. `open_settings` is desktop-only (its
 * sections are the Bot's Advanced page and Providers settings), so it never
 * crosses the wire: a card that offered only that shows "Open on your Mac".
 */
export type AidenRemoteBotIssueAction = Exclude<BotIssueAction, { kind: "open_settings" }>;

/**
 * Contract revision 42, only for `bot:issues` devices: one host-owned "Needs
 * you" card. The Bot's model never raises one, and `open_settings` is not sent
 * as an action. `title` is at most 80 characters and `body` at most 280 (the
 * same bounds the desktop card uses).
 */
export interface AidenRemoteBotIssue {
  id: string;
  kind: AidenRemoteBotIssueKind;
  title: string;
  body: string;
  routineId?: string;
  /** Offered actions in card order, at most two; the last one is primary. */
  actions: AidenRemoteBotIssueAction[];
  createdAt: string;
  /** Settled issues carry `true` and offer no action a phone may take. */
  resolved: boolean;
}

/** `POST /bots/{botId}/issues/{issueId}/act`. */
export interface AidenRemoteBotIssueActRequest {
  action: AidenRemoteBotIssueAction;
}

/**
 * `{ result: "done" }` when the host carried the action out (and settled the
 * card, unless the action only opens a surface), `{ result: "not_open" }` when
 * the issue is gone or already settled.
 */
export interface AidenRemoteBotIssueActReceipt {
  result: "done" | "not_open";
}

/** Revision 56. Display-only plan; private authorization and runtime identities stay on the host. */
export interface AidenRemoteBotPlan {
  planId: string;
  status: "pending" | "active" | "finished" | "stopped" | "expired";
  title: string;
  why: string;
  steps: { text: string; status: "pending" | "done" | "skipped" }[];
  items: { line: string; details: string[]; used?: number; max?: number }[];
  expiresAt?: string;
  from?: string;
}

export interface AidenRemoteBotPlanRespondRequest {
  decision: "approve" | "not_now" | "stop";
}

export interface AidenRemoteBotPlanRespondReceipt {
  planId: string;
  status: Exclude<AidenRemoteBotPlan["status"], "pending">;
}

/** `GET /bots/{botId}/session`: the newest entries plus the in-flight partial. */
export interface AidenRemoteBotSession extends AidenRemoteBotSessionStateView {
  botId: string;
  /** Changes whenever the Bot's session is reopened on the host. */
  epoch: string;
  /** Last event sequence folded into this snapshot, within `epoch`. */
  seq: number;
  /** In-flight assistant text of the running (or paused) turn. */
  partial?: string;
  entries: AidenRemoteBotSessionEntry[];
  hasOlder: boolean;
  /** The question the Bot is waiting on, or null. */
  question: AidenRemoteBotQuestion | null;
  /** The oldest tool approval the Bot is waiting on, or null. */
  approval: AidenRemoteBotApproval | null;
  /** Revision 30, only for `bot:activity` devices: what the running turn is doing, or null. */
  activity?: AidenRemoteBotSessionActivity | null;
  /** Revision 30, only for `bot:activity` devices: the person's messages waiting for the turn. */
  queued?: AidenRemoteBotQueuedMessage[];
  /** Revision 37, only for `bot:handoffs` devices: the hand-off the Bot is waiting on, or null. */
  handoff?: AidenRemoteBotHandoff | null;
  accessRequest?: AidenRemoteBotAccessRequest | null;
  /** Present only for bot:plans holders; null clears the current card. */
  plan?: AidenRemoteBotPlan | null;
  /** Revision 42, only for `bot:issues` devices: the Bot's issue cards, oldest first. */
  issues?: AidenRemoteBotIssue[];
}

/**
 * Revision 67, `GET /bots/{botId}/session/entries?before=&limit=`: the entries
 * just older than `before`, oldest first, as the device's session shows them.
 * `epoch` is the session the page belongs to; a page from another epoch does
 * not join the transcript the device holds.
 */
export interface AidenRemoteBotSessionEntriesPage {
  botId: string;
  epoch: string;
  entries: AidenRemoteBotSessionEntry[];
  hasOlder: boolean;
}

/**
 * Revision 67, `POST /bots/{botId}/queued/{submissionId}/withdraw`: what
 * became of the queued message. `started` means its turn already began, so it
 * stays in the chat; `gone` means the host no longer has it to take back.
 */
export interface AidenRemoteBotQueuedWithdrawReceipt {
  submissionId: string;
  outcome: (typeof AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES)[number];
}

export type AidenRemoteBotSessionEventPayload =
  | { type: "snapshot"; payload: { session: AidenRemoteBotSession } }
  | { type: "partial"; payload: { text: string } }
  | { type: "entry"; payload: { entry: AidenRemoteBotSessionEntry } }
  | { type: "state"; payload: AidenRemoteBotSessionStateView }
  | { type: "question"; payload: { question: AidenRemoteBotQuestion | null } }
  | { type: "approval"; payload: { approval: AidenRemoteBotApproval | null } }
  | {
      type: "activity";
      payload: { activity: AidenRemoteBotSessionActivity | null };
    }
  | { type: "queued"; payload: { queued: AidenRemoteBotQueuedMessage[] } }
  | { type: "plan"; payload: { plan: AidenRemoteBotPlan | null } }
  | {
      type: "access_request";
      payload: { accessRequest: AidenRemoteBotAccessRequest | null };
    }
  | { type: "handoff"; payload: { handoff: AidenRemoteBotHandoff | null } }
  | { type: "issues"; payload: { issues: AidenRemoteBotIssue[] } }
  | { type: "closed"; payload: Record<string, never> };

/** One frame of `GET /bots/{botId}/session/events`. */
export type AidenRemoteBotSessionEvent = {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  botId: string;
  epoch: string;
  seq: number;
} & AidenRemoteBotSessionEventPayload;

export interface AidenRemoteBotMessageRequest {
  text: string;
  /** Revision 30, only on hosts announcing `bot-activity-v1`. Absent queues, as before. */
  whenBusy?: AidenRemoteBotWhenBusy;
  /** Revision 33, only on hosts announcing `bot-attachments-v1`: staged uploads, sent once. */
  attachmentIds?: string[];
}

export interface AidenRemoteBotMessageReceipt extends AidenRemoteBotSessionStateView {
  submissionId: string;
  deduped: boolean;
}

export type AidenRemoteBotRoutineSchedule =
  | { kind: "once"; date: string; time: string }
  | { kind: "daily"; time: string }
  | { kind: "weekdays"; time: string }
  | { kind: "weekly"; days: number[]; time: string }
  | { kind: "monthly"; day: number; time: string };

export interface AidenRemoteBotRoutine {
  id: string;
  botId: string;
  name: string;
  /** "What should it do?" */
  message: string;
  /** Null only for a stored routine whose schedule became unreadable. */
  schedule: AidenRemoteBotRoutineSchedule | null;
  timezone: string;
  /** Host-formatted friendly schedule, e.g. "Weekdays at 8:00 AM". */
  label: string;
  enabled: boolean;
  nextRunAt?: string;
  lastRunAt?: string;
  lastResult?: (typeof AIDEN_REMOTE_BOT_ROUTINE_RESULTS)[number];
  lastError?: string;
  updatedAt: string;
  /** `If-Match` token for PATCH and DELETE. */
  revision: string;
}

export interface AidenRemoteBotRoutineList {
  routines: AidenRemoteBotRoutine[];
}

export interface AidenRemoteBotRoutineCreateRequest {
  name: string;
  schedule: AidenRemoteBotRoutineSchedule;
  message: string;
  timezone?: string;
}

export interface AidenRemoteBotRoutineUpdateRequest {
  name?: string;
  schedule?: AidenRemoteBotRoutineSchedule;
  message?: string;
  timezone?: string;
  enabled?: boolean;
}

export interface AidenRemoteBotConnectionRequest {
  pluginId: string;
}

export interface AidenRemoteBotConnectionRequestReceipt {
  pluginId: string;
  name: string;
  status: "sent";
}

export interface AidenRemoteBotConnectionChip {
  pluginId: string;
  name: string;
  iconId: string;
}

export interface AidenRemoteBotPreset {
  id: string;
  name: string;
  subtitle: string;
  avatar: AidenRemoteBotAvatarRecipe;
  suggestedConnections: AidenRemoteBotConnectionChip[];
  suggestedRoutine?: { name: string; label: string };
}

export interface AidenRemoteBotPresetList {
  presets: AidenRemoteBotPreset[];
}

export interface AidenRemoteBotPresetCreateRequest {
  presetId: string;
}

export interface AidenRemoteBotPresetCreateResult {
  /** True only for the request that made the Bot. */
  created: boolean;
  bot: AidenRemoteBotSummary;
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
  botSessionSend: {
    request: AidenRemoteBotMessageRequest;
    response: AidenRemoteBotMessageReceipt;
  };
  botSessionResume: {
    request: Record<string, never>;
    response: AidenRemoteBotSessionStateView;
  };
  botSessionDismiss: {
    request: Record<string, never>;
    response: AidenRemoteBotSessionStateView;
  };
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

/** One shared input vector: a viewer command, the last screen config, and the packet it sends. */
export interface AidenRemoteMobileSimulatorInputVector {
  command: Record<string, unknown>;
  screen?: { width: number; height: number; orientation: string };
  tag: number;
  payload: Record<string, unknown>;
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
  request: {
    messageId: string;
    position: "after" | "before";
    summary?: { focus?: string };
  };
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
    response: {
      requestId: string;
      pollSecret: string;
      expiresAt: string;
      hostCommitment: string;
    };
  };
  reveal: {
    request: { requesterNonce: string };
    response: { hostNonce: string };
  };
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

/** Optional host-freeze summary reported on reconnect after a noticeable main-process stall. */
export interface AidenRemoteEventLoopStall {
  detectedAt: string;
  durationMs: number;
  loadAverage?: number;
  cpuCount: number;
}

/** `GET /health?detail=host`: non-secret host identity for desktop controllers. */
export interface AidenRemoteHostHealth {
  ok: true;
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  instanceId: string;
  displayName: string;
  platform?: AidenRemoteHostPlatform;
  contractRevision: number;
  pairingRequests: boolean;
  lastEventLoopStall?: AidenRemoteEventLoopStall;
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

export type AidenRemoteSkillSource = (typeof AIDEN_REMOTE_SKILL_SOURCES)[number];

export interface AidenRemoteSkillCatalogEntry {
  invocationId: string;
  name: string;
  description: string;
  source: AidenRemoteSkillSource;
  available: boolean;
  unavailableReason?: string;
}

export interface AidenRemoteSkillCatalog {
  skills: AidenRemoteSkillCatalogEntry[];
}

/** Every count and percentage is a non-negative finite number; `computedAt` is epoch milliseconds. */
export interface AidenRemoteContextPressure {
  contextTokens: number;
  contextWindow: number;
  inputBudgetTokens: number;
  reservedTokens: number;
  percentOfWindow: number;
  percentOfUsableInput: number;
  shouldCompact: boolean;
  messageTokens: number;
  staticTokens: number;
  source: "provider-anchored" | "estimated";
  computedAt: number;
}

/** `GET /chats/{chatId}/context`. `pressure` is null when the host cannot project the chat now. */
export interface AidenRemoteChatContextPressure {
  chatId: string;
  pressure: AidenRemoteContextPressure | null;
}

export interface AidenRemoteStreamInputRequest {
  mode: AidenRemoteRunInputMode;
  text: string;
}

export type AidenRemoteStreamInputRejectionReason = ChatRunInputRejectionReason;

/**
 * Admission receipt for `POST /streams/{streamId}/inputs`. `committed` means
 * the user message is durable in the chat transcript; a rejected-but-committed
 * input remains conversation history and must not be resent.
 */
export interface AidenRemoteStreamInputResult {
  streamId: string;
  chatId: string;
  turnId: string;
  mode: AidenRemoteRunInputMode;
  status: "admitted" | "rejected";
  queue?: "steer" | "follow-up";
  reason?: AidenRemoteStreamInputRejectionReason;
  committed: boolean;
  messageId?: string;
}

export interface AidenRemotePendingQuestion {
  promptId: string;
  streamId: string;
  chatId: string;
  toolCallId: string;
  questions: AskUserQuestionV1[];
  expiresAt: string;
}

export type AidenRemoteQuestionAnswer = AskUserQuestionAnswerV1;

export interface AidenRemoteQuestionRespondRequest {
  cancelled: boolean;
  answers: AidenRemoteQuestionAnswer[];
}

export interface AidenRemoteQuestionRespondResponse {
  promptId: string;
  resolvedAt: string;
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
  identityPatch: {
    request: AidenRemoteBotIdentityPatchRequest;
    response: AidenRemoteBotDetail;
  };
  send: {
    request: AidenRemoteBotMessageRequest;
    response: AidenRemoteBotMessageReceipt;
  };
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
  remove: {
    request: Record<string, never>;
    response: AidenRemoteBotAllowedList;
  };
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
  legacy: {
    session: AidenRemoteBotSession;
    events: AidenRemoteBotSessionEvent[];
  };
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
  openOnMac: {
    request: Record<string, never>;
    response: AidenRemoteBotHandoffOpenOnMacReceipt;
  };
  /** `POST /bots/{botId}/pause`. */
  pause: {
    request: Record<string, never>;
    response: AidenRemoteBotSessionStateView;
  };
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
  streamApproval: {
    approval: Record<string, unknown> & {
      schedule: AidenRemoteApprovalSchedule;
    };
  };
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

export interface AidenRemoteBotAttachmentsFixture {
  send: {
    request: AidenRemoteBotMessageRequest;
    response: AidenRemoteBotMessageReceipt;
  };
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
  act: {
    request: AidenRemoteBotIssueActRequest;
    response: AidenRemoteBotIssueActReceipt;
  };
  /** The act route's other success: nothing was open under that id. */
  notOpen: AidenRemoteBotIssueActReceipt;
  /** A summary carrying `issueCount`. */
  summary: AidenRemoteBotSummary;
  /** A phone-feed item for the same Bot's card. */
  notification: AidenRemoteBotRoutineNotificationList;
}

export interface AidenRemoteLiveVoiceFixture {
  capability: (typeof AIDEN_REMOTE_LIVE_VOICE_CAPABILITIES)[number];
  status: AidenRemoteLiveVoiceStatus;
  statusUnavailable: AidenRemoteLiveVoiceStatus;
  start: AidenRemoteLiveVoiceStartResponse;
  events: AidenRemoteLiveVoiceEvent[];
}

export type AidenRemoteAgentSliderAvailability =
  | "ready"
  | "unassigned"
  | "provider-missing"
  | "not-signed-in"
  | "model-missing"
  | "hidden"
  | "computer-only";

export interface AidenRemoteAgentSliderStop {
  id: string;
  label: string;
  providerId?: string;
  modelId?: string;
  providerLabel?: string;
  modelLabel?: string;
  thinkingLevel?: GenerationThinkingLevel;
  availability: AidenRemoteAgentSliderAvailability;
}

export interface AidenRemoteAgentSlider {
  stops: AidenRemoteAgentSliderStop[];
  homeStopId: string;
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

export interface AidenRemoteAgentWorktreesFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKTREES_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentBackgroundFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_BACKGROUND_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentSteerRequest {
  instruction: string;
}

export interface AidenRemoteAgentDiscardWorktreeRequest {
  confirmed: true;
}

export interface AidenRemoteAgentControlFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_CONTROL_CAPABILITIES)[number];
  steerRequest: AidenRemoteAgentSteerRequest;
  discardWorktreeRequest: AidenRemoteAgentDiscardWorktreeRequest;
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentQuestionAnswerRequest {
  reply: string;
}

export interface AidenRemoteAgentQuestionsFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_QUESTIONS_CAPABILITIES)[number];
  answerRequest: AidenRemoteAgentQuestionAnswerRequest;
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentAcceptanceFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_ACCEPTANCE_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentCustomFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_CUSTOM_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentUsageFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_USAGE_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentWatchdogFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WATCHDOG_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentWorkflowsFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKFLOWS_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteAgentWorkflowResumeFixture {
  capability: (typeof AIDEN_REMOTE_AGENT_WORKFLOW_RESUME_CAPABILITIES)[number];
  agentRoster: AidenRemoteChatAgentRoster;
}

export interface AidenRemoteStreamRecoveryFixture {
  capability: (typeof AIDEN_REMOTE_STREAM_SNAPSHOT_REASON_CAPABILITIES)[number];
  gapEvents: AidenRemoteStreamEvent[];
  legacyGapSnapshot: AidenRemoteStreamEvent;
  resetEvents: AidenRemoteStreamEvent[];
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

/** Revision 60 fixture: the chat as sent, and which of its messages read as "By voice". */
export interface AidenRemoteVoiceInputFixture {
  chat: AidenRemoteChatProjection;
  voiceMessageIds: string[];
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

export interface AidenRemoteSpending {
  period: "chat" | "month";
  state: "under" | "nearing" | "reached";
  limitUsd: number;
  allowedUsd: number;
  spentUsd: number;
  allowMoreUsd: number;
  periodStart?: string;
  periodEnd?: string;
  revision: string;
}

export interface AidenRemoteSpendingStatus {
  /** Null: no limit applies. */
  spending: AidenRemoteSpending | null;
}

export interface AidenRemoteSpendingFixture {
  chat: AidenRemoteSpendingStatus;
  chatReached: AidenRemoteSpendingStatus;
  chatAllowMore: {
    request: Record<string, never>;
    response: AidenRemoteSpendingStatus;
  };
  bot: AidenRemoteSpendingStatus;
  none: AidenRemoteSpendingStatus;
  /** A turn or Bot message over its limit. */
  refusal: AidenRemoteErrorEnvelope;
  /** Allow more with a revision that is no longer current. */
  conflict: AidenRemoteErrorEnvelope;
}

/** Revision 49: one of a chat's background jobs as a phone sees it. */
export interface AidenRemoteBackgroundJob {
  /** `job_` and 8 hex digits. */
  id: string;
  /** The agent's short label, else the command. */
  label: string;
  state: "running" | "exited" | "failed" | "stopped";
  startedAt: string;
  endedAt?: string;
  /** How a job that ended by itself exited; absent when it is unknown. */
  exitCode?: number;
  /** Why a stopped job was stopped; `chat-settled` from revision 62. */
  endReason?:
    | "agent"
    | "person"
    | "output-limit"
    | "chat-deleted"
    | "access-changed"
    | "app-quit"
    | "chat-settled";
  /** A `run_command` call left it running; it has no exit code. */
  fromCommand?: true;
  /** TCP ports it listens on, on the Mac, while it runs. */
  ports: number[];
}

export interface AidenRemoteBackgroundJobs {
  /** Newest first: what runs, then what ended recently. */
  jobs: AidenRemoteBackgroundJob[];
}

export interface AidenRemoteBackgroundJobsFixture {
  list: AidenRemoteBackgroundJobs;
  stop: {
    jobId: string;
    request: Record<string, never>;
    response: AidenRemoteBackgroundJobs;
  };
  /** Stop or read of a job the chat does not have. */
  notFound: AidenRemoteErrorEnvelope;
}

/** Revision 62: a chat's job list with a job stopped after the chat went quiet. */
export interface AidenRemoteBackgroundJobsChatSettledFixture {
  list: AidenRemoteBackgroundJobs;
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

/** Revision 53: the body of `POST /chats/{chatId}/worktree`. */
export interface AidenRemoteChatNewWorktreeRequest {
  /** The first message, about to be sent; the branch is named from it (`aiden/<words>`). */
  text: string;
}

/** Revision 53: the response of `POST /chats/{chatId}/worktree`. */
export interface AidenRemoteChatNewWorktreeResponse {
  /** The chat, now in the worktree's workspace and still without messages. */
  chat: AidenRemoteChatProjection;
  /** The worktree's branch, for example `aiden/fix-the-login-bug`. */
  branch: string;
}

export interface AidenRemoteChatNewWorktreeFixture {
  request: AidenRemoteChatNewWorktreeRequest;
  response: AidenRemoteChatNewWorktreeResponse;
  /** The chat already has messages, so it stays where it is. */
  notEmpty: AidenRemoteErrorEnvelope;
  /** Git could not make the worktree (for example the base could not be fetched). */
  failed: AidenRemoteErrorEnvelope;
}

export type AidenRemoteServerHostPlatform = (typeof AIDEN_REMOTE_SERVER_HOST_PLATFORMS)[number];

export type AidenRemoteServerHostKind = (typeof AIDEN_REMOTE_SERVER_HOST_KINDS)[number];

/** Revision 71: what kind of computer answers, on every `GET /server`. */
export type AidenRemoteServerHost = Static<typeof ServerHostSchema>;

/** Revision 71: one Bot's recency, read from the host's live Bot summary. */
export interface AidenRemoteBotRecency {
  /** Epoch milliseconds of the Bot's newest activity. */
  lastActiveAt?: number;
  lastTurnEnd?: AidenRemoteBotLastTurnEnd;
}

/** Revision 71: `GET /server/keep-awake`, and the answer to its `PATCH`. */
export type AidenRemoteKeepAwakeStatus = Static<typeof KeepAwakeStatusSchema>;

/** Revision 71: `PATCH /server/keep-awake` body. */
export interface AidenRemoteKeepAwakeUpdate {
  enabled: boolean;
  /** The person turned the switch on the phone in the foreground. */
  confirmedForeground: true;
}

/** Revision 71: one Bot's spend this spending period, from the spending ledger. */
export interface AidenRemoteBotSpendRow {
  botId: string;
  spentUsd: number;
  periodStart: string;
  periodEnd: string;
  /** The Bot's monthly limit, or `null` when none applies. */
  limitUsd: number | null;
}

/** Revision 71: `GET /spending/bots?period=current`. Bots with no spend are left out. */
export interface AidenRemoteBotSpendingList {
  /** The current spending period's start; absent only on an empty list from a host that can't say. */
  periodStart?: string;
  bots: AidenRemoteBotSpendRow[];
}

export type AidenRemoteWorkspaceArtifactKind =
  (typeof AIDEN_REMOTE_WORKSPACE_ARTIFACT_KINDS)[number];

/** Revision 71: one saved page in a workspace. Never a path. */
export interface AidenRemoteWorkspaceArtifactSummary {
  id: string;
  title: string;
  kind: AidenRemoteWorkspaceArtifactKind;
  updatedAt: string;
}

/** Revision 71: `GET /workspaces/{id}/artifacts`, newest first. */
export interface AidenRemoteWorkspaceArtifactList {
  artifacts: AidenRemoteWorkspaceArtifactSummary[];
  /** Present when the workspace holds more than the list carries. */
  truncated?: true;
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

/** Revision 73: `GET /chats/{chatId}/runs/current/prompt` response. */
export interface AidenRemoteCurrentRunPromptProjection {
  protocolVersion: typeof AIDEN_REMOTE_PROTOCOL_VERSION;
  chatId: string;
  runId: string | null;
  state: AidenRemoteRunState | null;
  approvals: Record<string, unknown>[];
  questions: Record<string, unknown>[];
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

export interface AidenRemotePushPreferences {
  needsAnswer: boolean;
  responseReady: boolean;
  runFailed: boolean;
  botNeedsMe: boolean;
  scheduledTasks: boolean;
  showMessageText: boolean;
}

export interface AidenRemotePushRegistration {
  platform: "ios" | "android";
  token: string;
  apnsEnvironment?: "production" | "development";
  previewKey: string;
  preferences: AidenRemotePushPreferences;
}

export interface AidenRemoteLiveActivityToken {
  token: string;
}
