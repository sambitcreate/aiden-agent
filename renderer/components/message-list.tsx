// Renders the transcript: persisted messages + the in-progress streaming reply.

import * as React from "react";
import { Button, Callout, Text } from "./ui-core";
import { useScrollAreaContentGrowth } from "./ui-scroll-area";
import { cn } from "../lib/ui-utils";
import { AidenActivityMark } from "./aiden-activity-mark";
import { ActivityFeed } from "./activity-feed";
import { useOptionalEnvironmentActions } from "./environment-panel";
import { useAppearancePreference } from "../lib/use-appearance-preference";
import { latestWorkDetailsStart } from "../lib/work-details";
import type { WorkDetailsMode } from "../shared/appearance";
import { EventPresence } from "./event-presence";
import { SafeMessageBubble } from "./message-bubble";
const LazySelectionQuoteToolbar = React.lazy(() =>
  import("./selection-quote-toolbar").then((m) => ({ default: m.SelectionQuoteToolbar })),
);
import {
  TEXT_QUOTE_UNAVAILABLE,
  textQuoteDelivery,
  type TextQuoteInput,
  type TextQuoteSource,
} from "../lib/text-quote-delivery";
import { subscribeDocumentSelectionChange } from "../lib/selection-change-hub";
import { toast } from "./ui-toast";
import { DraftWorktreeSendStatus } from "./draft-worktree-send-view";
import type { ActiveWorktreeSend } from "../lib/draft-worktree-send";
import { AgentNoticeCard } from "./agent-notice-card";
import type { ReadAloudActionProps } from "./read-aloud-button";
import {
  DelegatedForkContextMenu,
  ForkDisabledReasonContext,
  type DelegatedForkMenuHandle,
  type MessageForkAction,
} from "./fork-message-button";
import { CHAT_TRANSCRIPT_FLUSH_EVENT } from "./use-chat-find";
import { openContextMenuFromKeyboard } from "../lib/keyboard-context-menu";
import { MessageActions } from "./message-actions";
import type { ChatForkPosition } from "../shared/chat-copy-contract";
import { forkSummaryRows } from "../lib/chat-copy-view";
import {
  MessageAttachmentPreviewProvider,
  MessageAttachments,
  type MessageImageActions,
} from "./message-attachments";
import { ReasoningBlock } from "./reasoning-block";
import { SubagentChips } from "./subagent-chips";
import { TurnFooter } from "./turn-footer";
import { turnFooterItems } from "../shared/assistant-turn-stats";
import {
  activityTimelineFragment,
  assistantPresentationRows,
  isExtractionStep,
  isRecordingStep,
  isQuestionnaireStep,
  liveAssistantPresentationRows,
} from "../lib/assistant-message-presentation";
import { AskUserQuestionRecap } from "./ask-user-question-recap";
import { WebExtractRecap } from "./web-extract-recap";
import { BrowserRecordingCard } from "./browser-recording-card";
import { reasoningActivityLabel } from "../lib/agent-steps";
import type { Attachment, ChatMessage } from "../lib/types";
import type { GrabbedElementContextV1 } from "../shared/browser-element-grab";
import type {
  ChatArtifactV1,
  ChatHtmlArtifactV1,
  HtmlArtifactLayout,
} from "../shared/chat-artifacts";
import { isChatHtmlArtifact, isChatImageArtifact } from "../shared/chat-artifacts";
import { attachmentsShownWithVisuals } from "../shared/visual-snapshots";
import type { GuestPromptHandler } from "../lib/html-artifact-preview-cache";
import { McpAppSlot, McpAppsTranscriptProvider } from "./mcp-app-slot";
import type { HtmlArtifactFrame } from "./html-artifact-frame";
import type { AidenUiBlock } from "./aiden-ui/aiden-ui-block";
import { useKeepVisualActions, useSendToCanvasActions } from "../lib/visual-menu-actions";
import { AIDEN_UI_LIMITS, type ChatUiVisualV1 } from "../shared/aiden-ui/types";
import { isWireSafeKey } from "../shared/aiden-ui/visual";
import {
  reuseUnchangedUiLists,
  uiVisualsByMessage,
  uiVisualSlots,
  type UiDrafts,
} from "../lib/ui-visual-transcript";
import { chatsApi, type ApprovalPrompt } from "../lib/ipc";
import { ImageScanPlaceholder, useImageGenerationSlots } from "./image-generation-placeholder";
import { imageGenerationRowSlots, type ImageGenerationSlot } from "../lib/image-generation-slots";
import { withInferredImagePlacements } from "../shared/image-placements";
import {
  activityPresentationDelay,
  livePresentationActivityVisibility,
  resolveAgentActivity,
  resolveVisibleAgentActivity,
  type AgentActivity,
  type ToolActivity,
} from "../lib/agent-activity";
import {
  captureSubagentChipFocus,
  resolveSubagentChipFocusHandoff,
  retainSubagentChipFocusAfterPointerDown,
  SUBAGENT_CHIP_FOCUS_SELECTOR,
  type SubagentChipFocusCapture,
} from "../lib/subagent-panel-state";
import {
  hasActiveThinkingStep,
  hasActiveToolStep,
  isToolStep,
  latestActiveAgentStep,
  type AgentStep,
  type GenerationTimeline,
} from "../shared/generation-timeline";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";
import { mergeSubagentSnapshots } from "../lib/subagent-view-state";
import {
  withSubagentApprovalWaitSnapshots,
  type SubagentHelperPeer,
} from "../lib/subagent-helper-chat-state";
import { RENDER_ARTIFACT_TOOL_NAME, RENDER_UI_TOOL_NAME } from "../shared/generative-ui";
import { useUsageLimitNow } from "../lib/use-usage-limit-wait";
import type { UsageLimitWaitView } from "../shared/usage-limits";
import {
  useLiveTurnListLayout,
  useLiveTurnSnapshot,
  type LiveTurnStore,
} from "../lib/live-turn-store";
import {
  PROVIDER_FAILURE_ACTION_LABELS,
  providerFailureAction,
  providerFailurePresentation,
  type ProviderFailureAction,
  type ProviderFailureV1,
} from "../shared/provider-failure";
import {
  htmlArtifactSlots,
  reuseUnchangedArtifactLists,
  type PlacedVisualDraft,
  type VisualDrafts,
  htmlArtifactTranscriptPlan,
} from "../lib/html-artifact-transcript";
import { pauseWhenUnseen } from "../lib/offscreen-pause";

const EMPTY_CHAT_ARTIFACTS: readonly ChatArtifactV1[] = [];
const EMPTY_LIVE_SUBAGENTS: readonly SubagentRunSnapshot[] = [];

export interface LiveTurnMessageListContext {
  workspaceId?: string;
  detachedContent?: string | null;
  detachedReasoning?: string | null;
  detachedArtifacts?: readonly ChatArtifactV1[];
  detachedUiVisuals?: readonly ChatUiVisualV1[];
  detachedTimeline?: GenerationTimeline | null;
  detachedSubagents?: readonly SubagentRunSnapshot[];
  detachedStreamComplete?: boolean;
  detachedDraining?: boolean;
  detachedActive?: boolean;
  approvals?: readonly ApprovalPrompt[];
  chatSubagentViews?: readonly SubagentHelperPeer[] | null;
  chatSubagentEscalations?: ReadonlyArray<{ readonly runId: string; readonly activity: string }>;
  pendingApproval?: boolean;
  usageLimitWait?: UsageLimitWaitView | null;
}

interface LiveSubagentRenderConfig {
  chatId: string;
  subagentsEnabled: boolean;
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  workspaceId?: string;
  detachedSubagents?: readonly SubagentRunSnapshot[];
  approvals?: readonly ApprovalPrompt[];
  chatSubagentViews?: readonly SubagentHelperPeer[] | null;
  chatSubagentEscalations?: ReadonlyArray<{ readonly runId: string; readonly activity: string }>;
}

interface MessageListProps {
  chatId: string;
  /** For a chat another chat started: the label under messages that chat sent ("From “Release prep”"). */
  leadChatLabel?: string;
  messages: ChatMessage[];
  /** Per-pane live stream store (subscribes live rows directly without re-rendering ChatPane/SettledTranscript). */
  liveTurnStore?: LiveTurnStore;
  /** Low-frequency external overlays for liveTurnStore (detached streams, approvals, usage limit). */
  liveTurnContext?: LiveTurnMessageListContext;
  /** Text of the assistant reply currently streaming, or null when idle. */
  streamingText?: string | null;
  replayedTextLength?: number;
  /** Reasoning explicitly emitted by the current supported provider. */
  streamingReasoning?: string | null;
  /** Versioned GUI artifacts emitted by Pi extensions during this response. */
  streamingArtifacts?: readonly ChatArtifactV1[];
  /**
   * Producing toolCallId per live artifact: HTML visuals by mediaId
   * (render_artifact) and images by attachment id (generate_image, display_image, share_image).
   */
  streamingArtifactPlacements?: ReadonlyMap<string, string>;
  /** mediaIds of live visuals the model asked to span the chat pane. */
  streamingWideVisuals?: ReadonlySet<string>;
  /** Native visuals presented so far in the streaming response. */
  streamingUiVisuals?: readonly ChatUiVisualV1[];
  /** Live render_ui drafts by toolCallId for the streaming response. */
  streamingUiDrafts?: UiDrafts;
  /** Live render_artifact drafts by toolCallId for the streaming response. */
  streamingVisualDrafts?: VisualDrafts;
  /** A visual asked to send a follow-up; the chat applies the admission policy. */
  onVisualPrompt?: GuestPromptHandler;
  /** A reply is running: visual follow-ups go to the draft when confirmed. */
  visualFollowUpBusy?: boolean;
  streamComplete?: boolean;
  /** Persisted assistant message that duplicates the completed streaming row during handoff. */
  persistedHandoffMessageId?: string | null;
  onStreamHandoffComplete?: () => void;
  timeline?: GenerationTimeline | null;
  liveSubagents?: readonly SubagentRunSnapshot[];
  /** Live/retained background snapshots overlaid onto persisted message subagent cards. */
  backgroundSubagents?: readonly SubagentRunSnapshot[];
  subagentsEnabled: boolean;
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  /** Current active generation phase, derived from real stream/tool state. */
  agentActivity?: AgentActivity | null;
  /** Retry now while the reply waits for a provider usage limit. */
  onRetryUsageLimit?: () => void;
  error?: string | null;
  /** Message id whose whole response may host the read-aloud action. */
  readAloudMessageId?: string;
  /** The latest failed reply's next steps; older failure cards show none. */
  failureActions?: ProviderFailureActions & { messageId: string };
  /** Offers Resume after the last message; set only while the transcript is idle. */
  interruptedReply?: InterruptedReplyActions;
  readAloud?: ReadAloudActionProps;
  /** Fork the chat at a settled message; absent where forking is unsupported. */
  onFork?: (messageId: string, position: ChatForkPosition) => void;
  /** Shown on the fork actions while the chat is busy. */
  forkDisabledReason?: string | null;
  /** Fork and summarize what followed; offered only where something follows. */
  onForkWithSummary?: (messageId: string, position: ChatForkPosition) => void;
  /** This fork's summary card, placed after the last copied message. */
  forkSummary?: { afterMessageId: string; node: React.ReactNode };
  /** True when older messages exist before `messages[0]` and can be paged in. */
  hasOlder?: boolean;
  /** True when newer messages exist after `messages[last]` (viewing history). */
  hasNewer?: boolean;
  /** Load the previous page of older messages when scrolling near the top. */
  onLoadOlder?: () => void;
  /** Load the next page of newer messages when scrolling near the bottom while viewing history. */
  onLoadNewer?: () => void;
  /** Jump directly to the oldest page when pressing `Home`. */
  onJumpToOldest?: () => void;
  /** Jump directly to the newest page when pressing `End` while viewing history. */
  onJumpToNewest?: () => void;
  /**
   * Save to Downloads and Copy image on settled replies. They read the chat
   * this Mac stores, so a chat stored on a paired host turns them off.
   */
  storedImageActions?: boolean;
  /**
   * False where nothing comes before the first prompt shown, and editing it
   * in a fork is refused (a paired Mac's chat): that prompt offers no fork.
   */
  forkBeforeFirstPrompt?: boolean;
  /**
   * Active first-message worktree creation state for an unsent draft. Rendered
   * inside the same transcript container so promotion to persisted messages
   * avoids unmounting and remounting the transcript and first user bubble.
   */
  draftWorktreeSend?: ActiveWorktreeSend;
  /** Grabbed browser elements captured alongside an active worktree first send. */
  draftWorktreeGrabbedElements?: readonly GrabbedElementContextV1[];
  /** Compact layout for narrow floating surfaces (omits main-window dock gutter). */
  compact?: boolean;
}

interface AssistantResponseProps {
  imageScope?: string;
  workDetails?: WorkDetailsMode;
  retainWorkDetails?: boolean;
  content: string;
  replayedTextLength?: number;
  timeline: GenerationTimeline | null | undefined;
  reasoning?: string | null;
  attachments?: readonly Attachment[];
  subagentChips?: React.ReactNode;
  streaming?: boolean;
  streamComplete?: boolean;
  onStreamHandoffComplete?: () => void;
  /** Live external store binding when this row is the active live/handoff response. */
  liveTurnStore?: LiveTurnStore;
  liveActive?: boolean;
  liveTurnContext?: LiveTurnMessageListContext;
  persistedAttachmentIds?: ReadonlySet<string>;
  handoffMessageAttachments?: readonly Attachment[];
  liveSubagentConfig?: LiveSubagentRenderConfig;
  renderLiveUiVisual?: RenderUiVisual;
  /** Read-aloud action for the latest eligible whole response. */
  readAloud?: ReadAloudActionProps;
  /** Settled turn facts; joins the tail action row, or stands alone without prose. */
  footer?: React.ReactNode;
  fork?: MessageForkAction;
  /** Save and copy actions for images stored in this (settled) response. */
  imageActions?: MessageImageActions;
  /** Image attachment id → the toolCallId of the call that produced it. */
  imagePlacements?: ReadonlyMap<string, string>;
  /** HTML visuals this response owns, placed after their producing tool row. */
  visuals?: readonly ChatHtmlArtifactV1[];
  /** mediaId → render_artifact toolCallId. */
  visualPlacements?: ReadonlyMap<string, string>;
  /** mediaIds of visuals that span the chat pane instead of the reading column. */
  wideVisuals?: ReadonlySet<string>;
  renderVisual?: RenderVisual;
  /** Live drafts by toolCallId; only the streaming response passes these. */
  visualDrafts?: VisualDrafts;
  /** Native (render_ui) visuals this response owns. */
  uiVisuals?: readonly ChatUiVisualV1[];
  /** Live native drafts by toolCallId; only the streaming response passes these. */
  uiDrafts?: UiDrafts;
  renderUiVisual?: RenderUiVisual;
}

