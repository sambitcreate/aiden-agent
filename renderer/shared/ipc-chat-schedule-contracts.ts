// Electron-free renderer-safe wire contracts for chats, model metadata,
// scheduled tasks, streaming generation parameters, and tool approvals.

import type { AgentNoticeV1 } from "./agent-notices.js";
import type { ChatUiVisualV1 } from "./aiden-ui/types.js";
import type { AppControlPanel } from "./app-controls.js";
import type { AppProposalRef } from "./app-proposals.js";
import type { InlineVisualsMode } from "./appearance.js";
import type { AssistantTurnStatsV1 } from "./assistant-turn-stats.js";
import type { GrabbedElementContextV1 } from "./browser-element-grab.js";
import type {
  ChatHtmlArtifactV1,
  ChatImagePlacementV1,
  HtmlArtifactPlacementV1,
} from "./chat-artifacts.js";
import type { ChatForkLineageV1 } from "./chat-copy-contract.js";
import type { ChatInputSourceV1 } from "./chat-input-source.js";
import type { ChatStartedByV1 } from "./chat-started-by.js";
import type { ChatOwnerV1 } from "./chat-visibility.js";
import type { CustomModelOptions } from "./custom-model-options.js";
import type { DesignViewState } from "./design-canvas/canvas-summary.js";
import type { GenerationThinkingLevel } from "./generation-thinking.js";
import type { GenerationTimeline } from "./generation-timeline.js";
import type { ProviderModelType } from "./ipc-provider-contracts.js";
import type { ProviderFailureV1 } from "./provider-failure.js";
import type { ScheduledTaskTrigger } from "./scheduled-task-trigger.js";
import type { SkillProvenanceV1 } from "./slash-commands.js";
import type { SubagentMessageReferenceV1 } from "./subagent-runs.js";
import type { VisualSnapshotRefV1 } from "./visual-snapshots.js";
import type { TurnCheckpointSummaryV1 } from "./turn-checkpoints.js";

export type ChatRole = "user" | "assistant" | "system";

export type AttachmentKind = "image" | "text" | "document";

/**
 * A durable file attached to a chat message. Text files carry inlined `text`.
 * An image or PDF document carries base64 `data`, a `sha256` naming its file
 * in the chat blob store, or both: chat files on disk keep only the hash, and
 * the chat store fills `data` back in for main-process readers.
 */
export interface Attachment {
  id: string;
  name: string;
  mimeType: string;
  kind: AttachmentKind;
  size: number;
  /** base64 (no data: prefix) for image and document attachments. */
  data?: string;
  /** SHA-256 (lowercase hex) of a stored image or document's bytes. */
  sha256?: string;
  /** Pixel size of a stored image, so a transcript reserves its box before the bytes load. */
  width?: number;
  height?: number;
  /** Renderer only: private `aiden-attachment:` link to a stored image or document's bytes. */
  url?: string;
  /** UTF-8 contents for text/code attachments (truncated). */
  text?: string;
}

/** The display-only record that a hook stopped this user message. */
export interface HookBlockedPromptV1 {
  reason: string;
}

/** Renderer-safe visible chat message; raw Pi protocol payloads (`pi`) stay in main. */
export interface ChatMessage {
  id: string;
  role: ChatRole;
  content: string;
  createdAt: number;
  /** Model that produced an assistant message. */
  model?: string;
  /** Deliberately exposed provider reasoning retained on an assistant message. */
  reasoning?: string;
  /** Closed, renderer-safe terminal provider outcome. */
  providerFailure?: ProviderFailureV1;
  /** Files presented with this user or assistant message. */
  attachments?: Attachment[];
  /** Interactive HTML artifacts; bytes remain in the generative-ui store. */
  appPanels?: AppControlPanel[];
  /** Host-owned 1-click proposal cards (MCP, Providers, Workspaces, Bots, etc.). */
  appProposals?: AppProposalRef[];
  htmlArtifacts?: ChatHtmlArtifactV1[];
  /** Producing tool call per HTML artifact, so it renders at that point in the reply. */
  htmlArtifactPlacements?: HtmlArtifactPlacementV1[];
  /** Producing call (generate_image, display_image or share_image) per image attachment. */
  imagePlacements?: ChatImagePlacementV1[];
  /** Native (render_ui) visuals, drawn from Aiden's component catalog. */
  uiVisuals?: ChatUiVisualV1[];
  /** Snapshot image (a reserved attachment) per visual, for clients that cannot draw it. */
  visualSnapshots?: VisualSnapshotRefV1[];
  /** Browser elements grabbed from Aiden Browser for this user message; linked thumbnails live in `attachments`. */
  grabbedElements?: GrabbedElementContextV1[];
  /** Safe display-only provenance for an explicitly invoked skill. */
  skill?: SkillProvenanceV1;
  /** A user-role follow-up notice (job ended, pull request news, check result), drawn as a card. */
  notice?: AgentNoticeV1;
  /** User messages Aiden Live sent for the person ("By voice"); display-only. */
  inputSource?: ChatInputSourceV1;
  /** Sent by the chat that started this one (desktop label "From “<lead>”"). */
  fromLeadChat?: true;
  /** Set when a UserPromptSubmit hook blocked this user message; it never reaches a model. */
  hookBlocked?: HookBlockedPromptV1;
  /** Renderer-safe tool milestones associated with this assistant response. */
  timeline?: GenerationTimeline;
  /** Content-free turn duration and provider-reported token totals for the footer. */
  turnStats?: AssistantTurnStatsV1;
  /** Per-turn Git checkpoint refs and bounded diff summary for diff/rollback UI. */
  turnCheckpoint?: TurnCheckpointSummaryV1;
  /** Bounded references to separately persisted renderer-safe child run records. */
  subagents?: SubagentMessageReferenceV1;
}

