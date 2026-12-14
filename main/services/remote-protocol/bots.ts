import {
  AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES,
  AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES,
  parseAidenRemoteBotUxEntry,
} from "../aiden-remote-bot-ux.js";
import type { AidenRemoteBotUxEntry } from "../aiden-remote-bot-ux.js";
import { BOT_MEMORY_LIMITS } from "../../../renderer/shared/bot-memory.js";
import {
  BOT_CHAT_ACTIVITY_LEVELS,
  BOT_CHAT_ACTIVITY_WORDINGS,
} from "../../../renderer/shared/bots.js";
import type {
  BotChatActivityLevel,
  BotChatActivityWording,
} from "../../../renderer/shared/bots.js";
import {
  botPendingAccessRequestOf,
  parseBotAccessChoice,
} from "../../../renderer/shared/bot-access-requests.js";
import type { BotAccessChoice } from "../../../renderer/shared/bot-access-requests.js";
import {
  BOT_ISSUE_LIMITS,
  botIssueActionOf,
  BOT_ISSUE_ID_PATTERN,
  botIssueKindOf,
} from "../../../renderer/shared/bot-issues.js";
import type { BotIssueAction } from "../../../renderer/shared/bot-issues.js";
import { isRecord } from "../../shared/guards.js";
import { BOT_STARTER_INSTRUCTIONS } from "../../../renderer/shared/bot-presets.js";
import { parseBotPeerId } from "../../../renderer/shared/bot-peers.js";
import { parseAskUserQuestions } from "../../../renderer/shared/ask-user-question.js";
import {
  withoutBotHandoffControls,
  BOT_HANDOFF_URL_MAX_CHARS,
  isBotHandoffOpenUrl,
  BOT_HANDOFF_ACTION_MAX_CHARS,
  BOT_HANDOFF_WHY_MAX_CHARS,
  BOT_HANDOFF_NOTE_MAX_CHARS,
} from "../../../renderer/shared/bot-handoffs.js";
import { parseBotRoutineSchedule } from "../../../renderer/shared/bot-routine-schedule.js";
import {
  AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES,
  AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  normalizedPrivateWireKey,
  AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS,
  walkJsonEntries,
  assertExactKeys,
  hasOwn,
  boundedText,
  enumMember,
  boundedRevision,
  AIDEN_REMOTE_BOT_ID,
  boundedIntegerValue,
  dateTimeValue,
  compareStrictRfc3339,
  requiredBooleanValue,
  boundedOpaqueSelectionId,
  assertUniqueOptionIds,
  parseBoundedUniqueIds,
  boundedPluginId,
  boundedEpoch,
  planDisplayText,
  parseAidenRemoteQuestionRespondRequest,
  routineTimezone,
  spendAmount,
} from "./core.js";
import type { AidenRemoteConnectCardStatus, AidenRemoteQuestionRespondRequest } from "./core.js";
import {
  parseAidenRemoteBotApproval,
  parseBotQuestionWaitId,
  parseBotApprovalCount,
} from "./approvals.js";
import type { AidenRemoteBotApproval } from "./approvals.js";
import { boundedBotId, parseRemoteNullableModelSelection } from "./workspaces.js";

export type AidenRemoteBotHandoffCapability =
  (typeof AIDEN_REMOTE_BOT_HANDOFF_CAPABILITIES)[number];

export type AidenRemoteBotIssueCapability = (typeof AIDEN_REMOTE_BOT_ISSUE_CAPABILITIES)[number];

export const AIDEN_REMOTE_BOT_HEALTH_STATES = ["ready", "degraded", "unavailable"] as const;

/**
 * Durable Bot session state (contract revision 25, `bot-durable-session-v1`).
 * `interrupted` is a turn that stopped part-way and waits for Resume or Dismiss.
 * `paused` (contract revision 37) is a Bot the person paused; only devices
 * holding `bot:handoffs` receive it, others see `unavailable`.
 */
export const AIDEN_REMOTE_BOT_SESSION_STATES = [
  "idle",
  "running",
  "interrupted",
  "needs_model",
  "unavailable",
  "paused",
] as const;

export type AidenRemoteBotSessionStateKind = (typeof AIDEN_REMOTE_BOT_SESSION_STATES)[number];

export const AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS = ["access_changed", "bot_missing"] as const;

export type AidenRemoteBotSessionBlockedReason =
  (typeof AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS)[number];

export const AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES = [
  "lilac",
  "sky",
  "mint",
  "sun",
  "periwinkle",
  "coral",
  "peach",
  "aqua",
  "rose",
  "lime",
  "plum",
  "graphite",
] as const;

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

export const AIDEN_REMOTE_BOT_LAST_TURN_ENDS = ["failed", "stopped"] as const;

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

/**
 * Retired in contract revision 27: the host never emits `openingGreeting`,
 * and accepts and ignores it in `POST /bots` and `PATCH /bots/{botId}` bodies
 * because older phones send it with every Advanced save.
 */
export const AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS = ["openingGreeting"] as const;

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

// --- Contract revision 25: durable Bot sessions, routines, connections, presets.

export const AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES = 200;

export const AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS = 100_000;

export const AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS = 32_000;

export const AIDEN_REMOTE_BOT_ROUTINES_MAX = 64;

export const AIDEN_REMOTE_BOT_PRESETS_MAX = 8;

export const AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES = [
  "snapshot",
  "partial",
  "entry",
  "state",
  "question",
  "approval",
  "activity",
  "queued",
  "handoff",
  "access_request",
  "plan",
  "issues",
  "closed",
] as const;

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

/** Revision 45: the image types a Bot can share (`share_image` accepts PNG and JPEG). */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES = ["image/png", "image/jpeg"] as const;

export type AidenRemoteBotSharedImageMimeType =
  (typeof AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES)[number];

/** Revision 45: the largest image a session image read returns (the desktop's inline image limit). */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES = 8 * 1024 * 1024;

/** Revision 45: the longest image name on the wire. */
export const AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS = 255;

export const AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES = [
  "pending",
  "accepted",
  "dismissed",
] as const;

export type AidenRemoteBotRoutineProposalStatus =
  (typeof AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES)[number];

/** Session entry types that only `bot:cards` devices receive. */
export const AIDEN_REMOTE_BOT_CARD_ENTRY_TYPES = ["memory_update", "routine_proposal"] as const;

// --- Contract revision 27: Bot memory and proactivity.

// The host store enforces the same bounds on write and read (`BOT_MEMORY_LIMITS`),
// so every memory view a host can load is representable here and on phones.
export const AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS = BOT_MEMORY_LIMITS.entryChars;

export const AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES = BOT_MEMORY_LIMITS.maxEntries;

/** Revision 71: the most text one `memory_update` entry carries (one memory entry's bound). */
export const AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS = BOT_MEMORY_LIMITS.entryChars;

export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX = 100;

export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS = 160;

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
  | { kind: "replace"; target: AidenRemoteBotMemoryTarget; entryId: string; text: string }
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

/** Error codes of `POST /bots/{botId}/memory/edits`. */
export const AIDEN_REMOTE_BOT_MEMORY_EDIT_ERRORS = [
  { status: 404, code: "memory_entry_not_found" },
  { status: 422, code: "memory_over_budget" },
  { status: 422, code: "memory_blocked" },
] as const;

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

export const AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS = [
  "routine",
  "issue",
  "peer",
  "message",
] as const;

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

// --- Contract revision 30: Bot chat activity.

export const AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS = 40;

export const AIDEN_REMOTE_BOT_QUEUED_MAX = 20;

export const AIDEN_REMOTE_BOT_WHEN_BUSY_MODES = ["steer", "queue"] as const;

export type AidenRemoteBotWhenBusy = (typeof AIDEN_REMOTE_BOT_WHEN_BUSY_MODES)[number];

const AIDEN_REMOTE_BOT_ACTIVITY_PHASE = /^[a-z][a-z_]{0,31}$/u;

const AIDEN_REMOTE_BOT_SUBMISSION_ID = /^[A-Za-z0-9._:-]{1,64}$/u;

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
  | { id: string; kind: "rule"; what: string; addedAt: string; uses: number; lastUsedAt?: string }
  | { id: string; kind: "folder"; what: string; addedAt: string };

export interface AidenRemoteBotAllowedList {
  botId: string;
  entries: AidenRemoteBotAllowedEntry[];
  nextCursor?: string;
}

export const AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE = 50;

/**
 * `POST /bots/{botId}/questions/{waitId}/answer`: the same body as a workspace
 * chat's question response. The `Idempotency-Key` header is the request UUID.
 */
export type AidenRemoteBotQuestionAnswerRequest = AidenRemoteQuestionRespondRequest;

/** The same receipt on every repeat of one request UUID. */
export interface AidenRemoteBotQuestionAnswerReceipt {
  waitId: string;
}

export const AIDEN_REMOTE_BOT_HANDOFF_KINDS = ["action", "sign_in"] as const;

export type AidenRemoteBotHandoffKind = (typeof AIDEN_REMOTE_BOT_HANDOFF_KINDS)[number];

export const AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES = ["done", "skipped"] as const;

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

// --- Contract revision 42: Bot issues on phones (`bot:issues`).

/** Host issue kinds; access_needed requires the revision-55 opt-in. */
export const AIDEN_REMOTE_BOT_ISSUE_KINDS = [
  "preflight_failed",
  "routine_failed",
  "routine_paused",
  "run_stalled",
  "access_needed",
] as const;

export type AidenRemoteBotIssueKind = (typeof AIDEN_REMOTE_BOT_ISSUE_KINDS)[number];

/**
 * One action a phone may take on a card. `open_settings` is desktop-only (its
 * sections are the Bot's Advanced page and Providers settings), so it never
 * crosses the wire: a card that offered only that shows "Open on your Mac".
 */
export type AidenRemoteBotIssueAction = Exclude<BotIssueAction, { kind: "open_settings" }>;

/** How many issues one session projects (the store keeps up to 8 open and 50 settled). */
export const AIDEN_REMOTE_BOT_ISSUE_MAX =
  BOT_ISSUE_LIMITS.openPerBot + BOT_ISSUE_LIMITS.retainedResolved;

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

export const AIDEN_REMOTE_BOT_SESSION_PAGE_DEFAULT_LIMIT = 50;

export const AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES = ["withdrawn", "started", "gone"] as const;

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
  | { type: "activity"; payload: { activity: AidenRemoteBotSessionActivity | null } }
  | { type: "queued"; payload: { queued: AidenRemoteBotQueuedMessage[] } }
  | { type: "plan"; payload: { plan: AidenRemoteBotPlan | null } }
  | { type: "access_request"; payload: { accessRequest: AidenRemoteBotAccessRequest | null } }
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

export const AIDEN_REMOTE_BOT_ROUTINE_RESULTS = [
  "success",
  "error",
  "silent",
  "blocked",
  "skipped",
] as const;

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

const AIDEN_REMOTE_PRIVATE_BOT_WIRE_KEYS = new Set([
  "credential",
  "credentials",
  "secret",
  "secrets",
  "apikey",
  "token",
  "accesstoken",
  "refreshtoken",
  "header",
  "headers",
  "endpoint",
  "path",
  "prompt",
  "instructions",
  "openinggreeting",
  "argument",
  "arguments",
  "args",
  "toolargument",
  "toolarguments",
  "toolargs",
  "result",
  "results",
  "toolresult",
  "toolresults",
  "reasoning",
  "reasoningcontent",
]);

const AIDEN_REMOTE_PRIVATE_BOT_FIXTURE_ROOTS = new Set([
  "chat",
  "botSummary",
  "botList",
  "botDetail",
  "botAvatar",
  "botCreate",
  "botIdentity",
  "botConversation",
  "botConversations",
  "botConversationQuery",
  "botChatCreate",
  "botCapabilityCatalog",
  "botPolicy",
  "botPolicyUpdate",
  "botSession",
  "botSessionNeedsModel",
  "botSessionEvents",
  "botSessionSend",
  "botPresets",
  "botPresetCreate",
  "botMemory",
  "botMemoryEdit",
  "botRoutineProposalRespond",
  "botRoutineNotifications",
  "botAvatarUpload",
  "botAvatarMetadata",
  "taskProgress",
  "agentRoster",
  "deviceCapabilitiesUpdate",
  "chatProgressEvents",
  "botHandoffs",
  "botAccessRequests",
  "botPlans",
  "botAllowed",
  "botIssues",
]);

export function isPrivateBotWireKey(key: string): boolean {
  const normalized = normalizedPrivateWireKey(key);
  return (
    AIDEN_REMOTE_PRIVATE_BOT_WIRE_KEYS.has(normalized) ||
    [...AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS].some(
      (forbidden) => normalizedPrivateWireKey(forbidden) === normalized,
    )
  );
}

function isAllowedBotIdentityField(root: string, path: readonly string[]): boolean {
  const key = path[path.length - 1];
  if (root === "botIssues") {
    // Contract revision 42: the act route's receipt is `{ result: "done" |
    // "not_open" }`; that word is a receipt, not a tool result.
    if (key === "result" && path.length === 1) return true;
    const joined = path.join(".");
    return key === "result" && (joined === "act.response.result" || joined === "notOpen.result");
  }
  // `openingGreeting` was retired in revision 27 and is never on the wire.
  if (key !== "instructions") return false;
  if (root === "botDetail") {
    return path.length === 1;
  }
  if (root === "botHandoffs") {
    return path.length === 2 && path[0] === "pausedDetail";
  }
  if (root === "botCreate" || root === "botIdentity") {
    return path.length === 2 && (path[0] === "request" || path[0] === "response");
  }
  return false;
}

/**
 * A waiting question's `header` is the card's short user-facing label, not an
 * HTTP header. Only that path inside a Bot session may carry the name.
 */
function isAllowedBotQuestionHeader(root: string, path: readonly string[]): boolean {
  const SESSION_ROOTS = new Set(["botSession", "botSessionNeedsModel", "botSessionEvents"]);
  return SESSION_ROOTS.has(root) && path.slice(-4).join(".") === "question.questions.[].header";
}