type RenderUiVisual = (visual: ChatUiVisualV1, draft: boolean) => React.ReactNode;

const EMPTY_UI_VISUALS: readonly ChatUiVisualV1[] = [];
const EMPTY_UI_DRAFTS: UiDrafts = new Map();

const EMPTY_VISUALS: readonly ChatHtmlArtifactV1[] = [];
const EMPTY_PLACEMENTS: ReadonlyMap<string, string> = new Map();
const EMPTY_WIDE_VISUALS: ReadonlySet<string> = new Set();

/**
 * Whether a reply is running, for visuals' follow-up confirmations. A context
 * rather than a prop, so a turn starting or ending updates the visuals alone
 * instead of re-rendering every memoized transcript row.
 */
export const VisualFollowUpBusyContext = React.createContext(false);

/** The `subagent` tool call that started a reply's subagents; their card stands for it. */
function isSubagentLaunchStep(step: AgentStep): boolean {
  return isToolStep(step) && step.toolName === "subagent";
}

type HtmlArtifactFrameModule = typeof import("./html-artifact-frame");
let htmlArtifactFrameModule: HtmlArtifactFrameModule | null = null;
let htmlArtifactFramePromise: Promise<HtmlArtifactFrameModule> | null = null;

function loadHtmlArtifactFrameModule(): Promise<HtmlArtifactFrameModule> {
  if (htmlArtifactFrameModule) return Promise.resolve(htmlArtifactFrameModule);
  htmlArtifactFramePromise ??= import("./html-artifact-frame").then((module) => {
    htmlArtifactFrameModule = module;
    return module;
  });
  return htmlArtifactFramePromise;
}

export function preloadHtmlArtifactFrames(): Promise<void> {
  return loadHtmlArtifactFrameModule().then(() => undefined);
}

const LazyHtmlArtifactFrame = React.lazy(() =>
  loadHtmlArtifactFrameModule().then((module) => ({ default: module.HtmlArtifactFrame })),
);
const LazyHtmlArtifactDraftFrame = React.lazy(() =>
  loadHtmlArtifactFrameModule().then((module) => ({ default: module.HtmlArtifactDraftFrame })),
);

export function FollowUpAwareHtmlArtifactFrame(
  props: Omit<React.ComponentProps<typeof HtmlArtifactFrame>, "followUpBusy" | "actions">,
) {
  const actions = useSendToCanvasActions(props.chatId, props.artifact.mediaId);
  const followUpBusy = React.useContext(VisualFollowUpBusyContext);
  if (htmlArtifactFrameModule) {
    const LoadedFrame = htmlArtifactFrameModule.HtmlArtifactFrame;
    return <LoadedFrame {...props} actions={actions} followUpBusy={followUpBusy} />;
  }
  return (
    <React.Suspense fallback={null}>
      <LazyHtmlArtifactFrame {...props} actions={actions} followUpBusy={followUpBusy} />
    </React.Suspense>
  );
}

export function FollowUpAwareHtmlArtifactDraftFrame(
  props: React.ComponentProps<typeof LazyHtmlArtifactDraftFrame>,
) {
  if (htmlArtifactFrameModule) {
    const LoadedDraftFrame = htmlArtifactFrameModule.HtmlArtifactDraftFrame;
    return <LoadedDraftFrame {...props} />;
  }
  return (
    <React.Suspense fallback={null}>
      <LazyHtmlArtifactDraftFrame {...props} />
    </React.Suspense>
  );
}

const LazyAppControlsPanel = React.lazy(() =>
  import("./app-controls-panel").then((module) => ({ default: module.AppControlsPanel })),
);
const LazyAppProposalCard = React.lazy(() =>
  import("./app-proposal-card").then((module) => ({ default: module.AppProposalCard })),
);
const LazyAidenUiBlock = React.lazy(() =>
  import("./aiden-ui/aiden-ui-block").then((module) => ({ default: module.AidenUiBlock })),
);

export function FollowUpAwareAidenUiBlock({
  messageId,
  ...props
}: Omit<React.ComponentProps<typeof AidenUiBlock>, "followUpBusy" | "actions"> & {
  /** The settled reply it belongs to; a visual still streaming has none and cannot be kept yet. */
  messageId?: string;
}) {
  const actions = useKeepVisualActions(props.draft ? undefined : messageId, props.visual.id);
  const followUpBusy = React.useContext(VisualFollowUpBusyContext);
  return (
    <React.Suspense fallback={null}>
      <LazyAidenUiBlock {...props} actions={actions} followUpBusy={followUpBusy} />
    </React.Suspense>
  );
}

type RenderVisual = (
  artifact: ChatHtmlArtifactV1,
  placementCallId?: string,
  layout?: HtmlArtifactLayout,
) => React.ReactNode;

let cachedLiveRowsEntry: {
  content: string;
  timeline: GenerationTimeline | null | undefined;
  reasoning: string;
  rows: ReturnType<typeof liveAssistantPresentationRows>;
} | null = null;

function resolveCachedLiveRows(
  content: string,
  timeline: GenerationTimeline | null | undefined,
  reasoning: string,
): ReturnType<typeof liveAssistantPresentationRows> {
  if (
    cachedLiveRowsEntry &&
    cachedLiveRowsEntry.content === content &&
    cachedLiveRowsEntry.timeline === timeline &&
    cachedLiveRowsEntry.reasoning === reasoning
  ) {
    return cachedLiveRowsEntry.rows;
  }
  const rows = liveAssistantPresentationRows(content, timeline, reasoning);
  cachedLiveRowsEntry = { content, timeline, reasoning, rows };
  return rows;
}

function resolveShownLiveSubagents(
  liveSubagents: readonly SubagentRunSnapshot[],
  config: LiveSubagentRenderConfig,
): readonly SubagentRunSnapshot[] {
  const merged = mergeSubagentSnapshots(liveSubagents, config.detachedSubagents ?? [], {
    chatId: config.chatId,
    workspaceId: config.workspaceId,
  });
  return withSubagentApprovalWaitSnapshots(
    merged,
    config.approvals ?? [],
    config.chatSubagentViews ?? merged,
    config.chatSubagentEscalations ?? [],
  );
}

const ACTIVITY_FRAGMENT_CACHE_LIMIT = 64;

interface CachedActivityFragment {
  version: GenerationTimeline["version"];
  generationId: string;
  status: GenerationTimeline["status"];
  startedAt: number;
  finishedAt: number | undefined;
  cancellationOrigin: GenerationTimeline["cancellationOrigin"];
  claimCheck: GenerationTimeline["claimCheck"];
  hasSubagentChips: boolean;
  rawSteps: readonly AgentStep[];
  fragment: GenerationTimeline;
}

function timelineMetadataMatches(
  cached: CachedActivityFragment,
  timeline: GenerationTimeline,
): boolean {
  return (
    cached.version === timeline.version &&
    cached.generationId === timeline.generationId &&
    cached.status === timeline.status &&
    cached.startedAt === timeline.startedAt &&
    cached.finishedAt === timeline.finishedAt &&
    cached.cancellationOrigin === timeline.cancellationOrigin &&
    cached.claimCheck === timeline.claimCheck
  );
}

function stepsReferenceEqual(a: readonly AgentStep[], b: readonly AgentStep[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let index = 0; index < a.length; index += 1) {
    if (a[index] !== b[index]) return false;
  }
  return true;
}

function resolveCachedActivityFragment(
  cache: Map<string, CachedActivityFragment>,
  key: string,
  timeline: GenerationTimeline,
  rawSteps: readonly AgentStep[],
  hasSubagentChips: boolean,
  selectSteps: () => AgentStep[],
): GenerationTimeline {
  const cached = cache.get(key);
  if (
    cached &&
    cached.hasSubagentChips === hasSubagentChips &&
    timelineMetadataMatches(cached, timeline) &&
    stepsReferenceEqual(cached.rawSteps, rawSteps)
  ) {
    return cached.fragment;
  }
  const fragment = activityTimelineFragment(timeline, selectSteps());
  if (cache.size >= ACTIVITY_FRAGMENT_CACHE_LIMIT) {
    cache.clear();
  }
  cache.set(key, {
    version: timeline.version,
    generationId: timeline.generationId,
    status: timeline.status,
    startedAt: timeline.startedAt,
    finishedAt: timeline.finishedAt,
    cancellationOrigin: timeline.cancellationOrigin,
    claimCheck: timeline.claimCheck,
    hasSubagentChips,
    rawSteps,
    fragment,
  });
  return fragment;
}

function resolveCachedReasoningFragment(
  cache: Map<string, CachedActivityFragment>,
  key: string,
  timeline: GenerationTimeline,
  step: AgentStep,
): GenerationTimeline {
  const cached = cache.get(key);
  if (
    cached &&
    cached.rawSteps.length === 1 &&
    cached.rawSteps[0] === step &&
    timelineMetadataMatches(cached, timeline)
  ) {
    return cached.fragment;
  }
  const single = [step];
  const fragment = activityTimelineFragment(timeline, single);
  if (cache.size >= ACTIVITY_FRAGMENT_CACHE_LIMIT) {
    cache.clear();
  }
  cache.set(key, {
    version: timeline.version,
    generationId: timeline.generationId,
    status: timeline.status,
    startedAt: timeline.startedAt,
    finishedAt: timeline.finishedAt,
    cancellationOrigin: timeline.cancellationOrigin,
    claimCheck: timeline.claimCheck,
    hasSubagentChips: false,
    rawSteps: single,
    fragment,
  });
  return fragment;
}