/** models.dev list price in USD per 1M tokens; only finite, non-negative fields are kept. */
export interface ModelCost {
  input?: number;
  output?: number;
  cacheRead?: number;
  cacheWrite?: number;
}

export type ModelMetadataSource = "local" | "provider" | "models-dev" | "fallback";

/** Normalized model metadata after applying local and bundled-source precedence. */
export interface ModelInfo {
  detectedCapabilities?: CustomModelOptions;
  maxImages?: number;
  video?: boolean;
  id: string;
  name?: string;
  /** Accepts image input (vision). */
  vision?: boolean;
  /** Supports tool/function calling. */
  toolCall?: boolean;
  /** Exposes reasoning / thinking. */
  reasoning?: boolean;
  /** Open-weight / open-source model. */
  openWeights?: boolean;
  /** Normalized capability classification; every value except `llm` is non-chat. */
  modelType?: ProviderModelType;
  parameterCount?: string;
  format?: string;
  contextLength?: number;
  outputLimit?: number;
  inputModalities?: string[];
  /** Training knowledge cutoff (e.g. "2025-05"). */
  knowledge?: string;
  releaseDate?: string;
  /** models.dev list price in USD per 1M tokens. Display-only; never affects limits or routing. */
  cost?: ModelCost;
  /** models.dev canonical model id for the matched row. Display-only. */
  canonicalModelId?: string;
  metadataSource: ModelMetadataSource;
  /** True when any trusted metadata source identified the model. */
  matched: boolean;
}

/** Renderer-safe chat metadata; list-projection `preview` stays in main. */
export interface ChatMeta {
  id: string;
  title: string;
  /** Workspace this chat belongs to. */
  workspaceId?: string;
  /** Main-owned reusable bot identity; absent for ordinary and Assistant chats. */
  botId?: string;
  providerId?: string;
  model?: string;
  /**
   * This chat's own reasoning effort for its model, set by an Agent Slider
   * stop. Absent: the per-model saved level applies. Cleared when the model
   * changes without a level. Never sent to Aiden Remote.
   */
  thinkingLevel?: GenerationThinkingLevel;
  /**
   * createdAt of the newest persisted assistant message with visible output.
   * Drives honest unread markers; absent on legacy rows until their next write.
   */
  lastAssistantAt?: number;
  lastAssistantSequence?: number;
  lastAssistantMessageId?: string;
  /**
   * The message at `lastAssistantAt` ended its turn in failure, so an unread
   * row says Failed instead of showing a new-reply dot. Absent when false.
   */
  lastAssistantFailed?: boolean;
  /** Main-owned provenance for chats created by Fork; absent for ordinary chats and copies. */
  forkedFrom?: ChatForkLineageV1;
  /** Main-owned: the chat that started this one through `child_chats`; absent otherwise. */
  startedBy?: ChatStartedByV1;
  /** Main-owned feature owner; owned chats never appear in chat listings or Remote. */
  owner?: ChatOwnerV1;
  /** Temporary floating chat hidden from sidebar, Inbox, Memory, and Remote until saved or attached. */
  ephemeral?: true;
  /** This chat opens in design mode (narrow chat beside the canvas); absent when off. */
  designMode?: true;
  createdAt: number;
  updatedAt: number;
}