export function assertNoPrivateBotWireFields(value: unknown): void {
  if (!isRecord(value)) return;
  for (const [root, child] of Object.entries(value)) {
    if (!AIDEN_REMOTE_PRIVATE_BOT_FIXTURE_ROOTS.has(root)) continue;
    walkJsonEntries(child, (key, childPath) => {
      if (
        isPrivateBotWireKey(key) &&
        !isAllowedBotIdentityField(root, childPath) &&
        !isAllowedBotQuestionHeader(root, childPath)
      ) {
        throw new Error(`Forbidden private Bot wire key ${key} at ${root}.${childPath.join(".")}.`);
      }
    });
  }
}

const AIDEN_REMOTE_BOT_MAX_COUNT = 256;

const AIDEN_REMOTE_BOT_MAX_CONVERSATIONS = 50;

const AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS = 512;

const AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES = 4 * 1_048_576;

const AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS = 5_592_408;

const AIDEN_REMOTE_BOT_AVATAR_SHAPES = [
  "wisp",
  "orb",
  "drop",
  "hex",
  "cloud",
  "peak",
  "squircle",
  "capsule",
] as const;

const AIDEN_REMOTE_BOT_AVATAR_COLORS = AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES;

function parseBotSemanticAvatar(
  value: unknown,
  exactRequest: boolean,
): AidenRemoteBotSemanticAvatar {
  if (!isRecord(value)) throw new Error("Bot semantic avatar is invalid.");
  if (exactRequest) {
    // `eyes` and `detail` are retired (contract revision 25): accepted from
    // older senders and ignored.
    assertExactKeys(value, ["version", "shape", "color", "eyes", "detail"], "Bot semantic avatar");
  }
  for (const retired of ["eyes", "detail"] as const) {
    if (hasOwn(value, retired)) boundedText(value[retired], `Bot avatar ${retired}`, 32);
  }
  if (value.version !== 1) throw new Error("Bot semantic avatar version must be 1.");
  return {
    version: 1,
    shape: enumMember(value.shape, AIDEN_REMOTE_BOT_AVATAR_SHAPES, "Bot avatar shape"),
    color: enumMember(value.color, AIDEN_REMOTE_BOT_AVATAR_COLORS, "Bot avatar color"),
  };
}

export function parseBotAvatarAsset(value: unknown): AidenRemoteBotAvatarAsset {
  if (!isRecord(value)) throw new Error("Bot avatar asset metadata must be an object.");
  if (value.width !== 512 || value.height !== 512) {
    throw new Error("Canonical Bot avatars must be 512 × 512 pixels.");
  }
  return {
    assetRevision: (() => {
      const revision = boundedRevision(value.assetRevision, "Bot avatar asset revision");
      if (!AIDEN_REMOTE_BOT_ID.test(revision)) {
        throw new Error("Bot avatar asset revision has invalid characters.");
      }
      return revision;
    })(),
    mimeType: enumMember(value.mimeType, ["image/png"] as const, "Bot avatar MIME type"),
    width: 512,
    height: 512,
    byteSize: boundedIntegerValue(
      value.byteSize,
      "Bot avatar byte size",
      1,
      AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES,
    ),
  };
}

export function parseBotAvatarView(value: unknown): AidenRemoteBotAvatarView {
  if (!isRecord(value)) throw new Error("Bot avatar view must be an object.");
  return {
    semantic: parseBotSemanticAvatar(value.semantic, false),
    ...(value.asset === undefined ? {} : { asset: parseBotAvatarAsset(value.asset) }),
  };
}

export function parseAidenRemoteBotSummary(value: unknown): AidenRemoteBotSummary {
  const summary = parseBotSummaryFields(value);
  const record = value as Record<string, unknown>;
  const issueCount = hasOwn(record, "issueCount")
    ? boundedIntegerValue(record.issueCount, "Bot issueCount", 0, BOT_ISSUE_LIMITS.openPerBot)
    : undefined;
  if (hasOwn(record, "needsYou") && record.needsYou !== true) {
    throw new Error("Bot summary needsYou must be true when present.");
  }
  const withIssues = {
    ...summary,
    ...(issueCount === undefined ? {} : { issueCount }),
    ...(record.needsYou === true ? { needsYou: true as const } : {}),
    ...(hasOwn(record, "lastActiveAt")
      ? { lastActiveAt: dateTimeValue(record.lastActiveAt, "Bot summary lastActiveAt") }
      : {}),
    ...(hasOwn(record, "lastTurnEnd")
      ? {
          lastTurnEnd: enumMember(
            record.lastTurnEnd,
            AIDEN_REMOTE_BOT_LAST_TURN_ENDS,
            "Bot summary lastTurnEnd",
          ),
        }
      : {}),
  };
  if (!hasOwn(record, "paused")) {
    assertBotPausedAgreesWithState(summary.sessionState, false, "Bot summary");
    return withIssues;
  }
  if (record.paused !== true) throw new Error("Bot summary paused must be true when present.");
  assertBotPausedAgreesWithState(summary.sessionState, true, "Bot summary");
  return { ...withIssues, paused: true };
}

/** Revision 37: a `paused` flag and a `paused` session state always travel together. */
function assertBotPausedAgreesWithState(
  sessionState: AidenRemoteBotSessionStateKind | undefined,
  paused: boolean,
  label: string,
): void {
  if (sessionState === undefined) return;
  if ((sessionState === "paused") !== paused) {
    throw new Error(`${label} paused must agree with its sessionState.`);
  }
}

function parseBotSummaryFields(value: unknown): AidenRemoteBotSummary {
  if (!isRecord(value)) throw new Error("Bot summary must be an object.");
  const health = enumMember(value.health, AIDEN_REMOTE_BOT_HEALTH_STATES, "Bot health");
  const createdAt = dateTimeValue(value.createdAt, "Bot createdAt");
  const updatedAt = dateTimeValue(value.updatedAt, "Bot updatedAt");
  if (compareStrictRfc3339(updatedAt, "Bot updatedAt", createdAt, "Bot createdAt") < 0) {
    throw new Error("Bot updatedAt must not precede createdAt.");
  }
  if (hasOwn(value, "archivedAt")) throw new Error("Bot summaries no longer carry archivedAt.");
  const base: AidenRemoteBotSummaryBase = {
    id: boundedBotId(value.id, "Bot id"),
    name: boundedText(value.name, "Bot name", 80),
    purpose: boundedText(value.purpose, "Bot purpose", 280, true),
    avatar: parseBotAvatarView(value.avatar),
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, "Bot revision"),
  };
  return {
    ...base,
    health,
    ...(hasOwn(value, "sessionState")
      ? {
          sessionState: enumMember(
            value.sessionState,
            AIDEN_REMOTE_BOT_SESSION_STATES,
            "Bot sessionState",
          ),
        }
      : {}),
  };
}

export function parseAidenRemoteBotList(value: unknown): AidenRemoteBotList {
  if (!isRecord(value) || !Array.isArray(value.bots)) {
    throw new Error("Bot list must contain a bots array.");
  }
  if (value.bots.length > AIDEN_REMOTE_BOT_MAX_COUNT) {
    throw new Error("Bot list exceeds 256 entries.");
  }
  if (value.maxBots !== AIDEN_REMOTE_BOT_MAX_COUNT) {
    throw new Error("Bot list maxBots must be 256.");
  }
  const bots = value.bots.map(parseAidenRemoteBotSummary);
  const botIds = new Set(bots.map((bot) => bot.id));
  if (botIds.size !== bots.length) throw new Error("Bot list ids must be unique.");
  assertExactKeys(value, ["bots", "maxBots", "messaging"], "Bot list");
  return {
    bots,
    maxBots: AIDEN_REMOTE_BOT_MAX_COUNT,
    ...(hasOwn(value, "messaging")
      ? { messaging: parseAidenRemoteBotMessagingSettings(value.messaging) }
      : {}),
  };
}

export function parseAidenRemoteBotCreateRequest(value: unknown): AidenRemoteBotCreateRequest {
  if (!isRecord(value)) throw new Error("Bot create request must be an object.");
  assertExactKeys(
    value,
    [
      "name",
      "purpose",
      ...AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
      "instructions",
      "avatar",
      "access",
    ],
    "Bot create request",
  );
  ignoreRetiredBotGreeting(value, "Bot create");
  return {
    name: boundedText(value.name, "Bot create name", 80),
    // Revision 61 one-field create: `{name, avatar}` is a whole request. No
    // purpose is an empty one; no instructions are the starter text, with
    // which the Bot asks what to help with.
    purpose: hasOwn(value, "purpose")
      ? boundedText(value.purpose, "Bot create purpose", 280, true)
      : "",
    instructions: hasOwn(value, "instructions")
      ? boundedText(value.instructions, "Bot create instructions", 32_000)
      : BOT_STARTER_INSTRUCTIONS,
    avatar: parseBotSemanticAvatar(value.avatar, true),
    ...(hasOwn(value, "access")
      ? { access: parseAidenRemoteBotAccessUpdateRequest(value.access) }
      : {}),
  };
}

/**
 * An older phone's `openingGreeting` must still be a bounded string (so a
 * malformed body keeps failing), but it is dropped: the greeting is retired.
 */
function ignoreRetiredBotGreeting(value: Record<string, unknown>, label: string): void {
  if (hasOwn(value, "openingGreeting"))
    boundedText(value.openingGreeting, `${label} openingGreeting`, 2_000, true);
}

/** A Chat activity choice: exact keys, known values. */
export function parseAidenRemoteBotChatActivity(value: unknown): AidenRemoteBotChatActivity {
  if (!isRecord(value)) throw new Error("Bot chat activity must be an object.");
  assertExactKeys(value, ["level", "wording"], "Bot chat activity");
  return {
    level: enumMember(value.level, BOT_CHAT_ACTIVITY_LEVELS, "Bot chat activity level"),
    wording: enumMember(value.wording, BOT_CHAT_ACTIVITY_WORDINGS, "Bot chat activity wording"),
  };
}

export function parseAidenRemoteBotMessagingSettings(value: unknown): { enabled: boolean } {
  if (!isRecord(value)) throw new Error("Bot messaging settings must be an object.");
  assertExactKeys(value, ["enabled"], "Bot messaging settings");
  return { enabled: requiredBooleanValue(value.enabled, "Bot messaging enabled") };
}

function parseAidenRemoteBotMessaging(
  value: unknown,
  patch = false,
): { receive?: boolean; send?: boolean } {
  if (!isRecord(value)) throw new Error("Bot messaging must be an object.");
  assertExactKeys(value, ["receive", "send"], "Bot messaging");
  if (patch && Object.keys(value).length === 0)
    throw new Error("Bot messaging patch must change a switch.");
  return {
    ...(!patch || hasOwn(value, "receive")
      ? { receive: requiredBooleanValue(value.receive, "Bot messaging receive") }
      : {}),
    ...(!patch || hasOwn(value, "send")
      ? { send: requiredBooleanValue(value.send, "Bot messaging send") }
      : {}),
  };
}

export function parseAidenRemoteBotIdentityPatchRequest(
  value: unknown,
  options: { allowChatActivity?: boolean; allowBotMessaging?: boolean } = {},
): AidenRemoteBotIdentityPatchRequest {
  if (!isRecord(value)) throw new Error("Bot identity patch must be an object.");
  const allowed = [
    "name",
    "purpose",
    ...AIDEN_REMOTE_IGNORED_BOT_IDENTITY_FIELDS,
    "instructions",
    "avatar",
    // Revision 30: older hosts reject the key, so phones send it only where it is announced.
    ...(options.allowChatActivity === true ? ["chatActivity"] : []),
    ...(options.allowBotMessaging === true ? ["botMessaging"] : []),
  ];
  assertExactKeys(value, allowed, "Bot identity patch");
  if (Object.keys(value).length === 0) {
    throw new Error("Bot identity patch must change at least one field.");
  }
  // A patch carrying only the retired greeting is a valid no-op.
  ignoreRetiredBotGreeting(value, "Bot identity");
  return {
    ...(hasOwn(value, "name") ? { name: boundedText(value.name, "Bot identity name", 80) } : {}),
    ...(hasOwn(value, "purpose")
      ? { purpose: boundedText(value.purpose, "Bot identity purpose", 280, true) }
      : {}),
    ...(hasOwn(value, "instructions")
      ? { instructions: boundedText(value.instructions, "Bot identity instructions", 32_000) }
      : {}),
    ...(hasOwn(value, "avatar") ? { avatar: parseBotSemanticAvatar(value.avatar, true) } : {}),
    ...(hasOwn(value, "chatActivity")
      ? { chatActivity: parseAidenRemoteBotChatActivity(value.chatActivity) }
      : {}),
    ...(hasOwn(value, "botMessaging")
      ? { botMessaging: parseAidenRemoteBotMessaging(value.botMessaging, true) }
      : {}),
  };
}

export function parseBotConversationItem(value: unknown): AidenRemoteBotConversationItem {
  if (!isRecord(value)) throw new Error("Bot conversation item must be an object.");
  const activityState = enumMember(
    value.activityState,
    ["idle", "queued", "running", "waiting_for_approval", "reconciling"] as const,
    "Bot conversation activity state",
  );
  const createdAt = dateTimeValue(value.createdAt, "Bot conversation createdAt");
  const updatedAt = dateTimeValue(value.updatedAt, "Bot conversation updatedAt");
  if (
    compareStrictRfc3339(
      updatedAt,
      "Bot conversation updatedAt",
      createdAt,
      "Bot conversation createdAt",
    ) < 0
  ) {
    throw new Error("Bot conversation updatedAt must not precede createdAt.");
  }
  const canRespondToApproval = requiredBooleanValue(
    value.canRespondToApproval,
    "Bot conversation canRespondToApproval",
  );
  if (canRespondToApproval && activityState !== "waiting_for_approval") {
    throw new Error("Bot conversation approval responses require waiting_for_approval state.");
  }
  const base: AidenRemoteBotConversationItemBase = {
    chatId: boundedText(value.chatId, "Bot conversation chatId", 128),
    botId: boundedBotId(value.botId, "Bot conversation botId"),
    title: boundedText(value.title, "Bot conversation title", 1_024, true),
    createdAt,
    updatedAt,
    revision: boundedRevision(value.revision, "Bot conversation revision"),
    ...(hasOwn(value, "preview")
      ? { preview: boundedText(value.preview, "Bot conversation preview", 500, true) }
      : {}),
  };
  return activityState === "waiting_for_approval"
    ? { ...base, activityState, canRespondToApproval }
    : { ...base, activityState, canRespondToApproval: false };
}