function AssistantResponse({
  imageScope,
  workDetails = "standard",
  retainWorkDetails = false,
  content: contentProp,
  replayedTextLength = 0,
  timeline: timelineProp,
  reasoning: reasoningProp,
  attachments: attachmentsProp,
  subagentChips: subagentChipsProp,
  streaming = false,
  streamComplete: streamCompleteProp,
  onStreamHandoffComplete,
  liveTurnStore,
  liveActive = false,
  liveTurnContext,
  persistedAttachmentIds,
  handoffMessageAttachments,
  liveSubagentConfig,
  renderLiveUiVisual,
  readAloud,
  footer,
  fork,
  imageActions,
  imagePlacements: imagePlacementsProp = EMPTY_PLACEMENTS,
  visuals: visualsProp = EMPTY_VISUALS,
  visualPlacements: visualPlacementsProp = EMPTY_PLACEMENTS,
  wideVisuals: wideVisualsProp = EMPTY_WIDE_VISUALS,
  renderVisual,
  visualDrafts: visualDraftsProp,
  uiVisuals: uiVisualsProp = EMPTY_UI_VISUALS,
  uiDrafts: uiDraftsProp = EMPTY_UI_DRAFTS,
  renderUiVisual: renderUiVisualProp,
}: AssistantResponseProps) {
  const storeLive = useLiveTurnSnapshot(liveActive ? liveTurnStore : undefined);
  const fragmentCacheRef = React.useRef<Map<string, CachedActivityFragment>>(new Map());
  const usingStore = Boolean(liveActive && liveTurnStore && storeLive);
  const content = usingStore
    ? (storeLive!.streamingText ?? liveTurnContext?.detachedContent ?? "")
    : contentProp;
  const reasoning = usingStore
    ? (storeLive!.streamingReasoning ??
      (liveTurnContext?.detachedReasoning?.trim() ? liveTurnContext.detachedReasoning : null))
    : reasoningProp;
  const timeline = usingStore
    ? (storeLive!.generationTimeline ?? liveTurnContext?.detachedTimeline ?? null)
    : timelineProp;
  const streamComplete = usingStore
    ? storeLive!.streamComplete || Boolean(liveTurnContext?.detachedStreamComplete)
    : streamCompleteProp;
  const storeHasArtifacts = Boolean(storeLive && storeLive.streamingArtifacts.length > 0);
  const displayedArtifacts = usingStore
    ? storeHasArtifacts
      ? storeLive!.streamingArtifacts
      : (liveTurnContext?.detachedArtifacts ?? EMPTY_CHAT_ARTIFACTS)
    : EMPTY_CHAT_ARTIFACTS;
  const visualPlacements = usingStore
    ? storeHasArtifacts
      ? storeLive!.streamingArtifactPlacements
      : EMPTY_PLACEMENTS
    : visualPlacementsProp;
  const imagePlacements = usingStore ? visualPlacements : imagePlacementsProp;
  const wideVisuals = usingStore
    ? storeHasArtifacts
      ? storeLive!.streamingWideVisuals
      : EMPTY_WIDE_VISUALS
    : wideVisualsProp;
  const visualDrafts = usingStore ? storeLive!.visualDrafts : visualDraftsProp;
  const uiVisuals = usingStore
    ? storeLive!.streamingUiVisuals.length > 0
      ? storeLive!.streamingUiVisuals
      : (liveTurnContext?.detachedUiVisuals ?? EMPTY_UI_VISUALS)
    : uiVisualsProp;
  const uiDrafts = usingStore ? storeLive!.uiDrafts : uiDraftsProp;
  const renderUiVisual = usingStore && renderLiveUiVisual ? renderLiveUiVisual : renderUiVisualProp;
  const visuals = React.useMemo(() => {
    if (!usingStore || !visualsProp.length || !displayedArtifacts.length) return visualsProp;
    const latestHtmlByMediaId = new Map<string, ChatHtmlArtifactV1>();
    for (const artifact of displayedArtifacts) {
      if (isChatHtmlArtifact(artifact)) latestHtmlByMediaId.set(artifact.mediaId, artifact);
    }
    return visualsProp.map((artifact) => latestHtmlByMediaId.get(artifact.mediaId) ?? artifact);
  }, [displayedArtifacts, usingStore, visualsProp]);
  const attachments = React.useMemo(() => {
    if (!usingStore) return attachmentsProp;
    const list: Attachment[] = [];
    const seen = new Set<string>();
    for (const artifact of displayedArtifacts) {
      if (!isChatImageArtifact(artifact)) continue;
      if (!persistedAttachmentIds?.has(artifact.attachment.id)) {
        list.push(artifact.attachment);
        seen.add(artifact.attachment.id);
      }
    }
    for (const attachment of handoffMessageAttachments ?? []) {
      if (!seen.has(attachment.id)) {
        list.push(attachment);
        seen.add(attachment.id);
      }
    }
    return list;
  }, [
    attachmentsProp,
    displayedArtifacts,
    handoffMessageAttachments,
    persistedAttachmentIds,
    usingStore,
  ]);
  const storeSubagents = React.useMemo(() => {
    if (!usingStore || !liveSubagentConfig?.subagentsEnabled) return EMPTY_LIVE_SUBAGENTS;
    return resolveShownLiveSubagents(storeLive!.liveSubagents, liveSubagentConfig);
  }, [liveSubagentConfig, storeLive, usingStore]);
  const subagentChips = usingStore ? (
    storeSubagents.length > 0 && liveSubagentConfig ? (
      <SubagentChips
        runs={storeSubagents}
        chatId={liveSubagentConfig.chatId}
        onOpen={liveSubagentConfig.onOpenSubagent}
      />
    ) : undefined
  ) : (
    subagentChipsProp
  );

  const imageGeneration = useImageGenerationSlots(
    timeline,
    attachments,
    imagePlacements,
    streaming,
  );
  const shownAttachments = React.useMemo(
    () =>
      imageGeneration.hiddenAttachmentIds.size && attachments
        ? attachments.filter(
            (attachment) => !imageGeneration.hiddenAttachmentIds.has(attachment.id),
          )
        : (attachments ?? []),
    [attachments, imageGeneration.hiddenAttachmentIds],
  );
  const rows = streaming
    ? resolveCachedLiveRows(content, timeline, reasoning ?? "")
    : assistantPresentationRows(content, timeline, reasoning ?? "");
  // Images and generate_image placeholders sit at their producing call's row.
  const imageSlots = imageGenerationRowSlots(
    timeline ? rows : null,
    imageGeneration.slots,
    shownAttachments,
    imagePlacements,
  );
  const mediaNodes = (
    placeholders: readonly ImageGenerationSlot[] | undefined,
    images: readonly Attachment[] | undefined,
  ) => (
    <>
      {placeholders?.map((slot) => (
        <ImageScanPlaceholder
          key={slot.stepId}
          slot={slot}
          onRevealed={imageGeneration.onRevealed}
        />
      ))}
      {images?.length ? (
        <MessageAttachments attachments={images} role="assistant" imageActions={imageActions} />
      ) : null}
    </>
  );
  const media = mediaNodes(imageSlots.trailingSlots, imageSlots.trailingAttachments);
  const slots = htmlArtifactSlots(timeline ? rows : null, visuals, visualPlacements, visualDrafts);
  const uiSlots = uiVisualSlots(timeline ? rows : null, uiVisuals, uiDrafts);
  const uiNodes = (list: readonly ChatUiVisualV1[] | undefined, draft: boolean) =>
    renderUiVisual && list?.length ? list.map((visual) => renderUiVisual(visual, draft)) : null;
  const visualNodes = (artifacts: readonly ChatHtmlArtifactV1[] | undefined) =>
    renderVisual && artifacts?.length
      ? artifacts.map((artifact) =>
          renderVisual(
            artifact,
            visualPlacements.get(artifact.mediaId),
            wideVisuals.has(artifact.mediaId) ? "wide" : "column",
          ),
        )
      : null;
  const draftNodes = (drafts: readonly PlacedVisualDraft[] | undefined) =>
    drafts?.map((draft) => {
      if (htmlArtifactFrameModule) {
        const LoadedDraftFrame = htmlArtifactFrameModule.HtmlArtifactDraftFrame;
        return (
          <LoadedDraftFrame
            key={`draft:${draft.toolCallId}`}
            src={draft.src}
            title={draft.title}
            toolCallId={draft.toolCallId}
            layout={draft.layout}
          />
        );
      }
      return (
        <React.Suspense key={`draft:${draft.toolCallId}`} fallback={null}>
          <LazyHtmlArtifactDraftFrame
            src={draft.src}
            title={draft.title}
            toolCallId={draft.toolCallId}
            layout={draft.layout}
          />
        </React.Suspense>
      );
    }) ?? null;
  const reasoningActive = hasActiveThinkingStep(timeline ?? null);
  const active = streaming && !streamComplete && (reasoningActive || (!timeline && !content));
  const reasoningLabel = reasoningActivityLabel(timeline, active);
  // One action row closes the turn, after its last row. While the reply
  // streams it is laid out but hidden there, so a new paragraph never moves it.
  const actions = content ? (
    <MessageActions
      copyText={content}
      readAloud={readAloud}
      hidden={streaming && !streamComplete}
      footer={footer}
      fork={streaming ? undefined : fork}
    />
  ) : (
    proselessActions(footer, fork)
  );
  const trailing = (
    <>
      {media}
      {visualNodes(slots.trailing)}
      {uiNodes(uiSlots.trailing, false)}
      {actions}
    </>
  );
  const showReasoning = Boolean(reasoning);
  const hasSubagentChips = Boolean(subagentChips);
  const environmentActions = useOptionalEnvironmentActions();
  if (!rows || !timeline) {
    const activityTimeline = timeline
      ? resolveCachedActivityFragment(
          fragmentCacheRef.current,
          "activity-fallback",
          timeline,
          timeline.steps,
          hasSubagentChips,
          () =>
            timeline.steps.filter(
              (step) =>
                isToolStep(step) &&
                !isQuestionnaireStep(step) &&
                !(hasSubagentChips && isSubagentLaunchStep(step)),
            ),
        )
      : null;
    // Same slots as the chronological layout below, with the prose keyed like
    // its first text row, so the reply keeps its elements when the first tool
    // step arrives and the layout switches.
    return (
      <>
        {null /* the chronological layout's leading subagent slot */}
        {[
          <ActivityFeed
            key="activity"
            timeline={activityTimeline}
            animate={streaming}
            mode={workDetails}
            retainDetails={retainWorkDetails || (streaming && !streamComplete)}
            onOpenFile={environmentActions?.openFile}
            onRevealFile={environmentActions?.revealFile}
          />,
          ...(timeline?.steps
            .filter(isExtractionStep)
            .map((step) => (
              <WebExtractRecap key={`extraction-${step.id}`} recap={step.extraction} />
            )) ?? []),
          ...(timeline?.steps
            .filter(isRecordingStep)
            .map((step) => (
              <BrowserRecordingCard key={`recording-${step.id}`} recording={step.recording} />
            )) ?? []),
          ...(timeline?.steps
            .filter(isQuestionnaireStep)
            .map((step) => (
              <AskUserQuestionRecap key={`questionnaire-${step.id}`} recap={step.questionnaire} />
            )) ?? []),
          subagentChips ? <React.Fragment key="subagents">{subagentChips}</React.Fragment> : null,
          showReasoning ? (
            <ReasoningBlock
              key="reasoning"
              content={reasoning ?? ""}
              streaming={streaming && !streamComplete}
              active={active}
              label={reasoningLabel}
            />
          ) : null,
          content ? (
            <SafeMessageBubble
              key="text-0"
              imageScope={imageScope}
              role="assistant"
              content={content}
              replayedTextLength={replayedTextLength}
              streaming={streaming}
              streamComplete={streamComplete}
              onStreamHandoffComplete={onStreamHandoffComplete}
              showCopy={false}
            />
          ) : null,
        ]}
        {trailing}
      </>
    );
  }

  let lastTextIndex = -1;
  rows.forEach((row, index) => {
    if (row.kind === "text") lastTextIndex = index;
  });
  const subagentActivityKey = rows.find(
    (row) => row.kind === "activity" && row.steps.some(isSubagentLaunchStep),
  )?.key;

  return (
    <>
      {subagentChips && !subagentActivityKey ? subagentChips : null}
      {rows.map((row, index) => {
        if (row.kind === "reasoning") {
          const stepActive = streaming && !streamComplete && row.step.finishedAt === undefined;
          return (
            <ReasoningBlock
              key={row.key}
              content={row.content}
              streaming={stepActive}
              active={stepActive}
              label={reasoningActivityLabel(
                resolveCachedReasoningFragment(
                  fragmentCacheRef.current,
                  row.key,
                  timeline,
                  row.step,
                ),
                stepActive,
              )}
            />
          );
        }
        if (row.kind === "questionnaire") {
          return <AskUserQuestionRecap key={row.key} recap={row.step.questionnaire} />;
        }
        if (row.kind === "extraction") {
          return <WebExtractRecap key={row.key} recap={row.step.extraction} />;
        }
        if (row.kind === "recording") {
          return <BrowserRecordingCard key={row.key} recording={row.step.recording} />;
        }
        if (row.kind === "activity") {
          const rowImages = imageSlots.byRowKey.get(row.key);
          return (
            <React.Fragment key={row.key}>
              <ActivityFeed
                // The subagent card stands for its launch call, so the call is not listed again here.
                timeline={resolveCachedActivityFragment(
                  fragmentCacheRef.current,
                  row.key,
                  timeline,
                  row.steps,
                  hasSubagentChips,
                  () =>
                    hasSubagentChips
                      ? row.steps.filter((step) => !isSubagentLaunchStep(step))
                      : row.steps,
                )}
                animate={streaming}
                mode={workDetails}
                retainDetails={retainWorkDetails || (streaming && !streamComplete)}
                onOpenFile={environmentActions?.openFile}
                onRevealFile={environmentActions?.revealFile}
              />
              {visualNodes(slots.byRowKey.get(row.key))}
              {draftNodes(slots.draftsByRowKey.get(row.key))}
              {rowImages ? mediaNodes(rowImages.slots, rowImages.attachments) : null}
              {uiNodes(uiSlots.byRowKey.get(row.key), false)}
              {uiNodes(uiSlots.draftsByRowKey.get(row.key), true)}
              <McpAppSlot generationId={timeline?.generationId} steps={row.steps} />
              {subagentActivityKey === row.key ? subagentChips : null}
            </React.Fragment>
          );
        }
        const isLastText = index === lastTextIndex;
        return (
          <SafeMessageBubble
            key={row.key}
            imageScope={imageScope}
            role="assistant"
            content={row.content}
            replayedTextLength={Math.max(0, replayedTextLength - row.startOffset)}
            // Every text row of a running turn stays on the gated reveal path,
            // so text a tool step closed keeps its release slot after newer
            // prose takes over the last row.
            streaming={streaming}
            streamComplete={streamComplete}
            textClosed={index < rows.length - 1}
            onStreamHandoffComplete={isLastText ? onStreamHandoffComplete : undefined}
            showCopy={false}
          />
        );
      })}
      {trailing}
    </>
  );
}

/** A reply with only attachments or activity still needs its fork action. */
function proselessActions(
  footer: React.ReactNode,
  fork: MessageForkAction | undefined,
): React.ReactNode {
  if (!fork) return footer ?? null;
  return <MessageActions copyText="" footer={footer} fork={fork} />;
}

function settledTurnFooter(
  message: ChatMessage,
  workspaceId?: string,
  chatId?: string,
): React.ReactNode {
  const items = turnFooterItems(message);
  const checkpoint = message.turnCheckpoint;
  if (items.length === 0 && !(checkpoint?.hasChanges && workspaceId)) return undefined;
  return (
    <TurnFooter items={items} checkpoint={checkpoint} workspaceId={workspaceId} chatId={chatId} />
  );
}

interface SettledMessageRowProps {
  imageScope: string;
  /** "From “<lead>”" for messages the chat that started this one sent. */
  leadChatLabel?: string;
  workDetails?: WorkDetailsMode;
  retainWorkDetails?: boolean;
  chatId: string;
  deferOffscreenLayout?: boolean;
  /** Absent only for the in-flight reply, which passes `live` or `liveTurnStore` instead. */
  message?: ChatMessage;
  /**
   * The in-flight reply. It renders in the same row component, under the key
   * its persisted message will take, so the finished reply settles in place.
   */
  live?: AssistantResponseProps;
  /** Store-driven live/handoff row binding so SettledTranscript skips 60 Hz deltas. */
  liveActive?: boolean;
  liveTurnStore?: LiveTurnStore;
  liveTurnContext?: LiveTurnMessageListContext;
  persistedAttachmentIds?: ReadonlySet<string>;
  liveSubagentConfig?: LiveSubagentRenderConfig;
  replayedTextLength?: number;
  onStreamHandoffComplete?: () => void;
  renderLiveUiVisual?: RenderUiVisual;
  readAloud?: ReadAloudActionProps;
  /** Present only on the latest failed reply. */
  failureActions?: ProviderFailureActions;
  subagentsEnabled: boolean;
  subagentRuns?: readonly SubagentRunSnapshot[];
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  /** Stable across renders so settled rows stay memoized. */
  onFork?: (messageId: string, position: ChatForkPosition) => void;
  /** Stable like `onFork`; present when a fork from this row can summarize what followed. */
  onForkWithSummary?: (messageId: string, position: ChatForkPosition) => void;
  /** HTML visuals this row currently owns (live copies win during handoff). */
  visuals?: readonly ChatHtmlArtifactV1[];
  /** Stable across renders so settled rows stay memoized. */
  renderVisual?: RenderVisual;
  /** Native visuals this row currently owns (live copies win during handoff). */
  uiVisuals?: readonly ChatUiVisualV1[];
  /** Stable; receives the owning message so local state can be remembered. */
  renderSettledUiVisual?: (visual: ChatUiVisualV1, message: ChatMessage) => React.ReactNode;
  /** False for a chat stored on a paired host: Save and Copy read this Mac's chats. */
  storedImageActions?: boolean;
  workspaceId?: string;
}