/** Shared chat body fields parameterized by message type; main and renderer extend separately. */
export interface ChatCore<TMessage = ChatMessage> extends ChatMeta {
  /**
   * The user granted Computer Use for this chat ("Allow for this chat" on the
   * access card). The global Computer Use beta setting remains authoritative.
   */
  computerUseAllowed?: boolean;
  /**
   * Set while a Computer Use access request waits on missing macOS
   * permissions, so the chat can offer Continue after the user restarts Aiden.
   */
  computerUsePendingContinue?: boolean;
  messages: TMessage[];
}

/** Renderer-projected chat; omits main-only `firstMessageCommit` and adds image recovery flags. */
export interface Chat extends ChatCore<ChatMessage> {
  /**
   * Main-owned optimistic-concurrency token updated on each durable chat write.
   * Used by renderer delta settlement to detect cache divergence.
   */
  summaryRevision?: string;
  /** Main-owned crash stage exists and must be recovered before another chat mutation. */
  imageArtifactRecoveryPending?: boolean;
  /** Main-owned image staging could not be opened or quarantined automatically. */
  imageArtifactRecoveryUnavailable?: boolean;
  /** True when older messages exist before `messages[0]` in the local store. */
  windowHasOlder?: boolean;
  /** True when newer messages exist after the last message in `messages` (user is viewing history). */
  windowHasNewer?: boolean;
  /** Total persisted message count for this chat when hydrated via a windowed read. */
  totalMessageCount?: number;
  /** Zero-based index of `messages[0]` in the full persisted transcript when windowed. */
  windowStartIndex?: number;
  /** Main-process revision token for the chat window read. */
  windowRevision?: string;
  /** False when a cursor-based `chats:getWindow` request referenced an unknown message ID. */
  windowCursorFound?: boolean;
}

/** Cursor request for `chats:getWindow`. */
export interface ChatWindowRequest {
  /** Return up to `limit` messages strictly older than this message ID. */
  before?: string;
  /** Return up to `limit` messages strictly newer than this message ID. */
  after?: string;
  /** Return a window centered around this message ID (e.g., for search jumps). */
  around?: string;
  /** Jump directly to the oldest or newest edge when no cursor ID is provided. */
  edge?: "oldest" | "newest";
  /** Maximum number of messages to return (defaults to 50). */
  limit?: number;
}

/** One in-chat search hit returned by `chats:search`. */
export interface ChatSearchMatch {
  messageId: string;
  messageIndex: number;
  matchIndexInMessage: number;
}

/** Main-process full-transcript search result returned by `chats:search`. */
export interface ChatSearchResponse {
  totalMatches: number;
  truncated: boolean;
  matches: ChatSearchMatch[];
}

/**
 * Constant-size terminal delta payload emitted on `chat:done` / `chat:error`
 * so the renderer merges only the newly persisted assistant message instead of
 * cloning and transferring the full conversation history over IPC.
 */
export interface ChatTurnSettlement {
  chatId: string;
  /** Projected assistant message persisted for this turn, if any. */
  message?: ChatMessage;
  /** Updated chat metadata (timestamps, model/provider, lastAssistant*, etc.). */
  meta: ChatMeta;
  /** New optimistic-concurrency revision after persisting this turn. */
  summaryRevision?: string;
  /** Revision prior to this turn's write, used to detect renderer cache drift. */
  previousSummaryRevision?: string;
  /** Total persisted message count in the chat after this turn. */
  messageCount: number;
}

export type ScheduledTaskMode = "llm" | "script";
export type ScheduledTaskPermission = "read-only" | "full";
export type ScheduledTaskExecutionProfile = "assistant";
export type ScheduledRunResult = "success" | "error" | "silent" | "blocked" | "skipped";

/** Renderer-safe scheduled task wire projection; Bot routine and fingerprint state stay in main. */
export interface ScheduledTask {
  id: string;
  name: string;
  enabled: boolean;
  mode: ScheduledTaskMode;
  cron: string;
  timezone: string;
  nextRunAt?: number;
  lastRunAt?: number;
  workspaceId?: string;
  providerId?: string;
  model?: string;
  prompt?: string;
  script?: string;
  permission: ScheduledTaskPermission;
  /** Exact configured MCP servers approved for unattended use. */
  mcpServerIds?: string[];
  /** Main-owned runtime profile, exposed read-only for truthful capability display. */
  executionProfile?: ScheduledTaskExecutionProfile;
  /** Explicit Web Search authority; omitted legacy values are closed. */
  webSearchEnabled?: boolean;
  chatId?: string;
  /** Main-owned, read-only: the chat this task was made in, where its runs post. */
  originChatId?: string;
  /** What starts the task instead of its schedule; `cron` is empty when set. */
  trigger?: ScheduledTaskTrigger;
  /** Optional one-shot execution timestamp (epoch ms, up to 1 year ahead); `cron` is empty when set. */
  runAt?: number;
  /** Optional auto-stop timestamp (epoch ms) after which the task stops for good. */
  expiresAt?: number;
  /** Main-owned timestamp when a one-shot, expiring, or `{ done: true }` codemode task completed. */
  completedAt?: number;
  /** Optional zero-token JS codemode pre-check gate that runs before invoking the LLM on cron runs. */
  precheck?: import("./scheduled-task-trigger.js").ScheduledTaskCodemodePrecheck;
  notify: boolean;
  lastResult?: ScheduledRunResult;
  lastError?: string;
  createdAt: number;
  updatedAt: number;
}