export function parseAidenRemoteBotConversationPage(
  value: unknown,
): AidenRemoteBotConversationPage {
  if (!isRecord(value) || !Array.isArray(value.conversations)) {
    throw new Error("Bot conversation page must contain conversations.");
  }
  if (value.conversations.length > AIDEN_REMOTE_BOT_MAX_CONVERSATIONS) {
    throw new Error("Bot conversation page exceeds 50 entries.");
  }
  const conversations = value.conversations.map(parseBotConversationItem);
  if (new Set(conversations.map((item) => item.chatId)).size !== conversations.length) {
    throw new Error("Bot conversation page chat ids must be unique.");
  }
  return {
    conversations,
    ...(hasOwn(value, "nextCursor")
      ? { nextCursor: boundedText(value.nextCursor, "Bot conversation cursor", 128) }
      : {}),
  };
}

export function parseAidenRemoteBotConversationQuery(
  value: unknown,
): AidenRemoteBotConversationQuery {
  if (!isRecord(value)) throw new Error("Bot conversation query fixture must be an object.");
  assertExactKeys(value, ["cursor", "query", "botId", "limit"], "Bot conversation query");
  return {
    ...(hasOwn(value, "cursor")
      ? { cursor: boundedText(value.cursor, "Bot conversation query cursor", 128) }
      : {}),
    ...(hasOwn(value, "query")
      ? { query: boundedText(value.query, "Bot conversation search query", 200, true) }
      : {}),
    ...(hasOwn(value, "botId")
      ? { botId: boundedBotId(value.botId, "Bot conversation query botId") }
      : {}),
    ...(hasOwn(value, "limit")
      ? { limit: boundedIntegerValue(value.limit, "Bot conversation query limit", 1, 50) }
      : {}),
  };
}

export function parseAidenRemoteBotChatCreateRequest(
  value: unknown,
): AidenRemoteBotChatCreateRequest {
  if (!isRecord(value)) throw new Error("Bot chat create request must be an object.");
  assertExactKeys(value, ["providerId", "modelId"], "Bot chat create request");
  const hasProviderId = hasOwn(value, "providerId");
  const hasModelId = hasOwn(value, "modelId");
  if (hasProviderId !== hasModelId) {
    throw new Error("Bot chat create providerId and modelId must be supplied together.");
  }
  return hasProviderId
    ? {
        providerId: boundedText(value.providerId, "Bot chat providerId", 256),
        modelId: boundedText(value.modelId, "Bot chat modelId", 512),
      }
    : {};
}

function parseBotCapabilityOption(value: unknown, label: string): AidenRemoteBotCapabilityOption {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  return {
    id: boundedOpaqueSelectionId(value.id, `${label} id`),
    label: boundedText(value.label, `${label} label`, 120),
    available: requiredBooleanValue(value.available, `${label} available`),
    ...(hasOwn(value, "description")
      ? { description: boundedText(value.description, `${label} description`, 280, true) }
      : {}),
  };
}

function parseBotFileScopeOption(value: unknown): AidenRemoteBotFileScopeOption {
  if (!isRecord(value)) throw new Error("Bot file scope must be an object.");
  return {
    ...parseBotCapabilityOption(value, "Bot file scope"),
    kind: enumMember(
      value.kind,
      ["full_mac", "bot_home", "approved_location"] as const,
      "Bot file scope kind",
    ),
  };
}

function parseBotProviderOption(value: unknown): AidenRemoteBotProviderOption {
  if (!isRecord(value) || !Array.isArray(value.models)) {
    throw new Error("Bot provider option must contain models.");
  }
  if (value.models.length > 256) throw new Error("Bot provider model list exceeds 256 entries.");
  const models = value.models.map((model, index): AidenRemoteBotModelOption => {
    if (!isRecord(model)) throw new Error(`Bot provider model ${index} must be an object.`);
    return {
      id: boundedText(model.id, `Bot provider model ${index} id`, 512),
      label: boundedText(model.label, `Bot provider model ${index} label`, 160),
      available: requiredBooleanValue(model.available, `Bot provider model ${index} available`),
      supportsImages: requiredBooleanValue(
        model.supportsImages,
        `Bot provider model ${index} supportsImages`,
      ),
    };
  });
  if (new Set(models.map((model) => model.id)).size !== models.length) {
    throw new Error("Bot provider model ids must be unique per provider.");
  }
  return {
    id: boundedText(value.id, "Bot provider id", 256),
    label: boundedText(value.label, "Bot provider label", 120),
    available: requiredBooleanValue(value.available, "Bot provider available"),
    models,
  };
}

export function parseAidenRemoteBotCapabilityCatalog(
  value: unknown,
): AidenRemoteBotCapabilityCatalog {
  if (!isRecord(value)) throw new Error("Bot capability catalog must be an object.");
  const boundedArray = (candidate: unknown, label: string, maximum: number): unknown[] => {
    if (!Array.isArray(candidate) || candidate.length > maximum) {
      throw new Error(`${label} must contain at most ${maximum} entries.`);
    }
    return candidate;
  };
  const providers = boundedArray(value.providers, "Bot catalog providers", 64).map(
    parseBotProviderOption,
  );
  if (
    providers.reduce((total, provider) => total + provider.models.length, 0) >
    AIDEN_REMOTE_BOT_MAX_CATALOG_MODELS
  ) {
    throw new Error("Bot catalog exceeds 512 total provider models.");
  }
  const fileScopes = boundedArray(value.fileScopes, "Bot catalog file scopes", 64).map(
    parseBotFileScopeOption,
  );
  const connections = boundedArray(value.connections, "Bot catalog connections", 128).map(
    (option) => parseBotCapabilityOption(option, "Bot connection"),
  );
  const skills = boundedArray(value.skills, "Bot catalog skills", 256).map((option) =>
    parseBotCapabilityOption(option, "Bot skill"),
  );
  const otherCapabilities = boundedArray(
    value.otherCapabilities,
    "Bot catalog other capabilities",
    128,
  ).map((option) => parseBotCapabilityOption(option, "Bot other capability"));
  assertUniqueOptionIds(providers, "Bot provider");
  assertUniqueOptionIds(fileScopes, "Bot file scope");
  assertUniqueOptionIds(connections, "Bot connection");
  assertUniqueOptionIds(skills, "Bot skill");
  assertUniqueOptionIds(otherCapabilities, "Bot other capability");
  return {
    revision: boundedRevision(value.revision, "Bot capability catalog revision"),
    providers,
    fileScopes,
    shellAvailable: requiredBooleanValue(value.shellAvailable, "Bot catalog shellAvailable"),
    connections,
    skills,
    ...(value.skillsEnabled === undefined
      ? {}
      : {
          skillsEnabled: requiredBooleanValue(value.skillsEnabled, "Bot catalog skillsEnabled"),
        }),
    otherCapabilities,
  };
}

function parseBotCustomSelection(
  value: unknown,
  exactRequest: boolean,
): AidenRemoteBotCustomSelection {
  if (!isRecord(value)) throw new Error("Bot custom selection must be an object.");
  if (exactRequest) {
    assertExactKeys(
      value,
      [
        "providerId",
        "modelId",
        "fileScopeIds",
        "shellEnabled",
        "connectionIds",
        "skillIds",
        "otherCapabilityIds",
      ],
      "Bot custom selection",
    );
  }
  return {
    fileScopeIds: parseBoundedUniqueIds(value.fileScopeIds, "Bot custom file scopes", 64),
    shellEnabled: requiredBooleanValue(value.shellEnabled, "Bot custom shellEnabled"),
    connectionIds: parseBoundedUniqueIds(value.connectionIds, "Bot custom connections", 128),
    skillIds: parseBoundedUniqueIds(value.skillIds, "Bot custom skills", 256),
    otherCapabilityIds: parseBoundedUniqueIds(
      value.otherCapabilityIds,
      "Bot custom other capabilities",
      128,
    ),
    providerId: boundedText(value.providerId, "Bot custom providerId", 256),
    modelId: boundedText(value.modelId, "Bot custom modelId", 512),
  };
}

export function validateBotSelectionAgainstCatalog(
  selection: AidenRemoteBotCustomSelection,
  catalog: AidenRemoteBotCapabilityCatalog,
  label: string,
  requireAvailability: boolean,
): void {
  const requireCatalogOption = (
    ids: readonly string[],
    options: readonly { id: string; available: boolean }[],
    optionLabel: string,
  ) => {
    for (const id of ids) {
      const option = options.find((candidate) => candidate.id === id);
      if (!option) throw new Error(`${label} contains an unknown ${optionLabel}.`);
      if (requireAvailability && !option.available) {
        throw new Error(`${label} contains an unavailable ${optionLabel}.`);
      }
    }
  };
  requireCatalogOption(selection.fileScopeIds, catalog.fileScopes, "file scope");
  requireCatalogOption(selection.connectionIds, catalog.connections, "connection");
  requireCatalogOption(
    selection.skillIds,
    catalog.skills.map((option) => ({
      ...option,
      available: option.available || catalog.skillsEnabled === false,
    })),
    "skill",
  );
  requireCatalogOption(selection.otherCapabilityIds, catalog.otherCapabilities, "capability");
  if (requireAvailability && selection.shellEnabled && !catalog.shellAvailable) {
    throw new Error(`${label} enables unavailable shell access.`);
  }
  const provider = catalog.providers.find((candidate) => candidate.id === selection.providerId);
  if (!provider) throw new Error(`${label} contains an unknown provider.`);
  if (requireAvailability && !provider.available) {
    throw new Error(`${label} contains an unavailable provider.`);
  }
  const model = provider.models.find((candidate) => candidate.id === selection.modelId);
  if (!model) throw new Error(`${label} contains an unknown provider model.`);
  if (requireAvailability && !model.available) {
    throw new Error(`${label} contains an unavailable provider model.`);
  }
}

function botSelectionsEqual(
  left: AidenRemoteBotCustomSelection,
  right: AidenRemoteBotCustomSelection,
): boolean {
  const arraysEqual = (first: readonly string[], second: readonly string[]) =>
    first.length === second.length && first.every((entry) => second.includes(entry));
  return (
    left.providerId === right.providerId &&
    left.modelId === right.modelId &&
    left.shellEnabled === right.shellEnabled &&
    arraysEqual(left.fileScopeIds, right.fileScopeIds) &&
    arraysEqual(left.connectionIds, right.connectionIds) &&
    arraysEqual(left.skillIds, right.skillIds) &&
    arraysEqual(left.otherCapabilityIds, right.otherCapabilityIds)
  );
}

export function botAccessViewsEqual(
  left: AidenRemoteBotAccessView,
  right: AidenRemoteBotAccessView,
): boolean {
  return (
    left.botId === right.botId &&
    left.revision === right.revision &&
    left.policyEpoch === right.policyEpoch &&
    left.summary === right.summary &&
    left.accessMode === right.accessMode &&
    (left.accessMode === "full"
      ? right.accessMode === "full"
      : right.accessMode === "custom" && botSelectionsEqual(left.custom, right.custom))
  );
}

export function assertAvailableBotChatModel(
  providerId: string | undefined,
  modelId: string | undefined,
  catalog: AidenRemoteBotCapabilityCatalog,
  label: string,
): void {
  if (providerId === undefined && modelId === undefined) return;
  if (providerId === undefined || modelId === undefined) {
    throw new Error(`${label} providerId and modelId must be supplied together.`);
  }
  const provider = catalog.providers.find((candidate) => candidate.id === providerId);
  if (!provider || !provider.available) {
    throw new Error(`${label} contains an unknown or unavailable provider.`);
  }
  const model = provider.models.find((candidate) => candidate.id === modelId);
  if (!model || !model.available) {
    throw new Error(`${label} contains an unknown or unavailable provider model.`);
  }
}

export function assertBotAccessRequestMatchesView(
  request: AidenRemoteBotAccessUpdateRequest,
  response: AidenRemoteBotAccessView,
  label: string,
): void {
  if (request.accessMode !== response.accessMode) {
    throw new Error(`${label} request and response access modes do not agree.`);
  }
  if (
    request.accessMode === "custom" &&
    (response.accessMode !== "custom" || !botSelectionsEqual(request.custom, response.custom))
  ) {
    throw new Error(`${label} request and response Custom selections do not agree.`);
  }
}

export function botSummaryFieldsEqual(
  left: AidenRemoteBotSummary,
  right: AidenRemoteBotSummary,
): boolean {
  return (
    left.id === right.id &&
    left.name === right.name &&
    left.purpose === right.purpose &&
    JSON.stringify(left.avatar) === JSON.stringify(right.avatar) &&
    left.health === right.health &&
    left.createdAt === right.createdAt &&
    left.updatedAt === right.updatedAt &&
    left.revision === right.revision
  );
}

export function parseAidenRemoteBotAccessView(value: unknown): AidenRemoteBotAccessView {
  if (!isRecord(value)) throw new Error("Bot access view must be an object.");
  const accessMode = enumMember(value.accessMode, ["full", "custom"] as const, "Bot access mode");
  const custom =
    value.custom === undefined ? undefined : parseBotCustomSelection(value.custom, false);
  if ((accessMode === "custom") !== (custom !== undefined)) {
    throw new Error("Bot Custom access and custom selection must agree.");
  }
  const base: AidenRemoteBotAccessViewBase = {
    botId: boundedBotId(value.botId, "Bot access botId"),
    revision: boundedRevision(value.revision, "Bot access revision"),
    policyEpoch: boundedRevision(value.policyEpoch, "Bot access policyEpoch"),
    summary: boundedText(value.summary, "Bot access summary", 280),
  };
  return accessMode === "custom"
    ? { ...base, accessMode, custom: custom! }
    : { ...base, accessMode };
}