/**
 * One persisted transcript message. Memoized so streaming frames, which change
 * only the live row, do not re-render or re-derive settled history.
 */
const SettledMessageRow = React.memo(function SettledMessageRow({
  imageScope,
  leadChatLabel,
  workDetails,
  retainWorkDetails,
  chatId,
  deferOffscreenLayout,
  message,
  live,
  liveActive = false,
  liveTurnStore,
  liveTurnContext,
  persistedAttachmentIds,
  liveSubagentConfig,
  replayedTextLength,
  onStreamHandoffComplete,
  renderLiveUiVisual,
  readAloud,
  failureActions,
  subagentsEnabled,
  subagentRuns,
  onOpenSubagent,
  onFork,
  onForkWithSummary,
  visuals,
  renderVisual,
  uiVisuals,
  renderSettledUiVisual,
  storedImageActions = true,
  workspaceId,
}: SettledMessageRowProps) {
  const placements = message?.htmlArtifactPlacements;
  const { visualPlacements, wideVisuals } = React.useMemo(() => {
    const byMediaId = new Map<string, string>();
    const wide = new Set<string>();
    for (const placement of placements ?? []) {
      byMediaId.set(placement.mediaId, placement.toolCallId);
      if (placement.layout === "wide") wide.add(placement.mediaId);
    }
    return { visualPlacements: byMediaId, wideVisuals: wide };
  }, [placements]);
  const renderUiVisual = React.useCallback<RenderUiVisual>(
    (visual) => (message ? renderSettledUiVisual?.(visual, message) : null),
    [message, renderSettledUiVisual],
  );
  const fork = React.useMemo<MessageForkAction | undefined>(() => {
    if (
      !message ||
      !onFork ||
      (message.role !== "user" && message.role !== "assistant") ||
      message.notice
    ) {
      return undefined;
    }
    const position: ChatForkPosition = message.role === "user" ? "before" : "after";
    return {
      onFork: () => onFork(message.id, position),
      ...(onForkWithSummary
        ? { onForkWithSummary: () => onForkWithSummary(message.id, position) }
        : {}),
    };
  }, [message, onFork, onForkWithSummary]);
  const isLive = Boolean(live) || Boolean(liveActive && liveTurnStore);
  const assistant = isLive || message?.role === "assistant";
  const imageActions = React.useMemo(
    () => (storedImageActions ? { chatId } : undefined),
    [chatId, storedImageActions],
  );
  const storedImagePlacements = message?.imagePlacements;
  const messageTimeline = message?.role === "assistant" ? message.timeline : undefined;
  const messageAttachments = message?.attachments;
  const imagePlacements = React.useMemo(
    () =>
      withInferredImagePlacements(
        messageTimeline,
        messageAttachments ?? [],
        new Map((storedImagePlacements ?? []).map((p) => [p.attachmentId, p.toolCallId])),
      ),
    [messageAttachments, messageTimeline, storedImagePlacements],
  );
  const contained =
    deferOffscreenLayout &&
    !visuals?.length &&
    !uiVisuals?.length &&
    !message?.attachments?.length &&
    !message?.grabbedElements?.length &&
    !message?.appPanels?.length &&
    !message?.appProposals?.length;
  return (
    // Hovering anywhere on a reply reveals the action row at its end.
    <div
      data-transcript-reply={assistant ? "" : undefined}
      data-streaming-reply={isLive ? "true" : undefined}
      data-quote-role={!isLive && message && !message.notice ? message.role : undefined}
      data-quote-message-id={!isLive && message && !message.notice ? message.id : undefined}
      data-live-item=""
      data-message-id={message ? message.id : undefined}
      data-fork-message-id={fork && message ? message.id : undefined}
      data-fork-kind={fork ? (assistant ? "fork" : "edit") : undefined}
      data-fork-has-summary={fork?.onForkWithSummary ? "true" : undefined}
      className={`${contained ? "transcript-settled-contained " : ""}${assistant ? "group/reply " : ""}flex min-w-0 flex-col gap-3`}
    >
      {live ? (
        <AssistantResponse
          {...live}
          imageScope={imageScope}
          workDetails={workDetails}
          retainWorkDetails={retainWorkDetails}
          streaming
        />
      ) : liveActive && liveTurnStore ? (
        <AssistantResponse
          imageScope={imageScope}
          workDetails={workDetails}
          retainWorkDetails={retainWorkDetails}
          content=""
          replayedTextLength={replayedTextLength}
          timeline={null}
          streaming
          onStreamHandoffComplete={onStreamHandoffComplete}
          liveTurnStore={liveTurnStore}
          liveActive
          liveTurnContext={liveTurnContext}
          persistedAttachmentIds={persistedAttachmentIds}
          handoffMessageAttachments={message?.attachments}
          liveSubagentConfig={liveSubagentConfig}
          visuals={visuals}
          renderVisual={renderVisual}
          renderLiveUiVisual={renderLiveUiVisual}
        />
      ) : !message ? null : message.role === "assistant" ? (
        <AssistantResponse
          imageScope={imageScope}
          workDetails={workDetails}
          retainWorkDetails={retainWorkDetails}
          content={message.content}
          timeline={message.timeline}
          reasoning={message.reasoning}
          // Snapshots exist for phones; Aiden Agent draws the visual itself.
          attachments={attachmentsShownWithVisuals(message)}
          readAloud={readAloud}
          footer={settledTurnFooter(message, workspaceId, chatId)}
          fork={fork}
          imageActions={imageActions}
          imagePlacements={imagePlacements}
          subagentChips={
            subagentsEnabled && message.subagents ? (
              <SubagentChips
                reference={message.subagents}
                runs={subagentRuns}
                chatId={chatId}
                onOpen={onOpenSubagent}
              />
            ) : undefined
          }
          visuals={visuals}
          visualPlacements={visualPlacements}
          wideVisuals={wideVisuals}
          renderVisual={renderVisual}
          uiVisuals={uiVisuals}
          renderUiVisual={renderSettledUiVisual ? renderUiVisual : undefined}
        />
      ) : message.notice ? (
        <AgentNoticeCard
          notice={message.notice}
          content={message.content}
          imageScope={imageScope}
        />
      ) : (
        <>
          <SafeMessageBubble
            imageScope={imageScope}
            role={message.role}
            content={message.content}
            attachments={message.attachments}
            grabbedElements={message.grabbedElements}
            skill={message.skill}
            inputSource={message.inputSource}
            {...(message.role === "user" && message.fromLeadChat && leadChatLabel
              ? { fromLeadChat: leadChatLabel }
              : {})}
            fork={fork}
          />
          {message.role === "user" && message.hookBlocked ? (
            <HookBlockedMark reason={message.hookBlocked.reason} />
          ) : null}
        </>
      )}
      {!isLive &&
      message?.role === "assistant" &&
      message.appPanels &&
      message.appPanels.length > 0 ? (
        <React.Suspense fallback={null}>
          {message.appPanels.map((panel) => (
            <LazyAppControlsPanel key={panel.id} panel={panel} chatId={chatId} />
          ))}
        </React.Suspense>
      ) : null}
      {!isLive &&
      message?.role === "assistant" &&
      message.appProposals &&
      message.appProposals.length > 0 ? (
        <React.Suspense fallback={null}>
          {message.appProposals.map((proposalRef) => (
            <LazyAppProposalCard key={proposalRef.id} proposalRef={proposalRef} chatId={chatId} />
          ))}
        </React.Suspense>
      ) : null}
      {!isLive && message?.role === "assistant" && message.providerFailure ? (
        <ProviderFailureCallout failure={message.providerFailure} actions={failureActions} />
      ) : null}
    </div>
  );
});

/** Says a UserPromptSubmit hook refused this message, so it never reached the model. */
function HookBlockedMark({ reason }: { reason: string }) {
  return (
    <div className="flex justify-end">
      <p
        data-hook-blocked=""
        className="m-0 max-w-[80%] rounded-menu bg-status-red-surface px-2.5 py-1 whitespace-pre-line text-small text-status-red [overflow-wrap:anywhere]"
      >
        Not sent: blocked by a hook.{"\n"}
        {reason}
      </p>
    </div>
  );
}

export interface ProviderFailureActions {
  onAction: (action: ProviderFailureAction) => void;
  onSwitchModel?: () => void;
  /**
   * Which actions this chat can take. A chat on a paired Mac can try again or
   * continue, but compaction and provider settings live on that Mac. Omitted
   * means every action.
   */
  supports?: (action: ProviderFailureAction) => boolean;
  /** An action is already running; the buttons wait for it. */
  busy?: boolean;
}

export type InterruptedReplyActions = {
  onResume: () => void;
  /** True while Resume is sending. */
  busy?: boolean;
  /** What the reply was waiting for approval to do. Approvals are never carried over a restart. */
  approvalSummaries?: readonly string[];
};

/** Shown after the last message when Aiden quit or crashed mid-reply; Resume is never automatic. */
export function InterruptedReplyCallout({ actions }: { actions: InterruptedReplyActions }) {
  return (
    <Callout role="status" data-interrupted-reply="true">
      <Text variant="small-strong">This reply was interrupted</Text>
      {actions.approvalSummaries?.length ? (
        <>
          <Text variant="small" color="secondary" className="mt-0.5 block">
            Aiden saved an approval request before it closed.
          </Text>
          <ul className="mt-1 flex flex-col gap-0.5" aria-label="Saved approval requests">
            {actions.approvalSummaries.map((summary, index) => (
              <li key={index} className="break-words text-small text-primary">
                {summary}
              </li>
            ))}
          </ul>
          <Text variant="small" color="secondary" className="mt-1 block">
            Check whether the action ran before trying it again.
          </Text>
        </>
      ) : (
        <Text variant="small" color="secondary" className="mt-0.5 block">
          Aiden closed before it finished. Resume to pick up where it stopped.
        </Text>
      )}
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <Button size="small" disabled={actions.busy} onClick={actions.onResume}>
          Resume
        </Button>
      </div>
    </Callout>
  );
}

export function ProviderFailureCallout({
  failure,
  actions,
}: {
  failure: ProviderFailureV1;
  actions?: ProviderFailureActions;
}) {
  const presentation = providerFailurePresentation(failure);
  const action = providerFailureAction(failure);
  return (
    <Callout color="red" role="alert" aria-atomic="true" data-provider-failure={failure.category}>
      <Text variant="small-strong" color="red">
        {presentation.title}
      </Text>
      <Text variant="small" color="secondary" className="mt-0.5 block">
        {presentation.description}
      </Text>
      {actions && (actions.supports?.(action) !== false || actions.onSwitchModel) ? (
        <div className="mt-2 flex flex-wrap items-center gap-2">
          {actions.supports?.(action) !== false ? (
            <Button
              size="small"
              disabled={actions.busy}
              data-provider-failure-action={action}
              onClick={() => actions.onAction(action)}
            >
              {PROVIDER_FAILURE_ACTION_LABELS[action]}
            </Button>
          ) : null}
          {actions.onSwitchModel ? (
            <Button
              variant="transparent"
              size="small"
              disabled={actions.busy}
              onClick={actions.onSwitchModel}
            >
              Switch model
            </Button>
          ) : null}
        </div>
      ) : null}
    </Callout>
  );
}

const UI_STATE_SAVE_DELAY_MS = 800;

function stateKeysAreWireSafe(value: unknown, depth = 0): boolean {
  if (depth > 16) return false;
  if (Array.isArray(value)) return value.every((item) => stateKeysAreWireSafe(item, depth + 1));
  if (!value || typeof value !== "object") return true;
  return Object.entries(value).every(
    ([key, inner]) => isWireSafeKey(key) && stateKeysAreWireSafe(inner, depth + 1),
  );
}
const pendingUiStateSaves = new Map<string, ReturnType<typeof setTimeout>>();

/** Remember a visual's local state shortly after the user stops changing it. */
export function scheduleUiVisualStateSave(
  chatId: string,
  messageId: string,
  visualId: string,
  state: Record<string, unknown>,
) {
  // State the store would refuse (too large, or holding a reserved key) stays local.
  const json = JSON.stringify(state);
  if (
    new TextEncoder().encode(json).length > AIDEN_UI_LIMITS.stateBytes ||
    !stateKeysAreWireSafe(state)
  )
    return;
  const key = `${chatId}\u0000${messageId}\u0000${visualId}`;
  const pending = pendingUiStateSaves.get(key);
  if (pending) clearTimeout(pending);
  pendingUiStateSaves.set(
    key,
    setTimeout(() => {
      pendingUiStateSaves.delete(key);
      void chatsApi.updateUiVisualState(chatId, messageId, visualId, state).catch(() => undefined);
    }, UI_STATE_SAVE_DELAY_MS),
  );
}

/**
 * A reply is keyed by the message it answers, which is known before the reply
 * is persisted: the live row and its saved message share one React identity.
 */
function replyRowKey(previous: ChatMessage | undefined): string {
  return `reply:${previous?.id ?? "start"}`;
}

function transcriptRowKey(message: ChatMessage, previous: ChatMessage | undefined): string {
  return message.role === "assistant" ? replyRowKey(previous) : `message:${message.id}`;
}