/** Renderer-safe scheduled run wire projection; Bot routine timing, skip reasons, and fingerprints stay in main. */
export interface ScheduledRun {
  id: string;
  taskId: string;
  startedAt: number;
  finishedAt: number;
  result: ScheduledRunResult;
  output: string;
  error?: string;
  chatId?: string;
}

/** Renderer-safe scheduled task mutation input; main-owned bindings and Bot fields are excluded. */
export interface ScheduledTaskInput {
  id?: string;
  name: string;
  enabled?: boolean;
  mode: ScheduledTaskMode;
  cron: string;
  timezone?: string;
  workspaceId?: string;
  providerId?: string;
  model?: string;
  prompt?: string;
  script?: string;
  /** Short-lived main-owned foreground script review receipt. */
  scriptSelection?: string;
  permission?: ScheduledTaskPermission;
  /** Exact configured MCP servers this task may invoke unattended. */
  mcpServerIds?: string[];
  /** Explicit Web Search authority. New tasks default to false. */
  webSearchEnabled?: boolean;
  /** What starts the task instead of `cron`; `null` turns a trigger task back into a scheduled one. */
  trigger?: ScheduledTaskTrigger | null;
  /** Optional one-shot execution timestamp (epoch ms); `null` clears it. */
  runAt?: number | null;
  /** Optional auto-stop timestamp (epoch ms); `null` clears it. */
  expiresAt?: number | null;
  /** Optional zero-token JS codemode pre-check gate; `null` clears it. */
  precheck?: import("./scheduled-task-trigger.js").ScheduledTaskCodemodePrecheck | null;
  notify?: boolean;
}

export interface ScheduledTaskQuietHours {
  enabled: boolean;
  /** Local wall-clock HH:MM (24-hour), e.g. "22:00". */
  start: string;
  /** Local wall-clock HH:MM (24-hour), e.g. "07:00". */
  end: string;
}

export interface ScheduledTaskSettings {
  enabled: boolean;
  defaultMode: ScheduledTaskMode;
  defaultPermission: ScheduledTaskPermission;
  defaultMcpEnabled: boolean;
  defaultNotify: boolean;
  defaultTimezone: string;
  /** "Let chats check back later": a workspace chat's agent may set check-backs. */
  chatCheckBacks: boolean;
  /**
   * Keep this computer awake while Aiden works (on by default). Not part of the
   * phone's scheduled-settings view; phones read and set it only through
   * `/server/keep-awake` (Aiden Remote contract revision 71).
   */
  keepAwakeWhileWorking: boolean;
  keepAwakeForBotRoutines?: boolean;
  /** Optional quiet hours for scheduled task OS notifications (defers to a morning digest). */
  quietHours?: ScheduledTaskQuietHours;
  /** Optional daily cap on unprompted scheduled task OS notifications (0 disables cap; default 20). */
  dailyNotificationLimit?: number;
}

/** Shared generation-start parameters; main adds `messages` and unattended Assistant modes. */
export interface ChatStartParamsBase<TMode extends string = "assistant"> {
  chatId: string;
  workspaceId?: string;
  providerId: string;
  model: string;
  /** Renderers may only request the attended Aiden mode. */
  mode?: TMode;
  /** Small main-validated enum; provider/model support is enforced at runtime. */
  thinkingLevel?: GenerationThinkingLevel;
  /** Host-owned /visualize instruction for this attended turn. */
  visualize?: boolean;
  /** Settings → Appearance → Inline visuals; automatic when absent. */
  inlineVisuals?: InlineVisualsMode;
  /**
   * A desktop design-mode message: the frames the person had selected and the
   * canvas region's size on their screen. Absent from phones and other turns.
   */
  designView?: DesignViewState;
}

export type ChatStartParams = ChatStartParamsBase<"assistant">;

/** A pending request for the user to approve a mutating tool call ("ask" mode). */
export interface ApprovalRequest {
  streamId: string;
  approvalId: string;
  toolName: string;
  /** Human-readable summary of what Pi wants to do, e.g. "Run: npm test". */
  summary: string;
}

export type ApprovalDecision = "allow" | "deny";