export function parseAidenRemoteBotDetail(value: unknown): AidenRemoteBotDetail {
  if (!isRecord(value)) throw new Error("Bot detail must be an object.");
  const summary = parseBotSummaryFields(value);
  const paused = hasOwn(value, "paused")
    ? requiredBooleanValue(value.paused, "Bot detail paused")
    : undefined;
  assertBotPausedAgreesWithState(summary.sessionState, paused === true, "Bot detail");
  const access = parseAidenRemoteBotAccessView(value.access);
  if (access.botId !== summary.id) throw new Error("Bot detail access belongs to another Bot.");
  return {
    ...summary,
    ...(hasOwn(value, "botMessaging")
      ? {
          botMessaging: parseAidenRemoteBotMessaging(value.botMessaging) as {
            receive: boolean;
            send: boolean;
          },
        }
      : {}),
    ...(paused === undefined ? {} : { paused }),
    instructions: boundedText(value.instructions, "Bot instructions", 32_000),
    access,
    ...(hasOwn(value, "modelSelection")
      ? {
          modelSelection: (() => {
            const selection = value.modelSelection;
            if (!isRecord(selection)) throw new Error("Bot model selection must be an object.");
            assertExactKeys(selection, ["providerId", "modelId"], "Bot model selection");
            return {
              providerId: boundedText(selection.providerId, "Bot model providerId", 256),
              modelId: boundedText(selection.modelId, "Bot model modelId", 512),
            };
          })(),
        }
      : {}),
    ...(hasOwn(value, "visionModelSelection")
      ? {
          visionModelSelection: (() => {
            const selection = value.visionModelSelection;
            if (!isRecord(selection))
              throw new Error("Bot vision model selection must be an object.");
            assertExactKeys(selection, ["providerId", "modelId"], "Bot vision model selection");
            return {
              providerId: boundedText(selection.providerId, "Bot vision providerId", 256),
              modelId: boundedText(selection.modelId, "Bot vision modelId", 512),
            };
          })(),
        }
      : {}),
    ...(hasOwn(value, "chatActivity")
      ? { chatActivity: parseAidenRemoteBotChatActivity(value.chatActivity) }
      : {}),
  };
}

export function parseAidenRemoteBotAccessUpdateRequest(
  value: unknown,
): AidenRemoteBotAccessUpdateRequest {
  if (!isRecord(value)) throw new Error("Bot access update request must be an object.");
  if (value.accessMode === "full") {
    const hasProviderId = hasOwn(value, "providerId");
    const hasModelId = hasOwn(value, "modelId");
    assertExactKeys(
      value,
      [
        "accessMode",
        "catalogRevision",
        "confirmedForeground",
        "providerId",
        "modelId",
        "visionModel",
      ],
      "Full Bot access update",
    );
    if (value.confirmedForeground !== true || hasProviderId !== hasModelId) {
      throw new Error("Full Bot access update requires foreground confirmation.");
    }
    return {
      accessMode: "full",
      catalogRevision: boundedRevision(value.catalogRevision, "Full Bot access catalogRevision"),
      confirmedForeground: true,
      ...(hasProviderId
        ? {
            providerId: boundedOpaqueSelectionId(value.providerId, "Full Bot providerId"),
            modelId: boundedText(value.modelId, "Full Bot modelId", 512),
          }
        : {}),
      ...(hasOwn(value, "visionModel")
        ? { visionModel: parseRemoteNullableModelSelection(value.visionModel) }
        : {}),
    };
  }
  if (value.accessMode === "custom") {
    assertExactKeys(
      value,
      ["accessMode", "catalogRevision", "custom", "visionModel"],
      "Custom Bot access update",
    );
    return {
      accessMode: "custom",
      catalogRevision: boundedRevision(value.catalogRevision, "Custom Bot access catalogRevision"),
      custom: parseBotCustomSelection(value.custom, true),
      ...(hasOwn(value, "visionModel")
        ? { visionModel: parseRemoteNullableModelSelection(value.visionModel) }
        : {}),
    };
  }
  throw new Error("Bot access update mode is invalid.");
}

export function parseAidenRemoteBotAvatarUploadRequest(
  value: unknown,
): AidenRemoteBotAvatarUploadRequest {
  if (!isRecord(value)) throw new Error("Bot avatar upload request must be an object.");
  assertExactKeys(value, ["mimeType", "data"], "Bot avatar upload request");
  const mimeType = enumMember(
    value.mimeType,
    ["image/png", "image/jpeg"] as const,
    "Bot avatar upload MIME type",
  );
  const data = boundedText(
    value.data,
    "Bot avatar upload data",
    AIDEN_REMOTE_BOT_MAX_AVATAR_BASE64_CHARACTERS,
  );
  if (data.length < 4 || data.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/u.test(data)) {
    throw new Error("Bot avatar upload data must be canonical base64.");
  }
  const decoded = Buffer.from(data, "base64");
  if (decoded.length > AIDEN_REMOTE_BOT_MAX_AVATAR_BYTES || decoded.toString("base64") !== data) {
    throw new Error("Bot avatar upload data exceeds the decoded limit or is noncanonical.");
  }
  return { mimeType, data };
}

// --- Contract revision 25 parsers -------------------------------------------

function parseBotSessionStateView(
  value: Record<string, unknown>,
  label: string,
): AidenRemoteBotSessionStateView {
  const state = enumMember(value.state, AIDEN_REMOTE_BOT_SESSION_STATES, `${label} state`);
  const interrupted = requiredBooleanValue(value.interrupted, `${label} interrupted`);
  if (interrupted !== (state === "interrupted")) {
    throw new Error(`${label} interrupted must agree with its state.`);
  }
  if (hasOwn(value, "blocked") && !interrupted) {
    throw new Error(`${label} blocked is only valid while interrupted.`);
  }
  return {
    state,
    interrupted,
    ...(hasOwn(value, "blocked")
      ? {
          blocked: enumMember(
            value.blocked,
            AIDEN_REMOTE_BOT_SESSION_BLOCKED_REASONS,
            `${label} blocked`,
          ),
        }
      : {}),
  };
}

export function parseAidenRemoteBotSessionStateView(
  value: unknown,
): AidenRemoteBotSessionStateView {
  if (!isRecord(value)) throw new Error("Bot session state must be an object.");
  assertExactKeys(value, ["state", "interrupted", "blocked"], "Bot session state");
  return parseBotSessionStateView(value, "Bot session");
}

const BOT_SESSION_ENTRY_ID = /^[A-Za-z0-9._:-]{1,128}$/u;

export function parseAidenRemoteBotSessionEntry(value: unknown): AidenRemoteBotSessionEntry {
  if (!isRecord(value)) throw new Error("Bot session entry must be an object.");
  if (
    (AIDEN_REMOTE_BOT_SETTINGS_CHANGE_ENTRY_TYPES as readonly unknown[]).includes(value.type) ||
    (AIDEN_REMOTE_BOT_SUGGESTION_ENTRY_TYPES as readonly unknown[]).includes(value.type)
  ) {
    return parseAidenRemoteBotUxEntry(value);
  }
  const id = boundedText(value.id, "Bot session entry id", 128);
  if (!BOT_SESSION_ENTRY_ID.test(id)) throw new Error("Bot session entry id is invalid.");
  switch (value.type) {
    case "message": {
      assertExactKeys(
        value,
        ["type", "id", "role", "text", "createdAt", "label", "interrupted", "submissionId"],
        "Bot session message",
      );
      const role = enumMember(
        value.role,
        ["user", "assistant"] as const,
        "Bot session message role",
      );
      if (hasOwn(value, "interrupted") && (value.interrupted !== true || role !== "assistant")) {
        throw new Error("Only an assistant message can be marked interrupted.");
      }
      // A routine's input (it has a label) is never the person's message.
      if (hasOwn(value, "submissionId") && (role !== "user" || hasOwn(value, "label"))) {
        throw new Error("Only the person's message can carry a submissionId.");
      }
      const submissionId = hasOwn(value, "submissionId")
        ? boundedText(value.submissionId, "Bot session message submissionId", 64)
        : undefined;
      if (submissionId !== undefined && !AIDEN_REMOTE_BOT_SUBMISSION_ID.test(submissionId)) {
        throw new Error("Bot session message submissionId is invalid.");
      }
      return {
        type: "message",
        id,
        role,
        text: boundedText(
          value.text,
          "Bot session message text",
          AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
          true,
        ),
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot session message createdAt") }
          : {}),
        ...(hasOwn(value, "label")
          ? { label: boundedText(value.label, "Bot session message label", 120) }
          : {}),
        ...(hasOwn(value, "interrupted") ? { interrupted: true as const } : {}),
        ...(submissionId !== undefined ? { submissionId } : {}),
      };
    }
    case "connect_card":
      assertExactKeys(
        value,
        ["type", "id", "pluginId", "name", "iconId", "reason", "status"],
        "Bot connect card",
      );
      return {
        type: "connect_card",
        id,
        pluginId: boundedPluginId(value.pluginId, "Bot connect card pluginId"),
        name: boundedText(value.name, "Bot connect card name", 120),
        iconId: boundedPluginId(value.iconId, "Bot connect card iconId"),
        reason: boundedText(value.reason, "Bot connect card reason", 280),
        status: enumMember(
          value.status,
          ["pending", "connected", "dismissed"] as const,
          "Bot connect card status",
        ),
      };
    case "notice":
      assertExactKeys(value, ["type", "id", "notice"], "Bot session notice");
      return {
        type: "notice",
        id,
        notice: enumMember(value.notice, ["session_reset"] as const, "Bot session notice"),
      };
    case "failed_turn":
      assertExactKeys(value, ["type", "id", "createdAt", "retryText"], "Bot failed turn");
      return {
        type: "failed_turn",
        id,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot failed turn createdAt") }
          : {}),
        ...(hasOwn(value, "retryText")
          ? {
              retryText: boundedText(
                value.retryText,
                "Bot failed turn retryText",
                AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
              ),
            }
          : {}),
      };
    case "peer": {
      assertExactKeys(
        value,
        [
          "type",
          "id",
          "exchangeId",
          "direction",
          "peerBotId",
          "peerName",
          "messageKind",
          "createdAt",
          "final",
        ],
        "Bot peer entry",
      );
      const messageKind = enumMember(
        value.messageKind,
        ["request", "question", "status", "fyi", "result"] as const,
        "Peer message kind",
      );
      if (hasOwn(value, "final") && (value.final !== true || messageKind !== "result"))
        throw new Error("Only a final peer result may carry the final flag.");
      return {
        type: "peer",
        id,
        exchangeId: parseBotPeerId(value.exchangeId),
        direction: enumMember(value.direction, ["sent", "received"] as const, "Peer direction"),
        peerBotId: parseBotPeerId(value.peerBotId),
        peerName: boundedText(value.peerName, "Peer name", 160),
        messageKind,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Peer entry createdAt") }
          : {}),
        ...(value.final === true ? { final: true as const } : {}),
      };
    }
    case "memory_update":
      assertExactKeys(value, ["type", "id", "createdAt", "text"], "Bot memory update");
      return {
        type: "memory_update",
        id,
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot memory update createdAt") }
          : {}),
        ...(hasOwn(value, "text")
          ? {
              text: boundedText(
                value.text,
                "Bot memory update text",
                AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS,
              ),
            }
          : {}),
      };
    case "routine_proposal": {
      assertExactKeys(
        value,
        ["type", "id", "proposalId", "name", "prompt", "label", "status", "routineId", "createdAt"],
        "Bot routine proposal",
      );
      const status = enumMember(
        value.status,
        AIDEN_REMOTE_BOT_ROUTINE_PROPOSAL_STATUSES,
        "Bot routine proposal status",
      );
      if (hasOwn(value, "routineId") && status !== "accepted") {
        throw new Error("Only an accepted routine proposal names its routine.");
      }
      return {
        type: "routine_proposal",
        id,
        proposalId: parseAidenRemoteBotRoutineProposalId(value.proposalId),
        name: boundedText(value.name, "Bot routine proposal name", 120),
        prompt: boundedText(
          value.prompt,
          "Bot routine proposal prompt",
          AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
        ),
        label: boundedText(value.label, "Bot routine proposal label", 120),
        status,
        ...(hasOwn(value, "routineId")
          ? { routineId: boundedText(value.routineId, "Bot routine proposal routineId", 160) }
          : {}),
        ...(hasOwn(value, "createdAt")
          ? { createdAt: dateTimeValue(value.createdAt, "Bot routine proposal createdAt") }
          : {}),
      };
    }
    case "shared_image": {
      assertExactKeys(value, ["type", "id", "name", "mimeType", "size"], "Bot shared image");
      const size = value.size;
      if (
        typeof size !== "number" ||
        !Number.isSafeInteger(size) ||
        size < 1 ||
        size > AIDEN_REMOTE_BOT_SHARED_IMAGE_MAX_BYTES
      ) {
        throw new Error("Bot shared image size is invalid.");
      }
      return {
        type: "shared_image",
        id,
        name: boundedText(
          value.name,
          "Bot shared image name",
          AIDEN_REMOTE_BOT_SHARED_IMAGE_NAME_MAX_CHARS,
        ),
        mimeType: enumMember(
          value.mimeType,
          AIDEN_REMOTE_BOT_SHARED_IMAGE_MIME_TYPES,
          "Bot shared image mimeType",
        ),
        size,
      };
    }
    default:
      throw new Error("Bot session entry type is invalid.");
  }
}

const BOT_ROUTINE_PROPOSAL_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u;

const BOT_MEMORY_ID = /^[0-9a-f]{16}$/u;