const EMPTY_STRING_ARRAY: readonly string[] = [];
export const INITIAL_MOUNTED_MESSAGE_COUNT = 30;
export const PROGRESSIVE_MOUNT_SLICE_SIZE = 40;
const TOP_FLUSH_THRESHOLD_PX = 400;
const BOTTOM_LOAD_THRESHOLD_PX = 400;

interface PrependScrollAnchorProps {
  chatId: string;
  startIndex: number;
  firstMessageId: string | undefined;
  messages: readonly ChatMessage[];
  transcriptRef: React.RefObject<HTMLDivElement | null>;
  skipNextAnchorRef: React.RefObject<boolean>;
}

interface PrependScrollSnapshot {
  scrollHeight: number;
  scrollTop: number;
  anchorId: string | undefined;
  anchorOffsetBefore: number | null;
  hasElementGeometry: boolean;
  direction: "prepend" | "evict-top";
}

function findMessageRowElement(
  transcript: HTMLElement | null,
  messageId: string | undefined,
): HTMLElement | null {
  if (!transcript || !messageId) return null;
  const rows = transcript.querySelectorAll<HTMLElement>("[data-message-id]");
  for (let i = 0; i < rows.length; i++) {
    const row = rows[i]!;
    if (row.dataset.messageId === messageId) return row;
  }
  return null;
}

class PrependScrollAnchor extends React.Component<PrependScrollAnchorProps> {
  override getSnapshotBeforeUpdate(
    prevProps: PrependScrollAnchorProps,
  ): PrependScrollSnapshot | null {
    if (this.props.skipNextAnchorRef.current) return null;
    if (prevProps.chatId !== this.props.chatId) {
      return null;
    }
    const localPrepend = this.props.startIndex < prevProps.startIndex;
    const asyncPrepend =
      prevProps.firstMessageId !== undefined &&
      this.props.firstMessageId !== undefined &&
      prevProps.firstMessageId !== this.props.firstMessageId &&
      this.props.messages.some(
        (message, idx) => idx > 0 && message.id === prevProps.firstMessageId,
      );
    const topEviction =
      !localPrepend &&
      !asyncPrepend &&
      prevProps.firstMessageId !== undefined &&
      this.props.firstMessageId !== undefined &&
      prevProps.firstMessageId !== this.props.firstMessageId &&
      prevProps.messages.some(
        (message, idx) => idx > 0 && message.id === this.props.firstMessageId,
      );
    if (!localPrepend && !asyncPrepend && !topEviction) {
      return null;
    }
    const scroller = this.props.transcriptRef.current?.closest<HTMLElement>("[data-scroll-top]");
    if (!scroller) return null;
    const anchorId = topEviction
      ? this.props.firstMessageId
      : (prevProps.messages[prevProps.startIndex]?.id ?? prevProps.firstMessageId);
    const anchorEl = findMessageRowElement(this.props.transcriptRef.current, anchorId);
    const anchorRect = anchorEl?.getBoundingClientRect();
    const scrollerRect = scroller.getBoundingClientRect();
    const hasElementGeometry = Boolean(
      anchorRect && (anchorRect.height > 0 || anchorRect.top !== 0 || scrollerRect.height > 0),
    );
    return {
      scrollHeight: scroller.scrollHeight,
      scrollTop: scroller.scrollTop,
      anchorId,
      anchorOffsetBefore: anchorRect ? anchorRect.top - scrollerRect.top : null,
      hasElementGeometry,
      direction: topEviction ? "evict-top" : "prepend",
    };
  }

  override componentDidUpdate(
    _prevProps: PrependScrollAnchorProps,
    _prevState: unknown,
    snapshot: PrependScrollSnapshot | null,
  ): void {
    this.props.skipNextAnchorRef.current = false;
    if (!snapshot) return;
    const scroller = this.props.transcriptRef.current?.closest<HTMLElement>("[data-scroll-top]");
    if (!scroller) return;
    if (snapshot.anchorId && snapshot.anchorOffsetBefore !== null) {
      const anchorElAfter = findMessageRowElement(
        this.props.transcriptRef.current,
        snapshot.anchorId,
      );
      if (anchorElAfter) {
        const anchorRectAfter = anchorElAfter.getBoundingClientRect();
        const scrollerRectAfter = scroller.getBoundingClientRect();
        const anchorOffsetAfter = anchorRectAfter.top - scrollerRectAfter.top;
        const elementDelta = anchorOffsetAfter - snapshot.anchorOffsetBefore;
        const hasGeometry =
          snapshot.hasElementGeometry ||
          elementDelta !== 0 ||
          anchorRectAfter.height > 0 ||
          anchorRectAfter.top !== 0;
        if (hasGeometry) {
          if (elementDelta !== 0) {
            scroller.scrollTop = Math.max(0, scroller.scrollTop + elementDelta);
          }
          return;
        }
      }
    }
    const delta = scroller.scrollHeight - snapshot.scrollHeight;
    if (
      (snapshot.direction === "prepend" && delta > 0) ||
      (snapshot.direction === "evict-top" && delta < 0)
    ) {
      scroller.scrollTop = Math.max(0, snapshot.scrollTop + delta);
    }
  }

  override render() {
    return null;
  }
}