/** A proposal id: a lowercase UUID minted by the host. */
export function parseAidenRemoteBotRoutineProposalId(value: unknown): string {
  if (typeof value !== "string" || !BOT_ROUTINE_PROPOSAL_ID.test(value)) {
    throw new Error("Bot routine proposal id is invalid.");
  }
  return value;
}

function parseBotMemoryTarget(value: unknown, label: string): AidenRemoteBotMemoryTarget {
  return enumMember(value, ["memory", "user"] as const, label);
}

function parseBotMemoryEntryId(value: unknown, label: string): string {
  if (typeof value !== "string" || !BOT_MEMORY_ID.test(value))
    throw new Error(`${label} is invalid.`);
  return value;
}

function parseBotMemoryStore(value: unknown, label: string): AidenRemoteBotMemoryStore {
  if (!isRecord(value)) throw new Error(`${label} must be an object.`);
  assertExactKeys(value, ["entries", "usedChars", "limitChars", "overBudget"], label);
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES
  ) {
    throw new Error(
      `${label} entries must contain at most ${AIDEN_REMOTE_BOT_MEMORY_STORE_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map((entry) => {
    if (!isRecord(entry)) throw new Error(`${label} entry must be an object.`);
    assertExactKeys(entry, ["id", "text"], `${label} entry`);
    return {
      id: parseBotMemoryEntryId(entry.id, `${label} entry id`),
      text: boundedText(entry.text, `${label} entry text`, AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS),
    };
  });
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error(`${label} entry ids must be unique.`);
  }
  return {
    entries,
    usedChars: boundedIntegerValue(value.usedChars, `${label} usedChars`, 0, 1_000_000),
    limitChars: boundedIntegerValue(value.limitChars, `${label} limitChars`, 1, 1_000_000),
    overBudget: requiredBooleanValue(value.overBudget, `${label} overBudget`),
  };
}

export function parseAidenRemoteBotMemory(value: unknown): AidenRemoteBotMemory {
  if (!isRecord(value)) throw new Error("Bot memory must be an object.");
  assertExactKeys(
    value,
    ["botId", "revision", "readable", "memory", "user", "updatedAt"],
    "Bot memory",
  );
  if (!hasOwn(value, "updatedAt")) throw new Error("Bot memory updatedAt is required.");
  const revision = boundedText(value.revision, "Bot memory revision", 64);
  if (!/^[0-9a-f]{16}$/u.test(revision)) throw new Error("Bot memory revision is invalid.");
  return {
    botId: boundedBotId(value.botId, "Bot memory botId"),
    revision,
    readable: requiredBooleanValue(value.readable, "Bot memory readable"),
    memory: parseBotMemoryStore(value.memory, "Bot memory notes"),
    user: parseBotMemoryStore(value.user, "Bot memory about the person"),
    updatedAt:
      value.updatedAt === null ? null : dateTimeValue(value.updatedAt, "Bot memory updatedAt"),
  };
}

export function parseAidenRemoteBotMemoryEditRequest(
  value: unknown,
): AidenRemoteBotMemoryEditRequest {
  if (!isRecord(value)) throw new Error("Bot memory edit request must be an object.");
  assertExactKeys(value, ["edit"], "Bot memory edit request");
  const edit = value.edit;
  if (!isRecord(edit)) throw new Error("Bot memory edit must be an object.");
  switch (edit.kind) {
    case "replace":
      assertExactKeys(edit, ["kind", "target", "entryId", "text"], "Bot memory replace");
      return {
        edit: {
          kind: "replace",
          target: parseBotMemoryTarget(edit.target, "Bot memory replace target"),
          entryId: parseBotMemoryEntryId(edit.entryId, "Bot memory replace entryId"),
          text: boundedText(
            edit.text,
            "Bot memory replace text",
            AIDEN_REMOTE_BOT_MEMORY_ENTRY_MAX_CHARS,
          ),
        },
      };
    case "remove":
      assertExactKeys(edit, ["kind", "target", "entryId"], "Bot memory remove");
      return {
        edit: {
          kind: "remove",
          target: parseBotMemoryTarget(edit.target, "Bot memory remove target"),
          entryId: parseBotMemoryEntryId(edit.entryId, "Bot memory remove entryId"),
        },
      };
    case "clear":
      assertExactKeys(edit, ["kind"], "Bot memory clear");
      return { edit: { kind: "clear" } };
    default:
      throw new Error("Bot memory edit kind is invalid.");
  }
}

export function parseAidenRemoteBotMemoryEditResponse(
  value: unknown,
): AidenRemoteBotMemoryEditResponse {
  if (!isRecord(value)) throw new Error("Bot memory edit response must be an object.");
  assertExactKeys(value, ["ok", "view"], "Bot memory edit response");
  if (value.ok !== true) throw new Error("Bot memory edit response must be ok.");
  return { ok: true, view: parseAidenRemoteBotMemory(value.view) };
}

export function parseAidenRemoteBotRoutineProposalRespondRequest(
  value: unknown,
): AidenRemoteBotRoutineProposalRespondRequest {
  if (!isRecord(value)) throw new Error("Bot routine proposal response must be an object.");
  assertExactKeys(value, ["decision"], "Bot routine proposal response");
  return {
    decision: enumMember(
      value.decision,
      ["accept", "dismiss"] as const,
      "Bot routine proposal decision",
    ),
  };
}

export function parseAidenRemoteBotRoutineProposalRespondResult(
  value: unknown,
): AidenRemoteBotRoutineProposalRespondResult {
  if (!isRecord(value)) throw new Error("Bot routine proposal result must be an object.");
  assertExactKeys(value, ["status", "routineId"], "Bot routine proposal result");
  const status = enumMember(
    value.status,
    ["accepted", "dismissed"] as const,
    "Bot routine proposal result status",
  );
  if (hasOwn(value, "routineId") !== (status === "accepted")) {
    throw new Error("An accepted routine proposal, and only one, names its routine.");
  }
  return {
    status,
    ...(hasOwn(value, "routineId")
      ? { routineId: boundedText(value.routineId, "Bot routine proposal routineId", 160) }
      : {}),
  };
}

export function parseAidenRemoteBotRoutineSuggestionList(
  value: unknown,
): AidenRemoteBotRoutineSuggestionList {
  if (!isRecord(value)) throw new Error("Bot routine suggestions must be an object.");
  assertExactKeys(value, ["suggestions"], "Bot routine suggestions");
  if (!Array.isArray(value.suggestions) || value.suggestions.length > 8) {
    throw new Error("Bot routine suggestions must contain at most 8 items.");
  }
  return {
    suggestions: value.suggestions.map((suggestion) => {
      if (!isRecord(suggestion)) throw new Error("Bot routine suggestion must be an object.");
      assertExactKeys(
        suggestion,
        ["id", "name", "prompt", "schedule", "label"],
        "Bot routine suggestion",
      );
      return {
        id: enumMember(suggestion.id, ["daily-check-in"] as const, "Bot routine suggestion id"),
        name: boundedText(suggestion.name, "Bot routine suggestion name", 120),
        prompt: boundedText(suggestion.prompt, "Bot routine suggestion prompt", 32_000),
        schedule: parseAidenRemoteBotRoutineSchedule(suggestion.schedule),
        label: boundedText(suggestion.label, "Bot routine suggestion label", 120),
      };
    }),
  };
}

export function parseAidenRemoteBotRoutineNotificationList(
  value: unknown,
): AidenRemoteBotRoutineNotificationList {
  if (!isRecord(value)) throw new Error("Bot routine notifications must be an object.");
  assertExactKeys(value, ["notifications", "now"], "Bot routine notifications");
  if (
    !Array.isArray(value.notifications) ||
    value.notifications.length > AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX
  ) {
    throw new Error(
      `Bot routine notifications must contain at most ${AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATIONS_MAX} items.`,
    );
  }
  const notifications = value.notifications.map((notification) => {
    if (!isRecord(notification)) throw new Error("Bot routine notification must be an object.");
    assertExactKeys(
      notification,
      [
        "id",
        "kind",
        "botId",
        "botName",
        "routineId",
        "routineName",
        "status",
        "finishedAt",
        "preview",
      ],
      "Bot routine notification",
    );
    const kind = hasOwn(notification, "kind")
      ? enumMember(
          notification.kind,
          AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_KINDS,
          "Bot notification kind",
        )
      : "routine";
    // A routine result says which routine ran and how it ended; an issue card
    // carries neither, and its `routineName` is the card's own title.
    if (kind === "issue" || kind === "peer" || kind === "message") {
      if (hasOwn(notification, "routineId") || hasOwn(notification, "status")) {
        throw new Error(
          "Bot issue, peer and message notifications must not carry routineId or status.",
        );
      }
    } else if (!hasOwn(notification, "routineId") || !hasOwn(notification, "status")) {
      throw new Error("Bot routine notification must carry routineId and status.");
    }
    return {
      id: boundedText(notification.id, "Bot routine notification id", 160),
      ...(hasOwn(notification, "kind") ? { kind } : {}),
      botId: boundedBotId(notification.botId, "Bot routine notification botId"),
      botName: boundedText(notification.botName, "Bot routine notification botName", 80),
      ...(hasOwn(notification, "routineId")
        ? {
            routineId: boundedText(
              notification.routineId,
              "Bot routine notification routineId",
              160,
            ),
          }
        : {}),
      routineName: boundedText(
        notification.routineName,
        "Bot routine notification routineName",
        120,
      ),
      ...(hasOwn(notification, "status")
        ? {
            status: enumMember(
              notification.status,
              ["succeeded", "failed"] as const,
              "Bot routine notification status",
            ),
          }
        : {}),
      finishedAt: dateTimeValue(notification.finishedAt, "Bot routine notification finishedAt"),
      preview: boundedText(
        notification.preview,
        "Bot routine notification preview",
        AIDEN_REMOTE_BOT_ROUTINE_NOTIFICATION_PREVIEW_MAX_CHARS,
      ),
    };
  });
  if (new Set(notifications.map((notification) => notification.id)).size !== notifications.length) {
    throw new Error("Bot routine notification ids must be unique.");
  }
  return { notifications, now: dateTimeValue(value.now, "Bot routine notifications now") };
}

/** The §11 allow-list: phase, app and startedAt, and nothing from the step. */
export function parseAidenRemoteBotSessionActivity(value: unknown): AidenRemoteBotSessionActivity {
  if (!isRecord(value)) throw new Error("Bot session activity must be an object.");
  assertExactKeys(value, ["phase", "app", "startedAt"], "Bot session activity");
  const phase = boundedText(value.phase, "Bot session activity phase", 32);
  if (!AIDEN_REMOTE_BOT_ACTIVITY_PHASE.test(phase))
    throw new Error("Bot session activity phase is invalid.");
  return {
    phase,
    ...(hasOwn(value, "app")
      ? {
          app: boundedText(
            value.app,
            "Bot session activity app",
            AIDEN_REMOTE_BOT_ACTIVITY_APP_MAX_CHARS,
          ),
        }
      : {}),
    startedAt: boundedIntegerValue(
      value.startedAt,
      "Bot session activity startedAt",
      0,
      Number.MAX_SAFE_INTEGER,
    ),
  };
}

export function parseAidenRemoteBotQueuedMessage(value: unknown): AidenRemoteBotQueuedMessage {
  if (!isRecord(value)) throw new Error("Bot queued message must be an object.");
  assertExactKeys(value, ["submissionId", "mode", "text"], "Bot queued message");
  const submissionId = boundedText(value.submissionId, "Bot queued message submissionId", 64);
  if (!AIDEN_REMOTE_BOT_SUBMISSION_ID.test(submissionId))
    throw new Error("Bot queued message submissionId is invalid.");
  return {
    submissionId,
    mode: enumMember(value.mode, AIDEN_REMOTE_BOT_WHEN_BUSY_MODES, "Bot queued message mode"),
    text: boundedText(value.text, "Bot queued message text", AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS),
  };
}

export function parseAidenRemoteBotQueuedList(value: unknown): AidenRemoteBotQueuedMessage[] {
  if (!Array.isArray(value)) throw new Error("Bot queued messages must be an array.");
  if (value.length > AIDEN_REMOTE_BOT_QUEUED_MAX) {
    throw new Error(
      `Bot queued messages must contain at most ${AIDEN_REMOTE_BOT_QUEUED_MAX} items.`,
    );
  }
  const queued = value.map(parseAidenRemoteBotQueuedMessage);
  if (new Set(queued.map((message) => message.submissionId)).size !== queued.length) {
    throw new Error("Bot queued message ids must be unique.");
  }
  return queued;
}

export function parseAidenRemoteBotSession(value: unknown): AidenRemoteBotSession {
  if (!isRecord(value)) throw new Error("Bot session must be an object.");
  assertExactKeys(
    value,
    [
      "botId",
      "epoch",
      "seq",
      "state",
      "interrupted",
      "blocked",
      "partial",
      "entries",
      "hasOlder",
      "question",
      "approval",
      "activity",
      "queued",
      "handoff",
      "issues",
      "accessRequest",
      "plan",
    ],
    "Bot session",
  );
  if (!hasOwn(value, "question")) throw new Error("Bot session question is required.");
  if (!hasOwn(value, "approval")) throw new Error("Bot session approval is required.");
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
  ) {
    throw new Error(
      `Bot session entries must contain at most ${AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map(parseAidenRemoteBotSessionEntry);
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error("Bot session entry ids must be unique.");
  }
  return {
    botId: boundedBotId(value.botId, "Bot session botId"),
    epoch: boundedEpoch(value.epoch, "Bot session epoch"),
    seq: boundedIntegerValue(value.seq, "Bot session seq", 0, Number.MAX_SAFE_INTEGER),
    ...parseBotSessionStateView(value, "Bot session"),
    ...(hasOwn(value, "partial")
      ? {
          partial: boundedText(
            value.partial,
            "Bot session partial",
            AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
            true,
          ),
        }
      : {}),
    entries,
    hasOlder: requiredBooleanValue(value.hasOlder, "Bot session hasOlder"),
    question: value.question === null ? null : parseAidenRemoteBotQuestion(value.question),
    approval: value.approval === null ? null : parseAidenRemoteBotApproval(value.approval),
    ...(hasOwn(value, "activity")
      ? {
          activity:
            value.activity === null ? null : parseAidenRemoteBotSessionActivity(value.activity),
        }
      : {}),
    ...(hasOwn(value, "queued") ? { queued: parseAidenRemoteBotQueuedList(value.queued) } : {}),
    ...(hasOwn(value, "handoff")
      ? { handoff: value.handoff === null ? null : parseAidenRemoteBotHandoff(value.handoff) }
      : {}),
    ...(hasOwn(value, "issues") ? { issues: parseAidenRemoteBotIssueList(value.issues) } : {}),
    ...(hasOwn(value, "plan")
      ? { plan: value.plan === null ? null : parseAidenRemoteBotPlan(value.plan) }
      : {}),
    ...(hasOwn(value, "accessRequest")
      ? {
          accessRequest:
            value.accessRequest === null
              ? null
              : parseAidenRemoteBotAccessRequest(value.accessRequest),
        }
      : {}),
  };
}

export function parseAidenRemoteBotSessionEntriesPage(
  value: unknown,
): AidenRemoteBotSessionEntriesPage {
  if (!isRecord(value)) throw new Error("Bot session page must be an object.");
  assertExactKeys(value, ["botId", "epoch", "entries", "hasOlder"], "Bot session page");
  if (
    !Array.isArray(value.entries) ||
    value.entries.length > AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES
  ) {
    throw new Error(
      `Bot session page entries must contain at most ${AIDEN_REMOTE_BOT_SESSION_MAX_ENTRIES} items.`,
    );
  }
  const entries = value.entries.map(parseAidenRemoteBotSessionEntry);
  if (new Set(entries.map((entry) => entry.id)).size !== entries.length) {
    throw new Error("Bot session page entry ids must be unique.");
  }
  return {
    botId: boundedBotId(value.botId, "Bot session page botId"),
    epoch: boundedEpoch(value.epoch, "Bot session page epoch"),
    entries,
    hasOlder: requiredBooleanValue(value.hasOlder, "Bot session page hasOlder"),
  };
}

/** The `before` cursor of a session page: an entry id the device already holds. */
export function parseAidenRemoteBotSessionEntryId(value: unknown): string {
  const id = boundedText(value, "Bot session entry id", 128);
  if (!BOT_SESSION_ENTRY_ID.test(id)) throw new Error("Bot session entry id is invalid.");
  return id;
}

/** A queued message's `submissionId`, as the session's `queued` list names it. */
export function parseAidenRemoteBotSubmissionId(value: unknown): string {
  const id = boundedText(value, "Bot submissionId", 64);
  if (!AIDEN_REMOTE_BOT_SUBMISSION_ID.test(id)) throw new Error("Bot submissionId is invalid.");
  return id;
}

export function parseAidenRemoteBotQueuedWithdrawReceipt(
  value: unknown,
): AidenRemoteBotQueuedWithdrawReceipt {
  if (!isRecord(value)) throw new Error("Bot queued withdraw receipt must be an object.");
  assertExactKeys(value, ["submissionId", "outcome"], "Bot queued withdraw receipt");
  return {
    submissionId: parseAidenRemoteBotSubmissionId(value.submissionId),
    outcome: enumMember(
      value.outcome,
      AIDEN_REMOTE_BOT_QUEUED_WITHDRAW_OUTCOMES,
      "Bot queued withdraw outcome",
    ),
  };
}

export function parseAidenRemoteBotSessionEvent(value: unknown): AidenRemoteBotSessionEvent {
  if (!isRecord(value)) throw new Error("Bot session event must be an object.");
  assertExactKeys(
    value,
    ["protocolVersion", "botId", "epoch", "seq", "type", "payload"],
    "Bot session event",
  );
  if (value.protocolVersion !== AIDEN_REMOTE_PROTOCOL_VERSION) {
    throw new Error("Bot session event protocolVersion must be 1.");
  }
  const base = {
    protocolVersion: AIDEN_REMOTE_PROTOCOL_VERSION,
    botId: boundedBotId(value.botId, "Bot session event botId"),
    epoch: boundedEpoch(value.epoch, "Bot session event epoch"),
    seq: boundedIntegerValue(value.seq, "Bot session event seq", 0, Number.MAX_SAFE_INTEGER),
  };
  const payload = value.payload;
  if (!isRecord(payload)) throw new Error("Bot session event payload must be an object.");
  const type = enumMember(
    value.type,
    AIDEN_REMOTE_BOT_SESSION_EVENT_TYPES,
    "Bot session event type",
  );
  switch (type) {
    case "snapshot": {
      assertExactKeys(payload, ["session"], "Bot session snapshot event");
      const session = parseAidenRemoteBotSession(payload.session);
      if (
        session.botId !== base.botId ||
        session.epoch !== base.epoch ||
        session.seq !== base.seq
      ) {
        throw new Error("Bot session snapshot event must match its session.");
      }
      return { ...base, type, payload: { session } };
    }
    case "partial":
      assertExactKeys(payload, ["text"], "Bot session partial event");
      return {
        ...base,
        type,
        payload: {
          text: boundedText(
            payload.text,
            "Bot session partial",
            AIDEN_REMOTE_BOT_SESSION_MAX_TEXT_CHARS,
            true,
          ),
        },
      };
    case "entry":
      assertExactKeys(payload, ["entry"], "Bot session entry event");
      return { ...base, type, payload: { entry: parseAidenRemoteBotSessionEntry(payload.entry) } };
    case "state":
      return { ...base, type, payload: parseAidenRemoteBotSessionStateView(payload) };
    case "question":
      assertExactKeys(payload, ["question"], "Bot session question event");
      return {
        ...base,
        type,
        payload: {
          question:
            payload.question === null ? null : parseAidenRemoteBotQuestion(payload.question),
        },
      };
    case "approval":
      assertExactKeys(payload, ["approval"], "Bot session approval event");
      return {
        ...base,
        type,
        payload: {
          approval:
            payload.approval === null ? null : parseAidenRemoteBotApproval(payload.approval),
        },
      };
    case "activity":
      assertExactKeys(payload, ["activity"], "Bot session activity event");
      if (!hasOwn(payload, "activity"))
        throw new Error("Bot session activity event activity is required.");
      return {
        ...base,
        type,
        payload: {
          activity:
            payload.activity === null ? null : parseAidenRemoteBotSessionActivity(payload.activity),
        },
      };
    case "queued":
      assertExactKeys(payload, ["queued"], "Bot session queued event");
      return { ...base, type, payload: { queued: parseAidenRemoteBotQueuedList(payload.queued) } };
    case "plan":
      assertExactKeys(payload, ["plan"], "Bot plan event");
      if (!hasOwn(payload, "plan")) throw new Error("Bot plan event plan is required.");
      return {
        ...base,
        type: "plan",
        payload: { plan: payload.plan === null ? null : parseAidenRemoteBotPlan(payload.plan) },
      };
    case "access_request":
      assertExactKeys(payload, ["accessRequest"], "Bot access request event");
      if (!hasOwn(payload, "accessRequest"))
        throw new Error("Bot access request event accessRequest is required.");
      return {
        ...base,
        type: "access_request",
        payload: {
          accessRequest:
            payload.accessRequest === null
              ? null
              : parseAidenRemoteBotAccessRequest(payload.accessRequest),
        },
      };
    case "handoff":
      assertExactKeys(payload, ["handoff"], "Bot session handoff event");
      if (!hasOwn(payload, "handoff"))
        throw new Error("Bot session handoff event handoff is required.");
      return {
        ...base,
        type,
        payload: {
          handoff: payload.handoff === null ? null : parseAidenRemoteBotHandoff(payload.handoff),
        },
      };
    case "issues":
      assertExactKeys(payload, ["issues"], "Bot session issues event");
      return { ...base, type, payload: { issues: parseAidenRemoteBotIssueList(payload.issues) } };
    case "closed":
      assertExactKeys(payload, [], "Bot session closed event");
      return { ...base, type, payload: {} };
  }
}

const BOT_ATTACHMENT_ID = /^att_[A-Za-z0-9_-]{43}$/u;

export const AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS = 10;

export function parseAidenRemoteBotMessageRequest(
  value: unknown,
  options: { allowWhenBusy?: boolean; allowAttachments?: boolean } = {},
): AidenRemoteBotMessageRequest {
  if (!isRecord(value)) throw new Error("Bot message request must be an object.");
  assertExactKeys(
    value,
    [
      "text",
      ...(options.allowWhenBusy === true ? ["whenBusy"] : []),
      ...(options.allowAttachments === true ? ["attachmentIds"] : []),
    ],
    "Bot message request",
  );
  const attachmentIds = hasOwn(value, "attachmentIds")
    ? parseBotAttachmentIds(value.attachmentIds)
    : undefined;
  // With attachments the words are optional, as in a workspace chat.
  const text = boundedText(
    value.text,
    "Bot message text",
    AIDEN_REMOTE_BOT_MESSAGE_MAX_CHARS,
    attachmentIds !== undefined,
  );
  if (attachmentIds === undefined && text.trim().length === 0)
    throw new Error("Bot message text must not be blank.");
  return {
    text,
    ...(hasOwn(value, "whenBusy")
      ? {
          whenBusy: enumMember(
            value.whenBusy,
            AIDEN_REMOTE_BOT_WHEN_BUSY_MODES,
            "Bot message whenBusy",
          ),
        }
      : {}),
    ...(attachmentIds ? { attachmentIds } : {}),
  };
}

function parseBotAttachmentIds(value: unknown): string[] {
  if (
    !Array.isArray(value) ||
    value.length === 0 ||
    value.length > AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS
  ) {
    throw new Error(
      `Bot message attachmentIds must list 1–${AIDEN_REMOTE_BOT_MESSAGE_MAX_ATTACHMENTS} references.`,
    );
  }
  const seen = new Set<string>();
  for (const id of value) {
    if (typeof id !== "string" || !BOT_ATTACHMENT_ID.test(id) || seen.has(id)) {
      throw new Error("Bot message attachmentIds are invalid.");
    }
    seen.add(id);
  }
  return [...seen];
}

/** A Bot's waiting question. `null` in a session means nothing is waiting. */
export function parseAidenRemoteBotQuestion(value: unknown): AidenRemoteBotQuestion {
  if (!isRecord(value)) throw new Error("Bot question must be an object.");
  assertExactKeys(value, ["waitId", "toolCallId", "questions"], "Bot question");
  const questions = parseAskUserQuestions(value.questions);
  if (!questions) throw new Error("Bot question questions are invalid.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot question waitId"),
    toolCallId: boundedText(value.toolCallId, "Bot question toolCallId", 128),
    questions,
  };
}