export const MessageList = React.memo(function MessageList({
  chatId,
  leadChatLabel,
  messages,
  liveTurnStore,
  liveTurnContext,
  streamingText = null,
  replayedTextLength,
  streamingReasoning = null,
  streamingArtifacts = EMPTY_CHAT_ARTIFACTS,
  streamingArtifactPlacements = EMPTY_PLACEMENTS,
  streamingWideVisuals = EMPTY_WIDE_VISUALS,
  streamingVisualDrafts,
  streamingUiVisuals = EMPTY_UI_VISUALS,
  streamingUiDrafts = EMPTY_UI_DRAFTS,
  onVisualPrompt,
  visualFollowUpBusy = false,
  streamComplete,
  persistedHandoffMessageId = null,
  onStreamHandoffComplete,
  timeline = null,
  liveSubagents = EMPTY_LIVE_SUBAGENTS,
  backgroundSubagents,
  subagentsEnabled,
  onOpenSubagent,
  agentActivity = null,
  onRetryUsageLimit,
  error = null,
  readAloudMessageId,
  failureActions,
  interruptedReply,
  readAloud,
  onFork,
  forkDisabledReason = null,
  onForkWithSummary,
  forkSummary,
  hasOlder = false,
  hasNewer = false,
  onLoadOlder,
  onLoadNewer,
  onJumpToOldest,
  onJumpToNewest,
  forkBeforeFirstPrompt = true,
  storedImageActions = true,
  draftWorktreeSend,
  draftWorktreeGrabbedElements,
  compact = false,
}: MessageListProps) {
  const workDetails = useAppearancePreference("workDetails");
  const collapseTiming = useAppearancePreference("workDetailsCollapseTiming");
  const latestExchangeStart = React.useMemo(() => latestWorkDetailsStart(messages), [messages]);
  const listLayout = useLiveTurnListLayout(liveTurnStore);
  const usingLiveStore = Boolean(liveTurnStore && listLayout);
  const onForkRef = React.useRef(onFork);
  const onForkWithSummaryRef = React.useRef(onForkWithSummary);
  React.useLayoutEffect(() => {
    onForkRef.current = onFork;
    onForkWithSummaryRef.current = onForkWithSummary;
  }, [onFork, onForkWithSummary]);
  const forkEnabled = Boolean(onFork);
  const forkWithSummaryEnabled = forkEnabled && Boolean(onForkWithSummary);
  const stableOnFork = React.useCallback(
    (messageId: string, position: ChatForkPosition) => onForkRef.current?.(messageId, position),
    [],
  );
  const stableOnForkWithSummary = React.useCallback(
    (messageId: string, position: ChatForkPosition) =>
      onForkWithSummaryRef.current?.(messageId, position),
    [],
  );
  const transcriptRef = React.useRef<HTMLDivElement | null>(null);
  const forkMenuHandlerRef = React.useRef<DelegatedForkMenuHandle | null>(null);
  const skipNextAnchorRef = React.useRef(false);
  const pendingEdgeScrollRef = React.useRef<"top" | "bottom" | null>(null);
  const isBrowser = typeof window !== "undefined";
  const [mountWindow, setMountWindow] = React.useState<{
    chatId: string;
    seeded: boolean;
    startIndex: number;
  }>(() => ({
    chatId,
    seeded: messages.length > 0,
    startIndex: isBrowser ? Math.max(0, messages.length - INITIAL_MOUNTED_MESSAGE_COUNT) : 0,
  }));

  let effectiveStartIndex = mountWindow.startIndex;
  if (!isBrowser) {
    effectiveStartIndex = 0;
  } else if (mountWindow.chatId !== chatId) {
    const nextStart = Math.max(0, messages.length - INITIAL_MOUNTED_MESSAGE_COUNT);
    effectiveStartIndex = nextStart;
    setMountWindow({
      chatId,
      seeded: messages.length > 0,
      startIndex: nextStart,
    });
  } else if (!mountWindow.seeded && messages.length > 0) {
    const nextStart = Math.max(0, messages.length - INITIAL_MOUNTED_MESSAGE_COUNT);
    effectiveStartIndex = nextStart;
    setMountWindow({
      chatId,
      seeded: true,
      startIndex: nextStart,
    });
  } else if (effectiveStartIndex > 0) {
    if (messages.length <= INITIAL_MOUNTED_MESSAGE_COUNT) {
      effectiveStartIndex = 0;
      setMountWindow({ chatId, seeded: messages.length > 0, startIndex: 0 });
    } else if (effectiveStartIndex >= messages.length) {
      const clampedStart = messages.length - INITIAL_MOUNTED_MESSAGE_COUNT;
      effectiveStartIndex = clampedStart;
      setMountWindow({ chatId, seeded: true, startIndex: clampedStart });
    }
  }
  if (effectiveStartIndex > 0 && forkSummary) {
    const summaryIndex = messages.findIndex((message) => message.id === forkSummary.afterMessageId);
    if (summaryIndex >= 0 && summaryIndex < effectiveStartIndex) {
      effectiveStartIndex = summaryIndex;
    }
  }
  const flushAllMessages = React.useCallback((scrollToTop = false) => {
    if (scrollToTop) skipNextAnchorRef.current = true;
    setMountWindow((current) =>
      current.startIndex === 0 ? current : { ...current, startIndex: 0 },
    );
  }, []);
  const settledReplyKeysRef = React.useRef<ReadonlySet<string>>(new Set());
  const liveKeyRef = React.useRef<{ base: string; key: string } | null>(null);
  const handedOffKeysRef = React.useRef(new Map<string, string>());
  const draftPromptKeyActiveRef = React.useRef(false);
  const liveRunRef = React.useRef<{ promptId: string; handoffId: string | null } | null>(null);
  const chipFocusCaptureRef = React.useRef<SubagentChipFocusCapture | null>(null);
  const persistedAttachmentIds = React.useMemo(() => {
    const ids = new Set<string>();
    for (const message of messages) {
      for (const attachment of message.attachments ?? []) ids.add(attachment.id);
    }
    return ids;
  }, [messages]);
  const storeArtifactIdsKey = listLayout?.liveHtmlArtifactIdsKey ?? "";
  const storeImageIdsKey = listLayout?.liveImageArtifactIdsKey ?? "";
  const resolvedStreamingArtifacts = React.useMemo(() => {
    void storeArtifactIdsKey;
    void storeImageIdsKey;
    if (!usingLiveStore) return streamingArtifacts;
    const fromStore = liveTurnStore!.getSnapshot().streamingArtifacts;
    return fromStore.length > 0
      ? fromStore
      : (liveTurnContext?.detachedArtifacts ?? EMPTY_CHAT_ARTIFACTS);
  }, [
    liveTurnContext?.detachedArtifacts,
    liveTurnStore,
    storeArtifactIdsKey,
    storeImageIdsKey,
    streamingArtifacts,
    usingLiveStore,
  ]);
  const resolvedPersistedHandoffMessageId = usingLiveStore
    ? listLayout!.persistedHandoffMessageId
    : persistedHandoffMessageId;
  const liveAttachments = React.useMemo(() => {
    const attachments: Attachment[] = [];
    const seenIds = new Set<string>();

    // Add attachments from streaming artifacts that aren't persisted elsewhere
    for (const artifact of resolvedStreamingArtifacts) {
      if (!isChatImageArtifact(artifact)) continue;
      if (!persistedAttachmentIds.has(artifact.attachment.id)) {
        attachments.push(artifact.attachment);
        seenIds.add(artifact.attachment.id);
      }
    }

    // During handoff, include attachments from the persisted message that's being suppressed
    // so they're shown exactly once in the live row instead of disappearing
    if (resolvedPersistedHandoffMessageId) {
      const persistedMessage = messages.find((m) => m.id === resolvedPersistedHandoffMessageId);
      if (persistedMessage?.attachments) {
        for (const attachment of persistedMessage.attachments) {
          // Only add if not already included from streaming artifacts
          if (!seenIds.has(attachment.id)) {
            attachments.push(attachment);
            seenIds.add(attachment.id);
          }
        }
      }
    }

    return attachments;
  }, [
    persistedAttachmentIds,
    resolvedStreamingArtifacts,
    resolvedPersistedHandoffMessageId,
    messages,
  ]);
  // While the streaming row is still mounted its live HTML cards stay exactly
  // where they appeared; the persisted copies wait hidden so the handoff is a
  // single atomic swap instead of an unmount/remount flash in two frames.
  const liveHtmlArtifacts = React.useMemo(
    () => resolvedStreamingArtifacts.filter(isChatHtmlArtifact),
    [resolvedStreamingArtifacts],
  );
  const storeUiIdsKey = listLayout?.liveUiVisualIdsKey ?? "";
  const resolvedStreamingUiVisuals = React.useMemo(() => {
    void storeUiIdsKey;
    if (!usingLiveStore) return streamingUiVisuals;
    const fromStore = liveTurnStore!.getSnapshot().streamingUiVisuals;
    return fromStore.length > 0
      ? fromStore
      : (liveTurnContext?.detachedUiVisuals ?? EMPTY_UI_VISUALS);
  }, [
    liveTurnContext?.detachedUiVisuals,
    liveTurnStore,
    storeUiIdsKey,
    streamingUiVisuals,
    usingLiveStore,
  ]);
  const streamingRowVisible = usingLiveStore
    ? Boolean(
        listLayout!.streamingRowVisibleBase ||
        liveAttachments.length > 0 ||
        liveHtmlArtifacts.length > 0 ||
        liveTurnContext?.detachedActive,
      )
    : Boolean(
        timeline ||
        liveSubagents.length > 0 ||
        streamingReasoning ||
        streamingText ||
        liveAttachments.length > 0 ||
        liveHtmlArtifacts.length > 0 ||
        streamingUiVisuals.length > 0 ||
        streamingUiDrafts.size > 0,
      );
  const htmlArtifactPlan = React.useMemo(
    () => htmlArtifactTranscriptPlan(messages, liveHtmlArtifacts, streamingRowVisible),
    [liveHtmlArtifacts, messages, streamingRowVisible],
  );
  // The plan decides which anchor owns each artifact (live copies win during
  // handoff); the owning response then places it after its tool row.
  const previousArtifactsByAnchor = React.useRef<Map<string, ChatHtmlArtifactV1[]> | undefined>(
    undefined,
  );
  const htmlArtifactsByAnchor = React.useMemo(() => {
    const entries = new Map<string, ChatHtmlArtifactV1[]>();
    for (const entry of htmlArtifactPlan) {
      const anchored = entries.get(entry.anchor) ?? [];
      anchored.push(entry.artifact);
      entries.set(entry.anchor, anchored);
    }
    return reuseUnchangedArtifactLists(previousArtifactsByAnchor.current, entries);
  }, [htmlArtifactPlan]);
  React.useEffect(() => {
    previousArtifactsByAnchor.current = htmlArtifactsByAnchor;
  }, [htmlArtifactsByAnchor]);
  const liveUiIds = React.useMemo(
    () => new Set(resolvedStreamingUiVisuals.map((visual) => visual.id)),
    [resolvedStreamingUiVisuals],
  );
  const previousUiByMessage = React.useRef<Map<string, ChatUiVisualV1[]> | undefined>(undefined);
  const uiByMessage = React.useMemo(
    () =>
      reuseUnchangedUiLists(
        previousUiByMessage.current,
        uiVisualsByMessage(messages, liveUiIds, streamingRowVisible),
      ),
    [liveUiIds, messages, streamingRowVisible],
  );
  React.useEffect(() => {
    previousUiByMessage.current = uiByMessage;
  }, [uiByMessage]);
  const onVisualPromptRef = React.useRef(onVisualPrompt);
  React.useLayoutEffect(() => {
    onVisualPromptRef.current = onVisualPrompt;
  }, [onVisualPrompt]);
  const stableVisualPrompt = React.useCallback<GuestPromptHandler>(
    (text, mediaId) => onVisualPromptRef.current?.(text, mediaId),
    [],
  );
  const mcpAppPrompt = React.useCallback(
    (text: string) => onVisualPromptRef.current?.(text, ""),
    [],
  );
  const renderVisual = React.useCallback(
    (artifact: ChatHtmlArtifactV1, placementCallId?: string, layout?: HtmlArtifactLayout) => (
      <FollowUpAwareHtmlArtifactFrame
        key={`html:${artifact.mediaId}`}
        chatId={chatId}
        artifact={artifact}
        onGuestPrompt={stableVisualPrompt}
        placementCallId={placementCallId}
        layout={layout}
      />
    ),
    [chatId, stableVisualPrompt],
  );

  const renderLiveUiVisual = React.useCallback<RenderUiVisual>(
    (visual, draft) => (
      <FollowUpAwareAidenUiBlock
        key={`ui:${visual.id}`}
        visual={visual}
        draft={draft}
        onAction={(action) => {
          if (action.kind === "send") stableVisualPrompt(action.text, visual.id);
        }}
      />
    ),
    [stableVisualPrompt],
  );
  const renderSettledUiVisual = React.useCallback(
    (visual: ChatUiVisualV1, message: ChatMessage) => (
      <FollowUpAwareAidenUiBlock
        key={`ui:${visual.id}`}
        visual={visual}
        messageId={message.id}
        attachments={message.attachments}
        onAction={(action) => {
          if (action.kind === "send") stableVisualPrompt(action.text, visual.id);
        }}
        onStateChange={(state) => scheduleUiVisualStateSave(chatId, message.id, visual.id, state)}
      />
    ),
    [chatId, stableVisualPrompt],
  );

  React.useEffect(() => {
    const captureFocusedChip = (target: EventTarget | null) => {
      const chip =
        target instanceof Element
          ? target.closest<HTMLElement>(SUBAGENT_CHIP_FOCUS_SELECTOR)
          : null;
      if (chip && transcriptRef.current?.contains(chip)) {
        chipFocusCaptureRef.current = captureSubagentChipFocus(chip);
        return;
      }
      if (
        (target === document.body || target === document.documentElement) &&
        chipFocusCaptureRef.current &&
        !chipFocusCaptureRef.current.element.isConnected
      ) {
        return;
      }
      chipFocusCaptureRef.current = null;
    };
    const onFocusIn = (event: FocusEvent) => captureFocusedChip(event.target);
    const onPointerDown = (event: PointerEvent) => {
      chipFocusCaptureRef.current = retainSubagentChipFocusAfterPointerDown(
        chipFocusCaptureRef.current,
        event.target instanceof Node ? event.target : null,
      );
    };
    document.addEventListener("focusin", onFocusIn, true);
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      document.removeEventListener("focusin", onFocusIn, true);
      document.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, []);

  React.useLayoutEffect(() => {
    const root = transcriptRef.current;
    if (!root) return;
    // Nothing to hand off while no chip owns focus or the focused chip is still
    // mounted; skip the transcript-wide query on ordinary streaming renders.
    const capture = chipFocusCaptureRef.current;
    if (!capture) return;
    if (capture.element.isConnected) return;
    const handoff = resolveSubagentChipFocusHandoff(
      chipFocusCaptureRef.current,
      document.activeElement,
      [document.body, document.documentElement],
      root.querySelectorAll<HTMLElement>(SUBAGENT_CHIP_FOCUS_SELECTOR),
    );
    if (handoff.action === "clear") {
      chipFocusCaptureRef.current = null;
      return;
    }
    if (handoff.action === "focus") {
      chipFocusCaptureRef.current = captureSubagentChipFocus(handoff.target);
      handoff.target.focus({ preventScroll: true });
    }
  });

  // Streaming frames re-render the list without changing saved messages.
  const summaryRows = React.useMemo(
    () => (forkWithSummaryEnabled ? forkSummaryRows(messages) : null),
    [forkWithSummaryEnabled, messages],
  );
  const unforkablePromptId = React.useMemo(
    () =>
      forkEnabled && !forkBeforeFirstPrompt
        ? messages.find((message) => message.role === "user")?.id
        : undefined,
    [forkBeforeFirstPrompt, forkEnabled, messages],
  );
  // The persisted copy of the reply still on screen waits until the live row
  // hands over, then takes the live row's key: one reply, settled in place.
  const settlingMessageId = streamingRowVisible ? resolvedPersistedHandoffMessageId : null;
  const settlingIndex = settlingMessageId
    ? messages.findIndex((message) => message.id === settlingMessageId)
    : -1;
  // The live row stands where its saved message will be, keyed by the message
  // it answers: the prompt it started from stays its key while steering
  // guidance or a queued prompt is saved before the handoff. A run whose
  // handoff has finished gives way to the next one.
  if (
    !streamingRowVisible ||
    (liveRunRef.current?.handoffId && liveRunRef.current.handoffId !== settlingMessageId)
  ) {
    liveRunRef.current = null;
  }
  const startedFrom = liveRunRef.current
    ? messages.find((message) => message.id === liveRunRef.current?.promptId)
    : undefined;
  // When newer messages exist below the current sliding window (`hasNewer`),
  // the active prompt at the newest edge has been evicted from view — never
  // attach the streaming reply to an unrelated older turn at `messages[last]`.
  const liveRowInWindow = streamingRowVisible && (!hasNewer || settlingIndex >= 0);
  const promptMessageForLiveRow =
    startedFrom ??
    (settlingIndex >= 0
      ? messages[settlingIndex - 1]
      : hasNewer
        ? undefined
        : messages[messages.length - 1]);
  const hasAnyStreamingText = usingLiveStore
    ? listLayout!.hasStreamingText || Boolean(liveTurnContext?.detachedActive)
    : streamingText !== null;
  const showDraftWorktreeSend =
    messages.length === 0 && !hasAnyStreamingText && Boolean(draftWorktreeSend);
  if (showDraftWorktreeSend) {
    draftPromptKeyActiveRef.current = true;
  } else if (
    draftPromptKeyActiveRef.current &&
    messages.length > 0 &&
    messages[0]?.role === "user"
  ) {
    // Hand the draft prompt's key to the persisted first user message so the
    // transcript settles in place without remounting the user's bubble.
    handedOffKeysRef.current.set(messages[0].id, "draft-prompt");
    draftPromptKeyActiveRef.current = false;
  } else if (!draftWorktreeSend) {
    draftPromptKeyActiveRef.current = false;
  }

  // Every saved row's key is settled before the live row picks its own, so the
  // two never collide in one render.
  const settledRowKeys = new Map<string, string>();
  const settledReplyKeys = new Set<string>();
  {
    let previous: ChatMessage | undefined;
    for (const message of messages) {
      if (message.id !== settlingMessageId) {
        const key = handedOffKeysRef.current.get(message.id) ?? transcriptRowKey(message, previous);
        settledRowKeys.set(message.id, key);
        if (message.role === "assistant") settledReplyKeys.add(key);
      }
      previous = message;
    }
  }
  const liveBaseKey = replyRowKey(promptMessageForLiveRow);
  let liveKey = liveBaseKey;
  if (liveRowInWindow) {
    if (!liveRunRef.current && promptMessageForLiveRow && !hasNewer) {
      liveRunRef.current = { promptId: promptMessageForLiveRow.id, handoffId: null };
    }
    if (liveRunRef.current && settlingMessageId) liveRunRef.current.handoffId = settlingMessageId;
    const held = liveKeyRef.current;
    if (held?.base === liveBaseKey && !settledReplyKeys.has(held.key)) {
      liveKey = held.key;
    } else {
      // A new reply to a prompt that already has a saved reply (a regenerated
      // answer) starts fresh instead of inheriting that reply's open sections,
      // and a saved reply that arrives without taking the live row's place (its
      // text differs from what streamed) leaves the live row a key of its own.
      for (
        let n = 1;
        settledReplyKeysRef.current.has(liveKey) || settledReplyKeys.has(liveKey);
        n += 1
      ) {
        liveKey = `${liveBaseKey}~${n}`;
      }
    }
    liveKeyRef.current = { base: liveBaseKey, key: liveKey };
    if (settlingMessageId) handedOffKeysRef.current.set(settlingMessageId, liveKey);
  } else if (!streamingRowVisible) {
    liveKeyRef.current = null;
  }

  const liveSubagentConfig = React.useMemo<LiveSubagentRenderConfig | undefined>(
    () =>
      usingLiveStore
        ? {
            chatId,
            subagentsEnabled,
            onOpenSubagent,
            workspaceId: liveTurnContext?.workspaceId,
            detachedSubagents: liveTurnContext?.detachedSubagents,
            approvals: liveTurnContext?.approvals,
            chatSubagentViews: liveTurnContext?.chatSubagentViews,
            chatSubagentEscalations: liveTurnContext?.chatSubagentEscalations,
          }
        : undefined,
    [
      chatId,
      liveTurnContext?.approvals,
      liveTurnContext?.chatSubagentEscalations,
      liveTurnContext?.chatSubagentViews,
      liveTurnContext?.detachedSubagents,
      liveTurnContext?.workspaceId,
      onOpenSubagent,
      subagentsEnabled,
      usingLiveStore,
    ],
  );
  const storeSubagentIdsKey = listLayout?.liveSubagentRunIdsKey ?? "";
  const liveSubagentRunIds = React.useMemo(() => {
    if (!streamingRowVisible) return EMPTY_STRING_ARRAY;
    if (usingLiveStore) {
      return storeSubagentIdsKey ? storeSubagentIdsKey.split("\0") : EMPTY_STRING_ARRAY;
    }
    return liveSubagents.length > 0 ? liveSubagents.map((run) => run.runId) : EMPTY_STRING_ARRAY;
  }, [liveSubagents, storeSubagentIdsKey, streamingRowVisible, usingLiveStore]);

  const liveRow = liveRowInWindow ? (
    usingLiveStore ? (
      <SettledMessageRow
        key={liveKey}
        imageScope={`${chatId}:${liveKey}`}
        workDetails={workDetails}
        retainWorkDetails={
          collapseTiming === "next-input" &&
          (settlingIndex < 0 || settlingIndex >= latestExchangeStart)
        }
        message={settlingIndex >= 0 ? messages[settlingIndex] : undefined}
        liveActive
        liveTurnStore={liveTurnStore}
        liveTurnContext={liveTurnContext}
        persistedAttachmentIds={persistedAttachmentIds}
        liveSubagentConfig={liveSubagentConfig}
        replayedTextLength={replayedTextLength}
        onStreamHandoffComplete={onStreamHandoffComplete}
        visuals={htmlArtifactsByAnchor.get("streaming")}
        renderVisual={renderVisual}
        renderLiveUiVisual={renderLiveUiVisual}
        chatId={chatId}
        subagentsEnabled={subagentsEnabled}
        onOpenSubagent={onOpenSubagent}
      />
    ) : (
      <SettledMessageRow
        key={liveKey}
        imageScope={`${chatId}:${liveKey}`}
        workDetails={workDetails}
        retainWorkDetails={
          collapseTiming === "next-input" &&
          (settlingIndex < 0 || settlingIndex >= latestExchangeStart)
        }
        live={{
          content: streamingText ?? "",
          replayedTextLength,
          timeline,
          reasoning: streamingReasoning,
          attachments: liveAttachments,
          subagentChips:
            subagentsEnabled && liveSubagents.length > 0 ? (
              <SubagentChips runs={liveSubagents} chatId={chatId} onOpen={onOpenSubagent} />
            ) : undefined,
          streamComplete,
          onStreamHandoffComplete,
          visuals: htmlArtifactsByAnchor.get("streaming"),
          visualPlacements: streamingArtifactPlacements,
          imagePlacements: streamingArtifactPlacements,
          wideVisuals: streamingWideVisuals,
          visualDrafts: streamingVisualDrafts,
          renderVisual,
          uiVisuals: streamingUiVisuals,
          uiDrafts: streamingUiDrafts,
          renderUiVisual: renderLiveUiVisual,
        }}
        chatId={chatId}
        subagentsEnabled={subagentsEnabled}
        onOpenSubagent={onOpenSubagent}
      />
    )
  ) : null;

  React.useLayoutEffect(() => {
    settledReplyKeysRef.current = settledReplyKeys;
  });

  React.useLayoutEffect(() => {
    if (!isBrowser || effectiveStartIndex === 0) return;
    const transcriptEl = transcriptRef.current;
    const scrollContent =
      transcriptEl?.closest<HTMLElement>("[data-scroll-content]") ?? transcriptEl;
    if (!scrollContent) return;
    const onFlush = () => flushAllMessages(false);
    scrollContent.addEventListener(CHAT_TRANSCRIPT_FLUSH_EVENT, onFlush);
    return () => scrollContent.removeEventListener(CHAT_TRANSCRIPT_FLUSH_EVENT, onFlush);
  }, [effectiveStartIndex, flushAllMessages, isBrowser]);

  const onLoadOlderRef = React.useRef(onLoadOlder);
  const onLoadNewerRef = React.useRef(onLoadNewer);
  const onJumpToOldestRef = React.useRef(onJumpToOldest);
  const onJumpToNewestRef = React.useRef(onJumpToNewest);
  React.useLayoutEffect(() => {
    onLoadOlderRef.current = onLoadOlder;
    onLoadNewerRef.current = onLoadNewer;
    onJumpToOldestRef.current = onJumpToOldest;
    onJumpToNewestRef.current = onJumpToNewest;
  }, [onJumpToNewest, onJumpToOldest, onLoadNewer, onLoadOlder]);

  React.useEffect(() => {
    if (!isBrowser || (effectiveStartIndex === 0 && !hasOlder && !hasNewer)) return;
    const scroller = transcriptRef.current?.closest<HTMLElement>("[data-scroll-top]");
    if (!scroller) return;
    const onScroll = () => {
      const scrollable = scroller.scrollHeight > scroller.clientHeight + 2;
      if (!scrollable) return;
      const pinnedBottom = scroller.scrollTop >= scroller.scrollHeight - scroller.clientHeight - 2;
      if (!pinnedBottom && scroller.scrollTop <= TOP_FLUSH_THRESHOLD_PX) {
        if (effectiveStartIndex > 0) {
          flushAllMessages(false);
        } else if (hasOlder && onLoadOlderRef.current) {
          onLoadOlderRef.current();
        }
      } else if (
        hasNewer &&
        onLoadNewerRef.current &&
        scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <=
          BOTTOM_LOAD_THRESHOLD_PX
      ) {
        onLoadNewerRef.current();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        (event.key !== "Home" && event.key !== "End") ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey ||
        event.shiftKey
      ) {
        return;
      }
      const target = event.target;
      if (target instanceof HTMLElement) {
        if (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/u.test(target.tagName)) return;
        if (!scroller.contains(target) && target !== document.body) return;
      }
      if (event.key === "Home") {
        if (hasOlder && onJumpToOldestRef.current) {
          skipNextAnchorRef.current = true;
          pendingEdgeScrollRef.current = "top";
          scroller.scrollTop = 0;
          onJumpToOldestRef.current();
        } else if (effectiveStartIndex > 0) {
          flushAllMessages(true);
          scroller.scrollTop = 0;
        }
      } else if (event.key === "End" && hasNewer && onJumpToNewestRef.current) {
        skipNextAnchorRef.current = true;
        pendingEdgeScrollRef.current = "bottom";
        scroller.scrollTop = scroller.scrollHeight;
        onJumpToNewestRef.current();
      }
    };
    scroller.addEventListener("scroll", onScroll, { passive: true });
    document.addEventListener("keydown", onKeyDown);
    return () => {
      scroller.removeEventListener("scroll", onScroll);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [effectiveStartIndex, flushAllMessages, hasNewer, hasOlder, isBrowser]);

  React.useLayoutEffect(() => {
    const pendingEdge = pendingEdgeScrollRef.current;
    if (!pendingEdge) return;
    const scroller = transcriptRef.current?.closest<HTMLElement>("[data-scroll-top]");
    if (!scroller) return;
    if (pendingEdge === "top" && !hasOlder) {
      scroller.scrollTop = 0;
      pendingEdgeScrollRef.current = null;
    } else if (pendingEdge === "bottom" && !hasNewer) {
      scroller.scrollTop = scroller.scrollHeight;
      pendingEdgeScrollRef.current = null;
    }
  }, [hasNewer, hasOlder, messages]);

  React.useEffect(() => {
    if (!isBrowser || effectiveStartIndex === 0) return;
    const scheduleNextSlice = () => {
      React.startTransition(() => {
        setMountWindow((current) => {
          if (current.chatId !== chatId || current.startIndex <= 0) return current;
          const nextStart = Math.max(0, current.startIndex - PROGRESSIVE_MOUNT_SLICE_SIZE);
          return { ...current, startIndex: nextStart };
        });
      });
    };
    if (typeof window.requestIdleCallback === "function") {
      const handle = window.requestIdleCallback(scheduleNextSlice, { timeout: 200 });
      return () => {
        if (typeof window.cancelIdleCallback === "function") {
          window.cancelIdleCallback(handle);
        }
      };
    }
    const timer = window.setTimeout(scheduleNextSlice, 16);
    return () => window.clearTimeout(timer);
  }, [chatId, effectiveStartIndex, isBrowser]);

  const [quoteToolbarActive, setQuoteToolbarActive] = React.useState(false);
  React.useEffect(() => {
    if (quoteToolbarActive) return;
    return subscribeDocumentSelectionChange(() => {
      if (typeof window !== "undefined" && !window.getSelection()?.isCollapsed) {
        setQuoteToolbarActive(true);
      }
    });
  }, [quoteToolbarActive]);

  const handleQuoteSelection = React.useCallback(
    (quote: TextQuoteInput) => {
      const recipient = textQuoteDelivery.captureByChat(chatId);
      if (!recipient?.deliver(quote)) {
        toast.info(TEXT_QUOTE_UNAVAILABLE);
      }
    },
    [chatId],
  );
  const resolveTranscriptQuoteSource = React.useCallback((range: Range): TextQuoteSource | null => {
    const startEl =
      range.startContainer.nodeType === 1
        ? (range.startContainer as Element)
        : range.startContainer.parentElement;
    const endEl =
      range.endContainer.nodeType === 1
        ? (range.endContainer as Element)
        : range.endContainer.parentElement;
    const startRow = startEl?.closest<HTMLElement>("[data-quote-role]") ?? null;
    const endRow = endEl?.closest<HTMLElement>("[data-quote-role]") ?? null;
    if (!startRow || startRow !== endRow) return null;
    const role = startRow.dataset.quoteRole;
    if (role !== "assistant" && role !== "user") return null;
    return {
      kind: "message",
      role,
      ...(startRow.dataset.quoteMessageId ? { messageId: startRow.dataset.quoteMessageId } : {}),
    };
  }, []);
  const handleTranscriptContextMenu = React.useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      if (!event.defaultPrevented) forkMenuHandlerRef.current?.openFromEvent(event);
    },
    [],
  );
  const handleTranscriptKeyDown = React.useCallback(
    (event: React.KeyboardEvent<HTMLDivElement>) => {
      if (
        !event.defaultPrevented &&
        event.target instanceof Element &&
        event.target.closest("[data-fork-message-id]")
      ) {
        openContextMenuFromKeyboard(event);
      }
    },
    [],
  );

  return (
    <MessageAttachmentPreviewProvider>
      <VisualFollowUpBusyContext.Provider value={visualFollowUpBusy}>
        <McpAppsTranscriptProvider
          chatId={chatId}
          onPrompt={onVisualPrompt ? mcpAppPrompt : undefined}
          followUpBusy={visualFollowUpBusy}
        >
          <ForkDisabledReasonContext.Provider value={forkDisabledReason}>
            <PrependScrollAnchor
              chatId={chatId}
              startIndex={effectiveStartIndex}
              firstMessageId={messages[0]?.id}
              messages={messages}
              transcriptRef={transcriptRef}
              skipNextAnchorRef={skipNextAnchorRef}
            />
            <div
              ref={transcriptRef}
              onContextMenu={handleTranscriptContextMenu}
              onKeyDown={forkEnabled ? handleTranscriptKeyDown : undefined}
              className={
                compact
                  ? "flex flex-col gap-4 px-4 py-4"
                  : "aiden-dock-inset chat-content-column flex flex-col gap-5 py-6"
              }
              data-subagent-chip-focus-scope="true"
              // Chat text is data, never instructions: Aiden Live sees only how many messages there are.
              data-live-content="chat"
              data-draft-worktree-send={
                showDraftWorktreeSend ? draftWorktreeSend!.view.status : undefined
              }
            >
              <SettledTranscript
                chatId={chatId}
                leadChatLabel={leadChatLabel}
                messages={messages}
                startIndex={effectiveStartIndex}
                workDetails={workDetails}
                collapseTiming={collapseTiming}
                latestExchangeStart={latestExchangeStart}
                showDraftWorktreeSend={showDraftWorktreeSend}
                draftWorktreeSend={draftWorktreeSend}
                draftWorktreeGrabbedElements={draftWorktreeGrabbedElements}
                workspaceId={liveTurnContext?.workspaceId}
                onOpenSubagent={onOpenSubagent}
                subagentsEnabled={subagentsEnabled}
                backgroundSubagents={backgroundSubagents}
                storedImageActions={storedImageActions}
                forkEnabled={forkEnabled}
                unforkablePromptId={unforkablePromptId}
                summaryRows={summaryRows}
                stableOnFork={stableOnFork}
                stableOnForkWithSummary={stableOnForkWithSummary}
                forkSummary={forkSummary}
                readAloudMessageId={readAloudMessageId}
                readAloud={readAloud}
                failureActions={failureActions}
                htmlArtifactsByAnchor={htmlArtifactsByAnchor}
                renderVisual={renderVisual}
                uiByMessage={uiByMessage}
                renderSettledUiVisual={renderSettledUiVisual}
                interruptedReply={interruptedReply}
                settlingMessageId={settlingMessageId}
                settledRowKeys={settledRowKeys}
                liveRow={liveRow}
                streamingRowVisible={liveRowInWindow}
                settlingIndex={settlingIndex}
                liveSubagentRunIds={liveSubagentRunIds}
              />

              <LiveTurnSlot
                liveTurnStore={liveTurnStore}
                liveTurnContext={liveTurnContext}
                agentActivity={agentActivity}
                hasStreamingText={streamingText !== null}
                suppressLiveActivity={hasNewer && settlingIndex < 0}
                error={error}
                showDraftWorktreeSend={showDraftWorktreeSend}
                draftWorktreeSend={draftWorktreeSend}
                onRetryUsageLimit={onRetryUsageLimit}
              />
            </div>
            {quoteToolbarActive ? (
              <React.Suspense fallback={null}>
                <LazySelectionQuoteToolbar
                  containerRef={transcriptRef}
                  resolveSource={resolveTranscriptQuoteSource}
                  onQuote={handleQuoteSelection}
                />
              </React.Suspense>
            ) : null}
            <DelegatedForkContextMenu
              enabled={forkEnabled}
              transcriptRef={transcriptRef}
              handlerRef={forkMenuHandlerRef}
              onFork={stableOnFork}
              onForkWithSummary={forkWithSummaryEnabled ? stableOnForkWithSummary : undefined}
              onQuote={handleQuoteSelection}
            />
          </ForkDisabledReasonContext.Provider>
        </McpAppsTranscriptProvider>
      </VisualFollowUpBusyContext.Provider>
    </MessageAttachmentPreviewProvider>
  );
});

interface SettledTranscriptProps {
  chatId: string;
  leadChatLabel?: string;
  messages: ChatMessage[];
  startIndex: number;
  workDetails: WorkDetailsMode;
  collapseTiming: ReturnType<typeof useAppearancePreference<"workDetailsCollapseTiming">>;
  latestExchangeStart: number;
  showDraftWorktreeSend: boolean;
  draftWorktreeSend?: ActiveWorktreeSend;
  draftWorktreeGrabbedElements?: readonly GrabbedElementContextV1[];
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  subagentsEnabled: boolean;
  backgroundSubagents?: readonly SubagentRunSnapshot[];
  storedImageActions: boolean;
  forkEnabled: boolean;
  unforkablePromptId?: string;
  summaryRows: ReadonlySet<string> | null;
  stableOnFork: (messageId: string, position: ChatForkPosition) => void;
  stableOnForkWithSummary: (messageId: string, position: ChatForkPosition) => void;
  forkSummary?: { afterMessageId: string; node: React.ReactNode };
  readAloudMessageId?: string;
  readAloud?: ReadAloudActionProps;
  failureActions?: ProviderFailureActions & { messageId: string };
  htmlArtifactsByAnchor: Map<string, ChatHtmlArtifactV1[]>;
  renderVisual: RenderVisual;
  uiByMessage: Map<string, ChatUiVisualV1[]>;
  renderSettledUiVisual: (visual: ChatUiVisualV1, message: ChatMessage) => React.ReactNode;
  interruptedReply?: InterruptedReplyActions;
  settlingMessageId: string | null;
  settledRowKeys: ReadonlyMap<string, string>;
  liveRow: React.ReactNode;
  streamingRowVisible: boolean;
  settlingIndex: number;
  liveSubagentRunIds: readonly string[];
  workspaceId?: string;
}

const SettledTranscript = React.memo(function SettledTranscript({
  chatId,
  leadChatLabel,
  messages,
  startIndex,
  workDetails,
  collapseTiming,
  latestExchangeStart,
  showDraftWorktreeSend,
  draftWorktreeSend,
  draftWorktreeGrabbedElements,
  onOpenSubagent,
  subagentsEnabled,
  backgroundSubagents,
  storedImageActions,
  forkEnabled,
  unforkablePromptId,
  summaryRows,
  stableOnFork,
  stableOnForkWithSummary,
  forkSummary,
  readAloudMessageId,
  readAloud,
  failureActions,
  htmlArtifactsByAnchor,
  renderVisual,
  uiByMessage,
  renderSettledUiVisual,
  interruptedReply,
  settlingMessageId,
  settledRowKeys,
  liveRow,
  streamingRowVisible,
  settlingIndex,
  liveSubagentRunIds,
  workspaceId,
}: SettledTranscriptProps) {
  const transcriptRows: React.ReactNode[] = [];

  if (showDraftWorktreeSend && draftWorktreeSend) {
    const pendingMessage: ChatMessage = {
      id: "draft-prompt",
      role: "user",
      content: draftWorktreeSend.text,
      attachments:
        draftWorktreeSend.attachments.length > 0 ? [...draftWorktreeSend.attachments] : undefined,
      ...(draftWorktreeGrabbedElements?.length
        ? { grabbedElements: [...draftWorktreeGrabbedElements] }
        : {}),
      ...(draftWorktreeSend.inputSource ? { inputSource: draftWorktreeSend.inputSource } : {}),
      createdAt: 0,
    };
    transcriptRows.push(
      <SettledMessageRow
        key="draft-prompt"
        imageScope={`${chatId}:draft-prompt`}
        workDetails={workDetails}
        retainWorkDetails={false}
        chatId={chatId}
        deferOffscreenLayout={false}
        message={pendingMessage}
        subagentsEnabled={false}
        onOpenSubagent={onOpenSubagent}
        storedImageActions={storedImageActions}
      />,
    );
  }

  for (let messageIndex = startIndex; messageIndex < messages.length; messageIndex += 1) {
    const message = messages[messageIndex]!;
    if (message.id === settlingMessageId) {
      transcriptRows.push(liveRow);
      continue;
    }
    const rowKey = settledRowKeys.get(message.id);
    transcriptRows.push(
      <SettledMessageRow
        key={rowKey}
        imageScope={`${chatId}:${rowKey}`}
        leadChatLabel={leadChatLabel}
        workDetails={workDetails}
        retainWorkDetails={collapseTiming === "next-input" && messageIndex >= latestExchangeStart}
        chatId={chatId}
        deferOffscreenLayout={messageIndex < messages.length - 32}
        message={message}
        readAloud={readAloudMessageId === message.id ? readAloud : undefined}
        failureActions={failureActions?.messageId === message.id ? failureActions : undefined}
        subagentsEnabled={subagentsEnabled}
        subagentRuns={
          message.subagents && backgroundSubagents?.length ? backgroundSubagents : undefined
        }
        onOpenSubagent={onOpenSubagent}
        onFork={forkEnabled && message.id !== unforkablePromptId ? stableOnFork : undefined}
        onForkWithSummary={summaryRows?.has(message.id) ? stableOnForkWithSummary : undefined}
        visuals={htmlArtifactsByAnchor.get(`message:${message.id}`)}
        renderVisual={renderVisual}
        uiVisuals={uiByMessage.get(message.id)}
        renderSettledUiVisual={renderSettledUiVisual}
        storedImageActions={storedImageActions}
        workspaceId={workspaceId}
      />,
    );
    if (forkSummary?.afterMessageId === message.id) {
      transcriptRows.push(<React.Fragment key="fork-summary">{forkSummary.node}</React.Fragment>);
    }
  }

  if (streamingRowVisible && settlingIndex < 0) transcriptRows.push(liveRow);
  if (subagentsEnabled && backgroundSubagents && backgroundSubagents.length > 0) {
    const referencedRunIds = new Set<string>();
    for (const message of messages) {
      for (const runId of message.subagents?.runIds ?? []) referencedRunIds.add(runId);
    }
    if (streamingRowVisible) {
      for (const runId of liveSubagentRunIds) referencedRunIds.add(runId);
    }
    const byGeneration = new Map<string, SubagentRunSnapshot[]>();
    for (const snapshot of backgroundSubagents) {
      if (referencedRunIds.has(snapshot.runId)) continue;
      const list = byGeneration.get(snapshot.generationId) ?? [];
      list.push(snapshot);
      byGeneration.set(snapshot.generationId, list);
    }
    for (const [generationId, runs] of byGeneration) {
      transcriptRows.push(
        <SubagentChips
          key={`bg-subagents:${generationId}`}
          runs={runs}
          postTurn={!streamingRowVisible}
          onOpen={onOpenSubagent}
        />,
      );
    }
  }
  if (interruptedReply && !streamingRowVisible) {
    transcriptRows.push(
      <InterruptedReplyCallout key="interrupted-reply" actions={interruptedReply} />,
    );
  }
  return <>{transcriptRows}</>;
});

const LiveTurnSlot = React.memo(function LiveTurnSlot({
  liveTurnStore,
  liveTurnContext,
  agentActivity: agentActivityProp,
  hasStreamingText: hasStreamingTextProp,
  suppressLiveActivity = false,
  error: errorProp,
  showDraftWorktreeSend,
  draftWorktreeSend,
  onRetryUsageLimit,
}: {
  liveTurnStore?: LiveTurnStore;
  liveTurnContext?: LiveTurnMessageListContext;
  agentActivity: AgentActivity | null;
  hasStreamingText: boolean;
  suppressLiveActivity?: boolean;
  error: string | null;
  showDraftWorktreeSend: boolean;
  draftWorktreeSend?: ActiveWorktreeSend;
  onRetryUsageLimit?: () => void;
}) {
  const storeLive = useLiveTurnSnapshot(liveTurnStore);
  const usageLimitNow = useUsageLimitNow(liveTurnContext?.usageLimitWait ?? undefined);
  const [modelCallRetryNow, setModelCallRetryNow] = React.useState(() => Date.now());
  const modelCallRetry = storeLive?.modelCallRetry ?? null;
  React.useEffect(() => {
    if (!modelCallRetry) return;
    setModelCallRetryNow(Date.now());
    const timer = window.setInterval(() => setModelCallRetryNow(Date.now()), 1_000);
    return () => window.clearInterval(timer);
  }, [modelCallRetry]);

  const notifyContentGrew = useScrollAreaContentGrowth();

  let agentActivity = agentActivityProp;
  let reserve = hasStreamingTextProp;
  let error = errorProp;
  let growthSignal: readonly unknown[] | null = null;

  if (storeLive) {
    const displayedStreamingText =
      storeLive.streamingText ?? liveTurnContext?.detachedContent ?? null;
    const displayedStreamingReasoning =
      storeLive.streamingReasoning ??
      (liveTurnContext?.detachedReasoning?.trim() ? liveTurnContext.detachedReasoning : null);
    const displayedGenerationTimeline =
      storeLive.generationTimeline ?? liveTurnContext?.detachedTimeline ?? null;
    const activeStep = latestActiveAgentStep(displayedGenerationTimeline);
    const toolActivity: ToolActivity | null = activeStep
      ? { state: "running", label: activeStep.label, toolName: activeStep.toolName }
      : null;
    const baseActivity = resolveAgentActivity({
      isStarting: storeLive.isStartingGeneration,
      isStopping: storeLive.isStoppingGeneration,
      isModelLoading: storeLive.isModelLoading,
      usageLimitWait: liveTurnContext?.usageLimitWait ?? null,
      streamingText:
        storeLive.canStopGeneration ||
        storeLive.isStoppingGeneration ||
        liveTurnContext?.detachedDraining
          ? displayedStreamingText
          : null,
      textStreaming: storeLive.textStreaming,
      pendingApproval: Boolean(liveTurnContext?.pendingApproval),
      toolActivity,
      modelCallRetry,
      now: liveTurnContext?.usageLimitWait ? usageLimitNow : modelCallRetryNow,
    });
    const streamComplete =
      storeLive.streamComplete || Boolean(liveTurnContext?.detachedStreamComplete);
    const visualizingLive =
      (hasActiveToolStep(displayedGenerationTimeline, RENDER_ARTIFACT_TOOL_NAME) ||
        hasActiveToolStep(displayedGenerationTimeline, RENDER_UI_TOOL_NAME)) &&
      !streamComplete &&
      !liveTurnContext?.detachedActive;
    const timelineActivity =
      visualizingLive && baseActivity?.phase !== "waiting" && baseActivity?.phase !== "stopping"
        ? { phase: "visualizing" as const, label: "Visualizing", mark: "scan-grid" as const }
        : baseActivity;
    const chronologicalLiveRows = resolveCachedLiveRows(
      displayedStreamingText ?? "",
      displayedGenerationTimeline,
      displayedStreamingReasoning ?? "",
    );
    agentActivity = resolveVisibleAgentActivity(
      timelineActivity,
      livePresentationActivityVisibility(chronologicalLiveRows),
    );
    reserve = displayedStreamingText !== null;
    error = storeLive.error ?? errorProp ?? null;
    growthSignal = [
      displayedStreamingReasoning !== null,
      displayedGenerationTimeline?.steps.length ?? 0,
      streamComplete,
      agentActivity?.phase ?? null,
      storeLive.streamingArtifacts.length,
      error,
    ];
  }

  const prevGrowthRef = React.useRef<readonly unknown[] | null>(null);
  React.useLayoutEffect(() => {
    if (!growthSignal) {
      prevGrowthRef.current = null;
      return;
    }
    const prev = prevGrowthRef.current;
    prevGrowthRef.current = growthSignal;
    if (!prev) return;
    for (let i = 0; i < growthSignal.length; i += 1) {
      if (!Object.is(prev[i], growthSignal[i])) {
        notifyContentGrew?.();
        break;
      }
    }
  });

  return (
    <>
      {showDraftWorktreeSend && draftWorktreeSend ? (
        <DraftWorktreeSendStatus
          view={draftWorktreeSend.view}
          onDecide={draftWorktreeSend.decide}
        />
      ) : suppressLiveActivity ? null : (
        <AgentActivityTransition
          activity={agentActivity}
          // A reply still arriving keeps the line's place while a tool or reasoning row
          // owns the phase, so each hand-off between steps leaves the transcript's height alone.
          reserve={reserve}
          onRetryUsageLimit={onRetryUsageLimit}
        />
      )}

      <EventPresence present={Boolean(error)}>
        {error ? (
          <Callout color="red" role="alert" aria-atomic="true">
            <Text variant="small-strong" color="red">
              Generation failed
            </Text>
            <Text variant="small" color="secondary" className="mt-0.5 block">
              {error}
            </Text>
          </Callout>
        ) : null}
      </EventPresence>
    </>
  );
});

function AgentActivityTransition({
  activity,
  reserve,
  onRetryUsageLimit,
}: {
  activity: AgentActivity | null;
  /** Hold the line's height while there is nothing to say. */
  reserve: boolean;
  onRetryUsageLimit?: () => void;
}) {
  const [current, setCurrent] = React.useState(activity);
  const activityRef = React.useRef(activity);
  React.useInsertionEffect(() => {
    activityRef.current = activity;
  }, [activity]);
  React.useEffect(() => {
    const nextActivity = activityRef.current;
    if (
      current?.phase === nextActivity?.phase &&
      current?.label === nextActivity?.label &&
      current?.canRetryNow === nextActivity?.canRetryNow
    )
      return;
    const delay = activityPresentationDelay(
      current,
      nextActivity,
      document.documentElement.dataset.reduceMotion === "true",
    );
    if (!delay) {
      setCurrent(nextActivity);
      return;
    }
    const timer = window.setTimeout(() => setCurrent(nextActivity), delay);
    return () => window.clearTimeout(timer);
  }, [activity?.phase, activity?.label, activity?.mark, activity?.canRetryNow, current]);

  if (!current && !reserve) return null;
  const retry = current?.phase === "limited" && current.canRetryNow && onRetryUsageLimit;
  const shimmer =
    current?.phase === "thinking" ||
    current?.phase === "loading" ||
    current?.phase === "visualizing";
  return (
    // One fixed-height slot: the label swaps on presentation timers, and a
    // wrapping label, or a line that came and went with each step, would move
    // the bottom edge the transcript follows.
    <div
      className={cn("flex items-center", current?.phase === "limited" ? "h-7" : "h-6")}
      data-agent-activity-slot=""
    >
      {current ? (
        <div
          role="status"
          aria-live="polite"
          className="agent-activity-layer agent-event-in flex w-fit max-w-full items-center gap-2"
          data-agent-activity={current.phase}
        >
          <AidenActivityMark mark={current.mark} size={20} className="shrink-0 text-primary" />
          <Text
            variant="small"
            color="secondary"
            title={current.label}
            ref={shimmer ? pauseWhenUnseen : undefined}
            className={shimmer ? "agent-thinking-shimmer min-w-0 truncate" : "min-w-0 truncate"}
          >
            {current.label}
          </Text>
          {retry ? (
            <Button
              variant="transparent"
              size="small"
              className="-my-0.5 shrink-0"
              onClick={onRetryUsageLimit}
            >
              Retry now
            </Button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