export function parseAidenRemoteBotAllowedEntryId(value: unknown): string {
  const id = boundedText(value, "Bot allowed entry id", 80);
  if (!/^[A-Za-z0-9_-]{1,80}$/u.test(id)) throw new Error("Bot allowed entry id is invalid.");
  return id;
}

export function parseAidenRemoteBotAllowedCursor(value: unknown): string {
  if (typeof value !== "string" || !/^cur_[A-Za-z0-9_-]{43}$/u.test(value))
    throw new Error("Bot allowed cursor is invalid.");
  return value;
}

export function parseAidenRemoteBotAllowedList(value: unknown): AidenRemoteBotAllowedList {
  if (!isRecord(value)) throw new Error("Bot allowed list must be an object.");
  assertExactKeys(value, ["botId", "entries", "nextCursor"], "Bot allowed list");
  if (!Array.isArray(value.entries) || value.entries.length > AIDEN_REMOTE_BOT_ALLOWED_PAGE_SIZE)
    throw new Error("Bot allowed page is too large.");
  const entries = value.entries.map((entry): AidenRemoteBotAllowedEntry => {
    if (!isRecord(entry)) throw new Error("Bot allowed entry must be an object.");
    assertExactKeys(
      entry,
      ["id", "kind", "what", "addedAt", "uses", "lastUsedAt"],
      "Bot allowed entry",
    );
    const base = {
      id: parseAidenRemoteBotAllowedEntryId(entry.id),
      what: planDisplayText(entry.what, 200),
      addedAt: dateTimeValue(entry.addedAt, "Bot allowed date"),
    };
    if (entry.kind === "folder") {
      if (hasOwn(entry, "uses") || hasOwn(entry, "lastUsedAt"))
        throw new Error("A folder has no use count.");
      return { ...base, kind: "folder" };
    }
    if (entry.kind !== "rule" || !Number.isSafeInteger(entry.uses) || (entry.uses as number) < 0)
      throw new Error("Bot allowed usage is invalid.");
    if (hasOwn(entry, "lastUsedAt") && entry.uses === 0)
      throw new Error("An unused rule has no last used date.");
    return {
      ...base,
      kind: "rule",
      uses: entry.uses as number,
      ...(hasOwn(entry, "lastUsedAt")
        ? { lastUsedAt: dateTimeValue(entry.lastUsedAt, "Bot last used date") }
        : {}),
    };
  });
  if (new Set(entries.map((e) => e.id)).size !== entries.length)
    throw new Error("Bot allowed entries must be unique.");
  return {
    botId: boundedBotId(value.botId, "Bot allowed botId"),
    entries,
    ...(hasOwn(value, "nextCursor")
      ? { nextCursor: parseAidenRemoteBotAllowedCursor(value.nextCursor) }
      : {}),
  };
}

/** Structural only; answers are checked against the waiting question when it settles. */
export function parseAidenRemoteBotQuestionAnswerRequest(
  value: unknown,
): AidenRemoteBotQuestionAnswerRequest {
  return parseAidenRemoteQuestionRespondRequest(value);
}

export function parseAidenRemoteBotQuestionAnswerReceipt(
  value: unknown,
): AidenRemoteBotQuestionAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot question answer receipt must be an object.");
  assertExactKeys(value, ["waitId"], "Bot question answer receipt");
  return { waitId: parseBotQuestionWaitId(value.waitId, "Bot question answer receipt waitId") };
}

/** A wait id in a hand-off route or payload (the same grammar as a question's). */
export function parseAidenRemoteBotPlanId(value: unknown): string {
  const id = boundedText(value, "Bot plan id", 64);
  if (!/^[A-Za-z0-9-]{1,64}$/u.test(id)) throw new Error("Bot plan id is invalid.");
  return id;
}

export function parseAidenRemoteBotPlan(value: unknown): AidenRemoteBotPlan {
  if (!isRecord(value)) throw new Error("Bot plan must be an object.");
  assertExactKeys(
    value,
    ["planId", "status", "title", "why", "steps", "items", "expiresAt", "from"],
    "Bot plan",
  );
  const status = value.status;
  if (
    status !== "pending" &&
    status !== "active" &&
    status !== "finished" &&
    status !== "stopped" &&
    status !== "expired"
  )
    throw new Error("Bot plan status is invalid.");
  if (
    !Array.isArray(value.steps) ||
    value.steps.length < 1 ||
    value.steps.length > 10 ||
    !Array.isArray(value.items) ||
    value.items.length < 1 ||
    value.items.length > 8
  )
    throw new Error("Bot plan lists are invalid.");
  const steps = value.steps.map((step): AidenRemoteBotPlan["steps"][number] => {
    if (!isRecord(step)) throw new Error("Bot plan step is invalid.");
    assertExactKeys(step, ["text", "status"], "Bot plan step");
    if (step.status !== "pending" && step.status !== "done" && step.status !== "skipped")
      throw new Error("Bot plan step status is invalid.");
    return { text: planDisplayText(step.text, 200), status: step.status };
  });
  const items = value.items.map((item): AidenRemoteBotPlan["items"][number] => {
    if (!isRecord(item)) throw new Error("Bot plan item is invalid.");
    assertExactKeys(item, ["line", "details", "used", "max"], "Bot plan item");
    if (!Array.isArray(item.details) || item.details.length > 6)
      throw new Error("Bot plan details are invalid.");
    const counted = hasOwn(item, "used") || hasOwn(item, "max");
    if (
      counted &&
      (!Number.isInteger(item.used) ||
        !Number.isInteger(item.max) ||
        (item.used as number) < 0 ||
        (item.max as number) < 1 ||
        (item.max as number) > 25 ||
        (item.used as number) > (item.max as number))
    )
      throw new Error("Bot plan counts are invalid.");
    return {
      line: planDisplayText(item.line, 120),
      details: item.details.map((detail) => planDisplayText(detail, 160)),
      ...(counted ? { used: item.used as number, max: item.max as number } : {}),
    };
  });
  return {
    planId: parseAidenRemoteBotPlanId(value.planId),
    status,
    title: planDisplayText(value.title, 80),
    why: planDisplayText(value.why, 300),
    steps,
    items,
    ...(hasOwn(value, "expiresAt")
      ? { expiresAt: dateTimeValue(value.expiresAt, "Bot plan expiry") }
      : {}),
    ...(hasOwn(value, "from") ? { from: planDisplayText(value.from, 120) } : {}),
  };
}

export function parseAidenRemoteBotPlanRespondRequest(
  value: unknown,
): AidenRemoteBotPlanRespondRequest {
  if (!isRecord(value)) throw new Error("Bot plan response must be an object.");
  assertExactKeys(value, ["decision"], "Bot plan response");
  if (value.decision !== "approve" && value.decision !== "not_now" && value.decision !== "stop")
    throw new Error("Bot plan decision is invalid.");
  return { decision: value.decision };
}

export function parseAidenRemoteBotPlanRespondReceipt(
  value: unknown,
): AidenRemoteBotPlanRespondReceipt {
  if (!isRecord(value)) throw new Error("Bot plan receipt must be an object.");
  assertExactKeys(value, ["planId", "status"], "Bot plan receipt");
  if (
    value.status !== "active" &&
    value.status !== "finished" &&
    value.status !== "stopped" &&
    value.status !== "expired"
  )
    throw new Error("Bot plan receipt status is invalid.");
  return { planId: parseAidenRemoteBotPlanId(value.planId), status: value.status };
}

export function parseAidenRemoteBotAccessRequest(value: unknown): AidenRemoteBotAccessRequest {
  if (!isRecord(value)) throw new Error("Bot access request must be an object.");
  assertExactKeys(
    value,
    ["waitId", "target", "label", "place", "why", "choices", "approvalCount"],
    "Bot access request",
  );
  if (hasOwn(value, "approvalCount")) {
    parseBotApprovalCount(value.approvalCount);
    if (
      value.target !== "folder" ||
      !Array.isArray(value.choices) ||
      !value.choices.includes("always")
    )
      throw new Error("This folder cannot offer an approval count.");
  }
  // The shared parser enforces target-specific fields and the exact offered choice order.
  for (const [key, max] of [
    ["label", 120],
    ["why", 400],
    ["place", 512],
  ] as const) {
    if (key === "place" && !hasOwn(value, key)) continue;
    const text = boundedText(value[key], `Bot access ${key}`, max);
    if (!text.trim() || withoutBotHandoffControls(text) !== text)
      throw new Error(`Bot access ${key} is invalid.`);
  }
  const card = botPendingAccessRequestOf({ ...value, botId: "remote", toolCallId: "remote" });
  if (
    !card ||
    (value.place !== undefined &&
      !(
        typeof value.place === "string" &&
        (value.place.startsWith("~/") || value.place.startsWith("/"))
      ))
  )
    throw new Error("Bot access request is invalid.");
  return {
    waitId: card.waitId,
    target: card.target,
    label: card.label,
    why: card.why,
    choices: [...card.choices],
    ...(card.place === undefined ? {} : { place: card.place }),
    ...(hasOwn(value, "approvalCount")
      ? { approvalCount: parseBotApprovalCount(value.approvalCount) }
      : {}),
  };
}

export function parseAidenRemoteBotAccessAnswerRequest(
  value: unknown,
): AidenRemoteBotAccessAnswerRequest {
  if (!isRecord(value)) throw new Error("Bot access answer must be an object.");
  assertExactKeys(value, ["choice"], "Bot access answer");
  const choice = parseBotAccessChoice(value.choice);
  if (!choice) throw new Error("Bot access choice is invalid.");
  return { choice };
}

export function parseAidenRemoteBotAccessAnswerReceipt(
  value: unknown,
): AidenRemoteBotAccessAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot access receipt must be an object.");
  assertExactKeys(value, ["answered", "savedForFuture"], "Bot access receipt");
  if (value.answered !== true) throw new Error("Bot access receipt must be answered.");
  if (hasOwn(value, "savedForFuture") && value.savedForFuture !== true)
    throw new Error("Bot access receipt savedForFuture must be true when present.");
  return { answered: true, ...(value.savedForFuture === true ? { savedForFuture: true } : {}) };
}

export function parseAidenRemoteBotHandoffWaitId(
  value: unknown,
  label = "Bot hand-off waitId",
): string {
  return parseBotQuestionWaitId(value, label);
}

/** Revision 37: the hand-off a Bot waits on. `null` in a session means nothing is waiting. */
export function parseAidenRemoteBotHandoff(value: unknown): AidenRemoteBotHandoff {
  if (!isRecord(value)) throw new Error("Bot hand-off must be an object.");
  assertExactKeys(
    value,
    ["waitId", "kind", "action", "why", "open", "takesNote", "onMac"],
    "Bot hand-off",
  );
  if (hasOwn(value, "takesNote") && value.takesNote !== false)
    throw new Error("Bot hand-off takesNote must be false when present.");
  if (hasOwn(value, "onMac") && value.onMac !== true)
    throw new Error("Bot hand-off onMac must be true when present.");
  if (hasOwn(value, "onMac") && (value.kind !== "action" || hasOwn(value, "open"))) {
    throw new Error("Bot hand-off onMac is only for an action card without open.");
  }
  let open: { url: string } | undefined;
  if (hasOwn(value, "open")) {
    if (!isRecord(value.open)) throw new Error("Bot hand-off open must be an object.");
    assertExactKeys(value.open, ["url"], "Bot hand-off open");
    const url = boundedText(value.open.url, "Bot hand-off open url", BOT_HANDOFF_URL_MAX_CHARS);
    if (!isBotHandoffOpenUrl(url)) throw new Error("Bot hand-off open url must be an https URL.");
    open = { url };
  }
  const action = boundedText(value.action, "Bot hand-off action", BOT_HANDOFF_ACTION_MAX_CHARS);
  if (action.trim().length === 0) throw new Error("Bot hand-off action must not be blank.");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off waitId"),
    kind: enumMember(value.kind, AIDEN_REMOTE_BOT_HANDOFF_KINDS, "Bot hand-off kind"),
    action,
    ...(hasOwn(value, "why")
      ? { why: boundedText(value.why, "Bot hand-off why", BOT_HANDOFF_WHY_MAX_CHARS) }
      : {}),
    ...(open ? { open } : {}),
    ...(hasOwn(value, "takesNote") ? { takesNote: false as const } : {}),
    ...(hasOwn(value, "onMac") ? { onMac: true as const } : {}),
  };
}

/** `{ outcome, note? }` with known outcomes; a note is non-blank and at most 4,000 characters. */
export function parseAidenRemoteBotHandoffAnswerRequest(
  value: unknown,
): AidenRemoteBotHandoffAnswerRequest {
  if (!isRecord(value)) throw new Error("Bot hand-off answer must be an object.");
  assertExactKeys(value, ["outcome", "note"], "Bot hand-off answer");
  const outcome = enumMember(
    value.outcome,
    AIDEN_REMOTE_BOT_HANDOFF_OUTCOMES,
    "Bot hand-off answer outcome",
  );
  if (!hasOwn(value, "note")) return { outcome };
  const note = boundedText(value.note, "Bot hand-off answer note", BOT_HANDOFF_NOTE_MAX_CHARS);
  if (note.trim().length === 0) throw new Error("Bot hand-off answer note must not be blank.");
  return { outcome, note };
}

export function parseAidenRemoteBotHandoffAnswerReceipt(
  value: unknown,
): AidenRemoteBotHandoffAnswerReceipt {
  if (!isRecord(value)) throw new Error("Bot hand-off answer receipt must be an object.");
  assertExactKeys(value, ["waitId"], "Bot hand-off answer receipt");
  return { waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off answer receipt waitId") };
}

export function parseAidenRemoteBotHandoffOpenOnMacReceipt(
  value: unknown,
): AidenRemoteBotHandoffOpenOnMacReceipt {
  if (!isRecord(value)) throw new Error("Bot hand-off open-on-Mac receipt must be an object.");
  assertExactKeys(value, ["waitId", "opened"], "Bot hand-off open-on-Mac receipt");
  return {
    waitId: parseBotQuestionWaitId(value.waitId, "Bot hand-off open-on-Mac receipt waitId"),
    opened: requiredBooleanValue(value.opened, "Bot hand-off open-on-Mac receipt opened"),
  };
}

// --- Contract revision 42: Bot issues on phones (`bot:issues`).

/**
 * One card action a phone may send, read through the shared Bot issue parser.
 * `open_settings` is the desktop's own surface and never crosses the wire.
 */
export function parseAidenRemoteBotIssueAction(value: unknown): AidenRemoteBotIssueAction {
  const action = botIssueActionOf(value, true);
  if (action === null || action.kind === "open_settings")
    throw new Error("Bot issue action is invalid.");
  return action;
}

export function parseAidenRemoteBotIssue(value: unknown): AidenRemoteBotIssue {
  if (!isRecord(value)) throw new Error("Bot issue must be an object.");
  assertExactKeys(
    value,
    ["id", "kind", "title", "body", "routineId", "actions", "createdAt", "resolved"],
    "Bot issue",
  );
  const id = boundedText(value.id, "Bot issue id", 160);
  if (!BOT_ISSUE_ID_PATTERN.test(id)) throw new Error("Bot issue id is invalid.");
  const kind = botIssueKindOf(value.kind, true);
  if (kind === null) throw new Error("Bot issue kind is invalid.");
  if (!Array.isArray(value.actions) || value.actions.length > 2) {
    throw new Error("Bot issue actions must list at most 2 entries.");
  }
  const actions = value.actions.map(parseAidenRemoteBotIssueAction);
  if (kind !== "access_needed" && actions.some((action) => action.kind === "dismiss_access"))
    throw new Error("Only access issues can offer Not now.");
  const resolved = requiredBooleanValue(value.resolved, "Bot issue resolved");
  // A settled card offers nothing a phone may take: every action acted.
  if (resolved && actions.length > 0) throw new Error("Bot issue resolved must not offer actions.");
  let routineId: string | undefined;
  if (hasOwn(value, "routineId")) {
    routineId = boundedText(value.routineId, "Bot issue routineId", 160);
    if (!BOT_ISSUE_ID_PATTERN.test(routineId)) throw new Error("Bot issue routineId is invalid.");
  }
  return {
    id,
    kind,
    title: boundedText(value.title, "Bot issue title", BOT_ISSUE_LIMITS.titleChars),
    body: boundedText(value.body, "Bot issue body", BOT_ISSUE_LIMITS.bodyChars, true),
    ...(routineId === undefined ? {} : { routineId }),
    actions,
    createdAt: dateTimeValue(value.createdAt, "Bot issue createdAt"),
    resolved,
  };
}

/** At most `AIDEN_REMOTE_BOT_ISSUE_MAX` cards, each with its own id. */
export function parseAidenRemoteBotIssueList(value: unknown): AidenRemoteBotIssue[] {
  if (!Array.isArray(value)) throw new Error("Bot issues must be an array.");
  if (value.length > AIDEN_REMOTE_BOT_ISSUE_MAX) {
    throw new Error(`Bot issues must contain at most ${AIDEN_REMOTE_BOT_ISSUE_MAX} items.`);
  }
  const issues = value.map(parseAidenRemoteBotIssue);
  if (new Set(issues.map((issue) => issue.id)).size !== issues.length) {
    throw new Error("Bot issue ids must be unique.");
  }
  return issues;
}

export function parseAidenRemoteBotIssueActRequest(value: unknown): AidenRemoteBotIssueActRequest {
  if (!isRecord(value)) throw new Error("Bot issue act request must be an object.");
  assertExactKeys(value, ["action"], "Bot issue act request");
  return { action: parseAidenRemoteBotIssueAction(value.action) };
}

export function parseAidenRemoteBotIssueActReceipt(value: unknown): AidenRemoteBotIssueActReceipt {
  if (!isRecord(value)) throw new Error("Bot issue act receipt must be an object.");
  assertExactKeys(value, ["result"], "Bot issue act receipt");
  return {
    result: enumMember(value.result, ["done", "not_open"] as const, "Bot issue act result"),
  };
}

export function parseAidenRemoteBotMessageReceipt(value: unknown): AidenRemoteBotMessageReceipt {
  if (!isRecord(value)) throw new Error("Bot message receipt must be an object.");
  assertExactKeys(
    value,
    ["submissionId", "deduped", "state", "interrupted", "blocked"],
    "Bot message receipt",
  );
  return {
    submissionId: boundedText(value.submissionId, "Bot message submissionId", 64),
    deduped: requiredBooleanValue(value.deduped, "Bot message deduped"),
    ...parseBotSessionStateView(value, "Bot message receipt"),
  };
}

export function parseAidenRemoteBotRoutineSchedule(value: unknown): AidenRemoteBotRoutineSchedule {
  return parseBotRoutineSchedule(value);
}

export function parseAidenRemoteBotRoutine(value: unknown): AidenRemoteBotRoutine {
  if (!isRecord(value)) throw new Error("Bot routine must be an object.");
  assertExactKeys(
    value,
    [
      "id",
      "botId",
      "name",
      "message",
      "schedule",
      "timezone",
      "label",
      "enabled",
      "nextRunAt",
      "lastRunAt",
      "lastResult",
      "lastError",
      "updatedAt",
      "revision",
    ],
    "Bot routine",
  );
  if (!hasOwn(value, "schedule")) throw new Error("Bot routine schedule is required.");
  const id = boundedText(value.id, "Bot routine id", 160);
  if (!/^[A-Za-z0-9._:-]+$/u.test(id)) throw new Error("Bot routine id is invalid.");
  return {
    id,
    botId: boundedBotId(value.botId, "Bot routine botId"),
    name: boundedText(value.name, "Bot routine name", 120),
    message: boundedText(value.message, "Bot routine message", 32_768, true),
    schedule: value.schedule === null ? null : parseBotRoutineSchedule(value.schedule),
    timezone: routineTimezone(value.timezone, "Bot routine timezone"),
    label: boundedText(value.label, "Bot routine label", 200),
    enabled: requiredBooleanValue(value.enabled, "Bot routine enabled"),
    ...(hasOwn(value, "nextRunAt")
      ? { nextRunAt: dateTimeValue(value.nextRunAt, "Bot routine nextRunAt") }
      : {}),
    ...(hasOwn(value, "lastRunAt")
      ? { lastRunAt: dateTimeValue(value.lastRunAt, "Bot routine lastRunAt") }
      : {}),
    ...(hasOwn(value, "lastResult")
      ? {
          lastResult: enumMember(
            value.lastResult,
            AIDEN_REMOTE_BOT_ROUTINE_RESULTS,
            "Bot routine lastResult",
          ),
        }
      : {}),
    ...(hasOwn(value, "lastError")
      ? { lastError: boundedText(value.lastError, "Bot routine lastError", 500) }
      : {}),
    updatedAt: dateTimeValue(value.updatedAt, "Bot routine updatedAt"),
    revision: boundedRevision(value.revision, "Bot routine revision"),
  };
}

export function parseAidenRemoteBotRoutineList(value: unknown): AidenRemoteBotRoutineList {
  if (!isRecord(value)) throw new Error("Bot routine list must be an object.");
  assertExactKeys(value, ["routines"], "Bot routine list");
  if (!Array.isArray(value.routines) || value.routines.length > AIDEN_REMOTE_BOT_ROUTINES_MAX) {
    throw new Error(
      `Bot routine list must contain at most ${AIDEN_REMOTE_BOT_ROUTINES_MAX} routines.`,
    );
  }
  const routines = value.routines.map(parseAidenRemoteBotRoutine);
  if (new Set(routines.map((routine) => routine.id)).size !== routines.length) {
    throw new Error("Bot routine ids must be unique.");
  }
  return { routines };
}

export function parseAidenRemoteBotRoutineCreateRequest(
  value: unknown,
): AidenRemoteBotRoutineCreateRequest {
  if (!isRecord(value)) throw new Error("Bot routine create request must be an object.");
  assertExactKeys(value, ["name", "schedule", "message", "timezone"], "Bot routine create request");
  const message = boundedText(value.message, "Bot routine message", 32_768);
  const name = boundedText(value.name, "Bot routine name", 120);
  if (!name.trim() || !message.trim())
    throw new Error("Bot routine name and message must not be blank.");
  return {
    name,
    schedule: parseBotRoutineSchedule(value.schedule),
    message,
    ...(hasOwn(value, "timezone")
      ? { timezone: routineTimezone(value.timezone, "Bot routine timezone") }
      : {}),
  };
}

export function parseAidenRemoteBotRoutineUpdateRequest(
  value: unknown,
): AidenRemoteBotRoutineUpdateRequest {
  if (!isRecord(value)) throw new Error("Bot routine update request must be an object.");
  assertExactKeys(
    value,
    ["name", "schedule", "message", "timezone", "enabled"],
    "Bot routine update request",
  );
  if (Object.keys(value).length === 0)
    throw new Error("Bot routine update must change at least one field.");
  const name = hasOwn(value, "name") ? boundedText(value.name, "Bot routine name", 120) : undefined;
  const message = hasOwn(value, "message")
    ? boundedText(value.message, "Bot routine message", 32_768)
    : undefined;
  if ((name !== undefined && !name.trim()) || (message !== undefined && !message.trim())) {
    throw new Error("Bot routine name and message must not be blank.");
  }
  return {
    ...(name !== undefined ? { name } : {}),
    ...(hasOwn(value, "schedule") ? { schedule: parseBotRoutineSchedule(value.schedule) } : {}),
    ...(message !== undefined ? { message } : {}),
    ...(hasOwn(value, "timezone")
      ? { timezone: routineTimezone(value.timezone, "Bot routine timezone") }
      : {}),
    ...(hasOwn(value, "enabled")
      ? { enabled: requiredBooleanValue(value.enabled, "Bot routine enabled") }
      : {}),
  };
}

export function parseAidenRemoteBotConnectionRequest(
  value: unknown,
): AidenRemoteBotConnectionRequest {
  if (!isRecord(value)) throw new Error("Bot connection request must be an object.");
  assertExactKeys(value, ["pluginId"], "Bot connection request");
  return { pluginId: boundedPluginId(value.pluginId, "Bot connection pluginId") };
}

export function parseAidenRemoteBotConnectionRequestReceipt(
  value: unknown,
): AidenRemoteBotConnectionRequestReceipt {
  if (!isRecord(value)) throw new Error("Bot connection receipt must be an object.");
  assertExactKeys(value, ["pluginId", "name", "status"], "Bot connection receipt");
  if (value.status !== "sent") throw new Error("Bot connection receipt status must be sent.");
  return {
    pluginId: boundedPluginId(value.pluginId, "Bot connection receipt pluginId"),
    name: boundedText(value.name, "Bot connection receipt name", 120),
    status: "sent",
  };
}

function parseBotConnectionChip(value: unknown): AidenRemoteBotConnectionChip {
  if (!isRecord(value)) throw new Error("Bot connection chip must be an object.");
  assertExactKeys(value, ["pluginId", "name", "iconId"], "Bot connection chip");
  return {
    pluginId: boundedPluginId(value.pluginId, "Bot connection chip pluginId"),
    name: boundedText(value.name, "Bot connection chip name", 120),
    iconId: boundedPluginId(value.iconId, "Bot connection chip iconId"),
  };
}

export function parseAidenRemoteBotPresetList(value: unknown): AidenRemoteBotPresetList {
  if (!isRecord(value)) throw new Error("Bot preset list must be an object.");
  assertExactKeys(value, ["presets"], "Bot preset list");
  if (!Array.isArray(value.presets) || value.presets.length > AIDEN_REMOTE_BOT_PRESETS_MAX) {
    throw new Error(
      `Bot preset list must contain at most ${AIDEN_REMOTE_BOT_PRESETS_MAX} presets.`,
    );
  }
  const presets = value.presets.map((preset): AidenRemoteBotPreset => {
    if (!isRecord(preset)) throw new Error("Bot preset must be an object.");
    assertExactKeys(
      preset,
      ["id", "name", "subtitle", "avatar", "suggestedConnections", "suggestedRoutine"],
      "Bot preset",
    );
    const avatar = parseBotSemanticAvatar(preset.avatar, true);
    if (!Array.isArray(preset.suggestedConnections) || preset.suggestedConnections.length > 8) {
      throw new Error("Bot preset suggestedConnections must contain at most 8 items.");
    }
    let suggestedRoutine: AidenRemoteBotPreset["suggestedRoutine"];
    if (hasOwn(preset, "suggestedRoutine")) {
      const routine = preset.suggestedRoutine;
      if (!isRecord(routine)) throw new Error("Bot preset routine must be an object.");
      assertExactKeys(routine, ["name", "label"], "Bot preset routine");
      suggestedRoutine = {
        name: boundedText(routine.name, "Bot preset routine name", 120),
        label: boundedText(routine.label, "Bot preset routine label", 200),
      };
    }
    return {
      id: boundedPluginId(preset.id, "Bot preset id"),
      name: boundedText(preset.name, "Bot preset name", 80),
      subtitle: boundedText(preset.subtitle, "Bot preset subtitle", 280),
      avatar,
      suggestedConnections: preset.suggestedConnections.map(parseBotConnectionChip),
      ...(suggestedRoutine ? { suggestedRoutine } : {}),
    };
  });
  if (new Set(presets.map((preset) => preset.id)).size !== presets.length) {
    throw new Error("Bot preset ids must be unique.");
  }
  return { presets };
}

export function parseAidenRemoteBotPresetCreateRequest(
  value: unknown,
): AidenRemoteBotPresetCreateRequest {
  if (!isRecord(value)) throw new Error("Bot preset create request must be an object.");
  assertExactKeys(value, ["presetId"], "Bot preset create request");
  return { presetId: boundedPluginId(value.presetId, "Bot preset id") };
}

export function parseAidenRemoteBotPresetCreateResult(
  value: unknown,
): AidenRemoteBotPresetCreateResult {
  if (!isRecord(value)) throw new Error("Bot preset create result must be an object.");
  assertExactKeys(value, ["created", "bot"], "Bot preset create result");
  return {
    created: requiredBooleanValue(value.created, "Bot preset create result created"),
    bot: parseAidenRemoteBotSummary(value.bot),
  };
}

/** Revision 71: one Bot's recency, read from the host's live Bot summary. */
export interface AidenRemoteBotRecency {
  /** Epoch milliseconds of the Bot's newest activity. */
  lastActiveAt?: number;
  lastTurnEnd?: AidenRemoteBotLastTurnEnd;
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

export const AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS = 500;

export function parseAidenRemoteBotSpendingList(value: unknown): AidenRemoteBotSpendingList {
  if (!isRecord(value)) throw new Error("Bot spending list must be an object.");
  assertExactKeys(value, ["periodStart", "bots"], "Bot spending list");
  if (!Array.isArray(value.bots) || value.bots.length > AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS) {
    throw new Error(`Bot spending list holds at most ${AIDEN_REMOTE_BOT_SPENDING_MAX_ROWS} Bots.`);
  }
  const seen = new Set<string>();
  const bots = value.bots.map((row): AidenRemoteBotSpendRow => {
    if (!isRecord(row)) throw new Error("Bot spending row must be an object.");
    assertExactKeys(
      row,
      ["botId", "spentUsd", "periodStart", "periodEnd", "limitUsd"],
      "Bot spending row",
    );
    const botId = boundedBotId(row.botId, "Bot spending botId");
    if (seen.has(botId)) throw new Error("Bot spending list names a Bot twice.");
    seen.add(botId);
    const spentUsd = spendAmount(row.spentUsd, "Bot spending spentUsd");
    if (spentUsd === 0) throw new Error("Bot spending list leaves out Bots with no spend.");
    const periodStart = dateTimeValue(row.periodStart, "Bot spending periodStart");
    const periodEnd = dateTimeValue(row.periodEnd, "Bot spending periodEnd");
    if (Date.parse(periodEnd) <= Date.parse(periodStart))
      throw new Error("Bot spending period must end after it starts.");
    if (!hasOwn(row, "limitUsd")) throw new Error("Bot spending limitUsd is required.");
    const limitUsd =
      row.limitUsd === null ? null : spendAmount(row.limitUsd, "Bot spending limitUsd");
    return { botId, spentUsd, periodStart, periodEnd, limitUsd };
  });
  return {
    ...(hasOwn(value, "periodStart")
      ? { periodStart: dateTimeValue(value.periodStart, "Bot spending list periodStart") }
      : {}),
    bots,
  };
}

export type {
  BotConnectorWatchList,
  BotConnectorWatchView,
  BotConnectorWatchSourceList,
  BotConnectorWatchTestResult,
} from "../../../renderer/shared/bot-connector-watches.js";

export type {
  BotOpenWorkSnapshot,
  BotOpenWorkItem,
  BotOpenWorkMutation,
  BotOpenWorkResult,
  BotOpenWorkEvidence,
} from "../../../renderer/shared/bot-open-work.js";

export {
  parseBotOpenWorkSnapshot,
  parseBotOpenWorkResult,
  parseBotOpenWorkMutation,
  parseBotOpenWorkEvidence,
} from "../../../renderer/shared/bot-open-work.js";
