import * as React from "react";
import { ChevronDown, ChevronUp } from "lucide-react";
import { Button, Callout, Text } from "./ui-core";
import { cn } from "../lib/ui-utils";
import { SafeMessageBubble } from "./message-bubble";
import { AssistantBubble, extractFinalAnswer } from "./assistant-bubble";
import { prewarmSettledMarkdown } from "./markdown";
import { MessageAttachmentPreviewProvider, type MessageImageActions } from "./message-attachments";
import { AgentNoticeCard } from "./agent-notice-card";
import { AskUserQuestionRecap } from "./ask-user-question-recap";
import { BrowserRecordingCard } from "./browser-recording-card";
import { ImageScanPlaceholder, useImageGenerationSlots } from "./image-generation-placeholder";
import { WebExtractRecap } from "./web-extract-recap";
import { DraftWorktreeSendStatus } from "./draft-worktree-send-view";
import {
  DelegatedForkContextMenu,
  ForkDisabledReasonContext,
  type DelegatedForkMenuHandle,
  type MessageForkAction,
} from "./fork-message-button";
import { openContextMenuFromKeyboard } from "../lib/keyboard-context-menu";
import { McpAppSlot, McpAppsTranscriptProvider } from "./mcp-app-frame";
import { TurnFooter } from "./turn-footer";
import {
  FollowUpAwareAidenUiBlock,
  FollowUpAwareHtmlArtifactDraftFrame,
  FollowUpAwareHtmlArtifactFrame,
  InterruptedReplyCallout,
  ProviderFailureCallout,
  VisualFollowUpBusyContext,
  scheduleUiVisualStateSave,
  type InterruptedReplyActions,
  type LiveTurnMessageListContext,
  type ProviderFailureActions,
} from "./message-list";
import { turnFooterItems } from "../shared/assistant-turn-stats";
import { attachmentsShownWithVisuals } from "../shared/visual-snapshots";
import { hasOpenOverlayLayer } from "../lib/layer-stack";
import {
  isExtractionStep,
  isQuestionnaireStep,
  isRecordingStep,
} from "../lib/assistant-message-presentation";
import {
  LiveTurnStore,
  useLiveTurnListLayout,
  useLiveTurnPhase,
  useLiveTurnSnapshot,
} from "../lib/live-turn-store";
import { resolveAgentActivity, type AgentActivity, type ToolActivity } from "../lib/agent-activity";
import { useUsageLimitNow } from "../lib/use-usage-limit-wait";
import {
  buildTurnCards,
  computeVisibleDotWindow,
  createInitialWheelGestureState,
  decideWheelTurnStep,
  normalizeWheelDelta,
  WHEEL_MIN_DELTA_PX,
  type TurnCard,
  type TurnDotKind,
  type WheelGestureState,
} from "../lib/turn-deck";
import { deriveTurnOutcomes } from "../lib/turn-outcomes";
import { mergeSubagentSnapshots } from "../lib/subagent-view-state";
import {
  isToolStep,
  isTerminalAgentStep,
  latestActiveAgentStep,
} from "../shared/generation-timeline";
import type { GuestPromptHandler } from "../lib/html-artifact-preview-cache";
import { isChatHtmlArtifact, isChatImageArtifact } from "../shared/chat-artifacts";
import type { ActiveWorktreeSend } from "../lib/draft-worktree-send";
import type { Attachment, ChatMessage } from "../lib/types";
import type { GrabbedElementContextV1 } from "../shared/browser-element-grab";
import type { ChatForkPosition } from "../shared/chat-copy-contract";
import type { ReadAloudActionProps } from "./read-aloud-button";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";

const LazyAppControlsPanel = React.lazy(() =>
  import("./app-controls-panel").then((module) => ({ default: module.AppControlsPanel })),
);

export interface TurnDeckProps {
  chatId: string;
  leadChatLabel?: string;
  messages: ChatMessage[];
  liveTurnStore?: LiveTurnStore;
  liveTurnContext?: LiveTurnMessageListContext;
  onStreamHandoffComplete?: () => void;
  backgroundSubagents?: readonly SubagentRunSnapshot[];
  subagentsEnabled: boolean;
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  onRetryUsageLimit?: () => void;
  error?: string | null;
  readAloudMessageId?: string;
  readAloud?: ReadAloudActionProps;
  failureActions?: ProviderFailureActions & { messageId: string };
  interruptedReply?: InterruptedReplyActions;
  onFork?: (messageId: string, position: ChatForkPosition) => void;
  forkDisabledReason?: string | null;
  onForkWithSummary?: (messageId: string, position: ChatForkPosition) => void;
  forkSummary?: { afterMessageId: string; node: React.ReactNode };
  storedImageActions?: boolean;
  draftWorktreeSend?: ActiveWorktreeSend;
  draftWorktreeGrabbedElements?: readonly GrabbedElementContextV1[];
  onVisualPrompt?: GuestPromptHandler;
  visualFollowUpBusy?: boolean;
  /** External turn jump (e.g. from TurnDeck-aware ⌘F Find in chat). */
  jumpToTurn?: { index: number; nonce: number } | null;
  compact?: boolean;
}

const HOVER_SCRUB_INTENT_MS = 45;
const TOUCH_SWIPE_THRESHOLD_PX = 36;
const TOOLTIP_ESTIMATED_HEIGHT_PX = 84;
const IDLE_LIVE_TURN_STORE = new LiveTurnStore();
const EMPTY_IMAGE_PLACEMENTS: ReadonlyMap<string, string> = new Map();

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return (
    tag === "INPUT" ||
    tag === "TEXTAREA" ||
    tag === "SELECT" ||
    target.isContentEditable ||
    Boolean(target.closest('[role="textbox"], [role="combobox"], [role="listbox"]'))
  );
}

/**
 * Find the nearest vertically scrollable descendant inside `boundary`.
 * Fast-paths `[data-bubble-scroll]` before touching `getComputedStyle`, avoiding
 * 120Hz style recalc during trackpad scrolling.
 */
function resolveVerticalScroller(
  target: EventTarget | null,
  boundary: HTMLElement,
): HTMLElement | null {
  let node = target instanceof Element ? target : null;
  while (node && node !== boundary) {
    if (node instanceof HTMLElement) {
      if (node.hasAttribute("data-bubble-scroll")) {
        return node.scrollHeight > node.clientHeight + 2 ? node : null;
      }
      if (node.scrollHeight > node.clientHeight + 2) {
        const overflowY = getComputedStyle(node).overflowY;
        if (overflowY === "auto" || overflowY === "scroll") {
          return node;
        }
      }
    }
    node = node.parentElement;
  }
  return null;
}

function readVerticalScrollState(
  scroller: HTMLElement | null,
): { canScrollUp: boolean; canScrollDown: boolean } | null {
  if (!scroller || !scroller.isConnected) return null;
  if (scroller.scrollHeight <= scroller.clientHeight + 2) return null;
  return {
    canScrollUp: scroller.scrollTop > 1,
    canScrollDown: scroller.scrollTop + scroller.clientHeight < scroller.scrollHeight - 2,
  };
}

function dotToneClass(kind: TurnDotKind, active: boolean): string {
  if (active) return "bg-accent";
  if (kind === "live") return "bg-support-warning";
  if (kind === "issue") return "bg-status-red";
  if (kind === "diff") return "bg-support-green";
  if (kind === "media") return "bg-accent/70";
  return "bg-tertiary/45";
}

function settledFooterNode(message: ChatMessage): React.ReactNode {
  const items = turnFooterItems(message);
  if (!items.length) return undefined;
  return <TurnFooter items={items} />;
}

/**
 * Isolated left-edge hover-scrub dot rail. Owns `hoveredDot`, `frozenRailAnchor`,
 * and scrub intent timers locally so crossing dots NEVER re-renders the active
 * turn card, Markdown, or OutcomeShelf. Uses `offsetTop` + compositor-only
 * `translate3d` for the tooltip (zero `getBoundingClientRect()` per dot).
 */
const TurnScrubberRail = React.memo(function TurnScrubberRail({
  cards,
  safeIndex,
  onSelectTurn,
  clearHoverRef,
}: {
  cards: readonly TurnCard[];
  safeIndex: number;
  onSelectTurn: (index: number) => void;
  clearHoverRef: React.RefObject<(() => void) | null>;
}) {
  const [hoveredDot, setHoveredDot] = React.useState<{
    index: number;
    top: number;
    railHeight: number;
  } | null>(null);
  const [frozenRailAnchor, setFrozenRailAnchor] = React.useState<number | null>(null);

  const navRef = React.useRef<HTMLElement | null>(null);
  const railHeightRef = React.useRef(600);
  const hoverTimerRef = React.useRef<number | null>(null);
  const lastPointerPosRef = React.useRef<{ x: number; y: number } | null>(null);

  const clearHover = React.useCallback(() => {
    if (hoverTimerRef.current !== null) {
      window.clearTimeout(hoverTimerRef.current);
      hoverTimerRef.current = null;
    }
    setHoveredDot(null);
    setFrozenRailAnchor(null);
    lastPointerPosRef.current = null;
  }, []);

  React.useLayoutEffect(() => {
    clearHoverRef.current = clearHover;
    return () => {
      if (clearHoverRef.current === clearHover) clearHoverRef.current = null;
    };
  }, [clearHover, clearHoverRef]);

  React.useEffect(() => clearHover, [clearHover]);

  const windowAnchor = frozenRailAnchor ?? safeIndex;
  const dotWindow = React.useMemo(
    () => computeVisibleDotWindow(cards.length, windowAnchor, 11),
    [cards.length, windowAnchor],
  );

  const hoveredCard = hoveredDot ? cards[hoveredDot.index] : undefined;
  const tooltipTop = hoveredDot
    ? Math.max(
        12,
        Math.min(
          Math.max(12, hoveredDot.railHeight - TOOLTIP_ESTIMATED_HEIGHT_PX),
          hoveredDot.top - 10,
        ),
      )
    : 12;

  return (
    <nav
      ref={navRef}
      aria-label="Conversation turns"
      data-turn-scrubber-rail=""
      className="relative z-10 flex w-10 shrink-0 select-none flex-col items-center justify-center py-3 sm:w-12"
      onPointerEnter={() => {
        railHeightRef.current = navRef.current?.clientHeight || window.innerHeight;
        setFrozenRailAnchor((current) => current ?? safeIndex);
      }}
      onPointerLeave={clearHover}
    >
      <Button
        variant="transparent"
        size="small"
        iconOnly
        disabled={safeIndex <= 0}
        aria-label="Previous turn"
        title="Previous turn (↑)"
        onClick={() => {
          clearHover();
          onSelectTurn(safeIndex - 1);
        }}
        className="mb-1.5 size-7 text-tertiary hover:text-primary"
      >
        <ChevronUp aria-hidden="true" className="size-3.5" />
      </Button>

      <div className="flex flex-col items-center gap-1 py-1">
        {dotWindow.indices.map((dotIndex, pos) => {
          const card = cards[dotIndex]!;
          const isActive = dotIndex === safeIndex;
          const isEdgeSmall =
            (pos === 0 && dotWindow.hasEarlier) ||
            (pos === dotWindow.indices.length - 1 && dotWindow.hasLater);
          return (
            <button
              key={card.id}
              type="button"
              data-turn-dot={dotIndex}
              aria-label={`Turn ${dotIndex + 1}: ${card.previewPrompt}`}
              aria-current={isActive ? "step" : undefined}
              onClick={() => {
                if (hoverTimerRef.current !== null) {
                  window.clearTimeout(hoverTimerRef.current);
                  hoverTimerRef.current = null;
                }
                onSelectTurn(dotIndex);
              }}
              onPointerEnter={(event) => {
                const prev = lastPointerPosRef.current;
                if (prev && prev.x === event.clientX && prev.y === event.clientY) {
                  return;
                }
                lastPointerPosRef.current = { x: event.clientX, y: event.clientY };
                // `offsetTop` relative to the positioned `<nav>` avoids 2× forced
                // `getBoundingClientRect()` layout reads on every hovered dot.
                const relTop = event.currentTarget.offsetTop;
                const railHeight = railHeightRef.current || window.innerHeight;
                setHoveredDot({ index: dotIndex, top: relTop, railHeight });
                if (hoverTimerRef.current !== null) {
                  window.clearTimeout(hoverTimerRef.current);
                  hoverTimerRef.current = null;
                }
                if (dotIndex !== safeIndex) {
                  hoverTimerRef.current = window.setTimeout(() => {
                    hoverTimerRef.current = null;
                    onSelectTurn(dotIndex);
                  }, HOVER_SCRUB_INTENT_MS);
                }
              }}
              className="no-squircle group/dot flex h-5 w-6 items-center justify-center rounded-pill outline-none"
            >
              <span
                className={cn(
                  "block rounded-pill transition-[transform,background-color] duration-(--motion-fast-duration) ease-standard motion-reduce:transition-none",
                  isActive
                    ? "h-5 w-2"
                    : isEdgeSmall
                      ? "size-1.5 group-hover/dot:scale-125"
                      : "size-2 group-hover/dot:scale-125",
                  dotToneClass(card.dotKind, isActive),
                )}
              />
            </button>
          );
        })}
      </div>

      <Button
        variant="transparent"
        size="small"
        iconOnly
        disabled={safeIndex >= cards.length - 1}
        aria-label="Next turn"
        title="Next turn (↓)"
        onClick={() => {
          clearHover();
          onSelectTurn(safeIndex + 1);
        }}
        className="mt-1.5 size-7 text-tertiary hover:text-primary"
      >
        <ChevronDown aria-hidden="true" className="size-3.5" />
      </Button>

      {hoveredCard && hoveredDot ? (
        <div
          role="tooltip"
          data-turn-dot-tooltip=""
          style={{ top: 0, transform: `translate3d(0, ${tooltipTop}px, 0)` }}
          className="pointer-events-none absolute left-11 z-20 w-56 rounded-popover bg-popover px-3 py-2 shadow-popover"
        >
          <div className="mb-0.5 flex items-center justify-between gap-2">
            <span className="text-mini font-medium tabular-nums text-accent-text">
              {hoveredCard.index + 1} / {cards.length}
            </span>
            {hoveredCard.previewBadge ? (
              <span className="font-mono text-mini text-tertiary">{hoveredCard.previewBadge}</span>
            ) : null}
          </div>
          <p className="line-clamp-2 text-small text-primary">{hoveredCard.previewPrompt}</p>
        </div>
      ) : null}
    </nav>
  );
});

/**
 * Isolated live-turn subscriber so 60Hz streaming tokens only re-render the
 * active reply bubble, leaving the left scrubber rail and chrome untouched.
 */
const LiveTurnDeckReply = React.memo(function LiveTurnDeckReply({
  chatId,
  liveTurnStore,
  liveTurnContext,
  handoffMessage,
  onStreamHandoffComplete,
  onOpenSubagent,
  onRetryUsageLimit,
  imageActions,
  externalError,
  onVisualPrompt,
  compact,
  traceOpen,
  onTraceOpenChange,
  shelfExpanded,
  onShelfExpandedChange,
}: {
  chatId: string;
  liveTurnStore: LiveTurnStore;
  liveTurnContext?: LiveTurnMessageListContext;
  handoffMessage?: ChatMessage;
  onStreamHandoffComplete?: () => void;
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  onRetryUsageLimit?: () => void;
  imageActions?: MessageImageActions;
  externalError?: string | null;
  onVisualPrompt?: GuestPromptHandler;
  compact?: boolean;
  traceOpen?: boolean;
  onTraceOpenChange?: (open: boolean) => void;
  shelfExpanded?: boolean;
  onShelfExpandedChange?: (expanded: boolean) => void;
}) {
  const live = useLiveTurnSnapshot(liveTurnStore);
  const usageLimitWait = liveTurnContext?.usageLimitWait ?? null;
  const now = useUsageLimitNow(usageLimitWait ?? undefined);

  const content =
    live?.streamingText ?? liveTurnContext?.detachedContent ?? handoffMessage?.content ?? "";
  const reasoning =
    live?.streamingReasoning ??
    liveTurnContext?.detachedReasoning ??
    handoffMessage?.reasoning ??
    null;
  const timeline =
    live?.generationTimeline ??
    liveTurnContext?.detachedTimeline ??
    handoffMessage?.timeline ??
    null;
  const streamComplete = Boolean(live?.streamComplete || liveTurnContext?.detachedStreamComplete);
  const effectiveError = live?.error ?? externalError ?? null;

  const streamingArtifacts = live?.streamingArtifacts;
  const streamingArtifactPlacements = live?.streamingArtifactPlacements;
  const streamingWideVisuals = live?.streamingWideVisuals;
  const visualDrafts = live?.visualDrafts;
  const streamingUiVisuals = live?.streamingUiVisuals;
  const uiDrafts = live?.uiDrafts;

  const liveImages = React.useMemo<Attachment[]>(() => {
    const out: Attachment[] = [];
    const seen = new Set<string>();
    const artifacts =
      streamingArtifacts && streamingArtifacts.length > 0
        ? streamingArtifacts
        : (liveTurnContext?.detachedArtifacts ?? []);
    for (const artifact of artifacts) {
      if (isChatImageArtifact(artifact) && !seen.has(artifact.attachment.id)) {
        seen.add(artifact.attachment.id);
        out.push(artifact.attachment);
      }
    }
    for (const att of handoffMessage?.attachments ?? []) {
      if (att.kind === "image" && !seen.has(att.id)) {
        seen.add(att.id);
        out.push(att);
      }
    }
    return out;
  }, [handoffMessage?.attachments, liveTurnContext?.detachedArtifacts, streamingArtifacts]);

  const imageGeneration = useImageGenerationSlots(
    timeline,
    liveImages,
    streamingArtifactPlacements ?? EMPTY_IMAGE_PLACEMENTS,
    true,
  );

  // Render live streaming HTML visuals, drafts, UI visuals, and image generation
  // placeholders natively inside TurnDeck so visuals never break out of card view.
  const liveVisualContent = React.useMemo<React.ReactNode>(() => {
    const htmlArtifacts = (
      streamingArtifacts && streamingArtifacts.length > 0
        ? streamingArtifacts
        : (liveTurnContext?.detachedArtifacts ?? [])
    ).filter(isChatHtmlArtifact);
    const uiList =
      streamingUiVisuals && streamingUiVisuals.length > 0
        ? streamingUiVisuals
        : (liveTurnContext?.detachedUiVisuals ?? []);
    const liveHtmlDrafts = visualDrafts ? [...visualDrafts.entries()] : [];
    const liveUiDrafts = uiDrafts ? [...uiDrafts.values()] : [];
    const activeHtmlPlacementIds = new Set(
      htmlArtifacts.map((a) => streamingArtifactPlacements?.get(a.mediaId) ?? a.mediaId),
    );
    const activeUiIds = new Set(uiList.map((v) => v.id));
    const pendingHtmlDrafts = liveHtmlDrafts.filter(
      ([toolCallId]) => !activeHtmlPlacementIds.has(toolCallId),
    );
    const pendingUiDrafts = liveUiDrafts.filter((visual) => !activeUiIds.has(visual.id));

    if (
      imageGeneration.slots.length === 0 &&
      htmlArtifacts.length === 0 &&
      pendingHtmlDrafts.length === 0 &&
      uiList.length === 0 &&
      pendingUiDrafts.length === 0
    ) {
      return undefined;
    }

    return (
      <div className="flex flex-col gap-2.5">
        {imageGeneration.slots.map((slot) => (
          <ImageScanPlaceholder
            key={slot.stepId}
            slot={slot}
            onRevealed={imageGeneration.onRevealed}
          />
        ))}
        {pendingHtmlDrafts.map(([toolCallId, draft]) => (
          <FollowUpAwareHtmlArtifactDraftFrame
            key={`draft:${toolCallId}`}
            src={draft.src}
            title={draft.title}
            toolCallId={toolCallId}
            layout={draft.layout}
          />
        ))}
        {htmlArtifacts.map((artifact) => (
          <FollowUpAwareHtmlArtifactFrame
            key={`html:${artifact.mediaId}`}
            chatId={chatId}
            artifact={artifact}
            onGuestPrompt={onVisualPrompt}
            placementCallId={streamingArtifactPlacements?.get(artifact.mediaId)}
            layout={streamingWideVisuals?.has(artifact.mediaId) ? "wide" : "column"}
          />
        ))}
        {pendingUiDrafts.map((visual) => (
          <FollowUpAwareAidenUiBlock
            key={`ui-draft:${visual.id}`}
            visual={visual}
            draft
            onAction={(action) => {
              if (action.kind === "send") onVisualPrompt?.(action.text, visual.id);
            }}
          />
        ))}
        {uiList.map((visual) => (
          <FollowUpAwareAidenUiBlock
            key={`ui:${visual.id}`}
            visual={visual}
            draft={false}
            onAction={(action) => {
              if (action.kind === "send") onVisualPrompt?.(action.text, visual.id);
            }}
          />
        ))}
      </div>
    );
  }, [
    chatId,
    imageGeneration.onRevealed,
    imageGeneration.slots,
    liveTurnContext?.detachedArtifacts,
    liveTurnContext?.detachedUiVisuals,
    onVisualPrompt,
    streamingArtifactPlacements,
    streamingArtifacts,
    streamingUiVisuals,
    streamingWideVisuals,
    uiDrafts,
    visualDrafts,
  ]);

  const liveSubagents = React.useMemo(
    () =>
      mergeSubagentSnapshots(liveTurnContext?.detachedSubagents ?? [], live?.liveSubagents ?? [], {
        chatId,
        workspaceId: liveTurnContext?.workspaceId ?? undefined,
      }),
    [chatId, live?.liveSubagents, liveTurnContext?.detachedSubagents, liveTurnContext?.workspaceId],
  );

  const effectiveStreamingText = live?.streamingText ?? liveTurnContext?.detachedContent ?? null;
  const streamingTextState =
    effectiveStreamingText === null ? "null" : effectiveStreamingText.length > 0 ? "text" : "empty";
  const activity = React.useMemo<AgentActivity | null>(() => {
    const activeStep = latestActiveAgentStep(timeline);
    const toolActivity: ToolActivity | null =
      activeStep && isToolStep(activeStep)
        ? {
            state:
              activeStep.status === "failed"
                ? "failed"
                : activeStep.status === "blocked"
                  ? "blocked"
                  : activeStep.status === "completed"
                    ? "finished"
                    : "running",
            label: activeStep.label,
            toolName: activeStep.toolName,
          }
        : null;
    return resolveAgentActivity({
      isStarting: Boolean(live?.isStartingGeneration),
      isStopping: Boolean(live?.isStoppingGeneration),
      isModelLoading: Boolean(live?.isModelLoading),
      streamingText:
        streamingTextState === "null" ? null : streamingTextState === "text" ? "x" : "",
      textStreaming: Boolean(live?.textStreaming),
      pendingApproval: Boolean(liveTurnContext?.pendingApproval),
      toolActivity,
      usageLimitWait,
      modelCallRetry: live?.modelCallRetry ?? null,
      now,
    });
  }, [
    live?.isModelLoading,
    live?.isStartingGeneration,
    live?.isStoppingGeneration,
    live?.modelCallRetry,
    live?.textStreaming,
    liveTurnContext?.pendingApproval,
    now,
    streamingTextState,
    timeline,
    usageLimitWait,
  ]);

  return (
    <>
      <AssistantBubble
        imageScope={chatId}
        content={content}
        timeline={timeline}
        reasoning={reasoning}
        attachments={liveImages}
        subagents={liveSubagents}
        streaming
        streamComplete={streamComplete}
        onStreamHandoffComplete={onStreamHandoffComplete}
        agentActivity={activity}
        onRetryUsageLimit={onRetryUsageLimit}
        imageActions={streamComplete ? imageActions : undefined}
        onOpenSubagent={onOpenSubagent}
        extraContent={liveVisualContent}
        scrollableBody
        compact={compact}
        traceOpen={traceOpen}
        onTraceOpenChange={onTraceOpenChange}
        shelfExpanded={shelfExpanded}
        onShelfExpandedChange={onShelfExpandedChange}
      />
      {effectiveError ? (
        <div className="shrink-0">
          <Callout color="red" role="alert" aria-atomic="true">
            <Text variant="small-strong" color="red">
              Generation failed
            </Text>
            <Text variant="small" color="secondary" className="mt-0.5 block">
              {effectiveError}
            </Text>
          </Callout>
        </div>
      ) : null}
    </>
  );
});

interface TurnNavState {
  index: number;
  dir: "up" | "down" | null;
}

/**
 * Magnetic vertical turn-card stage with a left-edge hover-scrub dot rail.
 * Mounts only the single active turn card so long conversations keep minimal
 * DOM, memory, and idle GPU/CPU cost.
 */
export const TurnDeck = React.memo(function TurnDeck({
  chatId,
  leadChatLabel,
  messages,
  liveTurnStore,
  liveTurnContext,
  onStreamHandoffComplete,
  backgroundSubagents,
  subagentsEnabled,
  onOpenSubagent,
  onRetryUsageLimit,
  error,
  readAloudMessageId,
  readAloud,
  failureActions,
  interruptedReply,
  onFork,
  forkDisabledReason,
  onForkWithSummary,
  forkSummary,
  storedImageActions = true,
  draftWorktreeSend,
  draftWorktreeGrabbedElements,
  onVisualPrompt,
  visualFollowUpBusy = false,
  jumpToTurn,
  compact = false,
}: TurnDeckProps) {
  const liveLayout = useLiveTurnListLayout(liveTurnStore);
  const livePhase = useLiveTurnPhase(liveTurnStore ?? IDLE_LIVE_TURN_STORE);
  const liveActive = Boolean(
    liveLayout?.hasStreamingText ||
    liveLayout?.streamingRowVisibleBase ||
    livePhase?.isStartingGeneration ||
    liveTurnContext?.detachedActive ||
    (liveTurnContext?.detachedContent !== null && liveTurnContext?.detachedContent !== undefined),
  );
  const handoffMessageId = liveLayout?.persistedHandoffMessageId ?? null;

  const cards = React.useMemo<TurnCard[]>(
    () =>
      buildTurnCards(messages, {
        liveActive,
        persistedHandoffMessageId: handoffMessageId,
      }),
    [handoffMessageId, liveActive, messages],
  );

  const [nav, setNav] = React.useState<TurnNavState>(() => ({
    index: Math.max(0, cards.length - 1),
    dir: null,
  }));
  // Lift Work Trace open state and expanded OutcomeShelf ids so live-to-settled
  // handoff preserves user inspection without abruptly closing the popover or shelf.
  const [traceOpenCardId, setTraceOpenCardId] = React.useState<string | null>(null);
  const [expandedShelfCardIds, setExpandedShelfCardIds] = React.useState<ReadonlySet<string>>(
    () => new Set(),
  );

  const stageRef = React.useRef<HTMLDivElement | null>(null);
  const clearHoverRef = React.useRef<(() => void) | null>(null);
  const navIndexRef = React.useRef(nav.index);
  navIndexRef.current = nav.index;
  const cardCountRef = React.useRef(cards.length);
  cardCountRef.current = cards.length;
  const wheelGestureRef = React.useRef<WheelGestureState>(createInitialWheelGestureState());
  const cachedWheelTargetRef = React.useRef<{
    target: EventTarget | null;
    scroller: HTMLElement | null;
  }>({ target: null, scroller: null });
  const touchStartRef = React.useRef<{ x: number; y: number; target: EventTarget | null } | null>(
    null,
  );
  const prevCardCountRef = React.useRef(cards.length);
  const prevLiveActiveRef = React.useRef(liveActive);
  const prevChatIdRef = React.useRef(chatId);

  const clearHoverState = React.useCallback(() => {
    clearHoverRef.current?.();
  }, []);

  const lastJumpNonceRef = React.useRef<number | null>(null);
  React.useEffect(() => {
    if (!jumpToTurn || lastJumpNonceRef.current === jumpToTurn.nonce) return;
    lastJumpNonceRef.current = jumpToTurn.nonce;
    clearHoverState();
    setNav((current) => {
      const clamped = Math.max(0, Math.min(cardCountRef.current - 1, jumpToTurn.index));
      if (clamped === current.index) return current;
      return { index: clamped, dir: clamped > current.index ? "down" : "up" };
    });
  }, [clearHoverState, jumpToTurn]);

  // Clamp or auto-snap to the newest turn when switching chats, sending a prompt,
  // or starting a live turn while following the tail.
  React.useLayoutEffect(() => {
    const lastIndex = Math.max(0, cards.length - 1);
    const currentIndex = navIndexRef.current;

    if (prevChatIdRef.current !== chatId) {
      prevChatIdRef.current = chatId;
      prevCardCountRef.current = cards.length;
      prevLiveActiveRef.current = liveActive;
      wheelGestureRef.current = createInitialWheelGestureState();
      cachedWheelTargetRef.current = { target: null, scroller: null };
      clearHoverState();
      setNav({ index: lastIndex, dir: null });
      return;
    }

    if (cards.length <= 1) {
      clearHoverState();
    }

    const grew = cards.length > prevCardCountRef.current;
    const justStartedLive = liveActive && !prevLiveActiveRef.current;
    const wasAtTail = currentIndex >= Math.max(0, prevCardCountRef.current - 1);
    prevCardCountRef.current = cards.length;
    prevLiveActiveRef.current = liveActive;

    if (justStartedLive || (grew && wasAtTail)) {
      if (lastIndex !== currentIndex) {
        setNav({ index: lastIndex, dir: lastIndex > currentIndex ? "down" : "up" });
      }
      return;
    }

    if (currentIndex > lastIndex) {
      setNav({ index: lastIndex, dir: null });
    }
  }, [cards.length, chatId, clearHoverState, liveActive]);

  const selectTurnFromRail = React.useCallback((nextIndex: number) => {
    setNav((current) => {
      const clamped = Math.max(0, Math.min(cardCountRef.current - 1, nextIndex));
      if (clamped === current.index) return current;
      return { index: clamped, dir: clamped > current.index ? "down" : "up" };
    });
  }, []);

  const goToTurn = React.useCallback(
    (nextIndex: number) => {
      clearHoverState();
      selectTurnFromRail(nextIndex);
    },
    [clearHoverState, selectTurnFromRail],
  );

  // Native inertia-aware wheel handler (`{ passive: false }`) so vertical card
  // flips never double-skip on macOS trackpads while horizontal shelves scroll freely.
  // Fast-paths horizontal/tiny deltas before touching the DOM and caches the
  // resolved scroller per gesture target to avoid 120Hz `getComputedStyle` reflows.
  React.useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;

    const handleWheel = (event: WheelEvent) => {
      if (event.ctrlKey || event.metaKey) return;
      const viewportHeight = event.deltaMode === 2 ? stage.clientHeight || 600 : 600;
      const normX = normalizeWheelDelta(event.deltaX, event.deltaMode, viewportHeight);
      const normY = normalizeWheelDelta(event.deltaY, event.deltaMode, viewportHeight);
      if (Math.abs(normX) > Math.abs(normY) || Math.abs(normY) < WHEEL_MIN_DELTA_PX) return;
      if (hasOpenOverlayLayer()) return;

      let scroller: HTMLElement | null;
      const cached = cachedWheelTargetRef.current;
      if (
        cached.target === event.target &&
        (cached.scroller === null || cached.scroller.isConnected)
      ) {
        scroller = cached.scroller;
      } else {
        scroller = resolveVerticalScroller(event.target, stage);
        cachedWheelTargetRef.current = { target: event.target, scroller };
      }

      const decision = decideWheelTurnStep({
        deltaX: event.deltaX,
        deltaY: event.deltaY,
        deltaMode: event.deltaMode,
        viewportHeight,
        now: performance.now(),
        gesture: wheelGestureRef.current,
        innerScroll: readVerticalScrollState(scroller),
      });
      wheelGestureRef.current = decision.nextGesture;

      if (decision.action === "ignore" || decision.action === "inner-scroll") return;

      event.preventDefault();
      if (decision.action === "step") {
        cachedWheelTargetRef.current = { target: null, scroller: null };
        clearHoverState();
        setNav((current) => {
          const next = Math.max(
            0,
            Math.min(cardCountRef.current - 1, current.index + decision.delta),
          );
          if (next === current.index) return current;
          return { index: next, dir: decision.delta > 0 ? "down" : "up" };
        });
      }
    };

    stage.addEventListener("wheel", handleWheel, { passive: false });
    return () => stage.removeEventListener("wheel", handleWheel);
  }, [clearHoverState]);

  // Scoped keyboard navigation: only acts when the chat stage is visible/not inert,
  // focus is inside the chat region (or document.body), and inner bubble text cannot scroll.
  React.useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.isComposing ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.shiftKey
      ) {
        return;
      }
      if (
        event.key !== "ArrowUp" &&
        event.key !== "ArrowDown" &&
        event.key !== "PageUp" &&
        event.key !== "PageDown"
      ) {
        return;
      }
      const stage = stageRef.current;
      if (!stage || stage.closest("[inert], [aria-hidden='true']")) return;
      if (isEditableElement(event.target) || isEditableElement(document.activeElement)) return;
      if (hasOpenOverlayLayer()) return;

      const active = document.activeElement;
      const inChatRegion =
        !active ||
        active === document.body ||
        stage.contains(active) ||
        Boolean(active.closest('[data-focus-region="chat"]'));
      if (!inChatRegion) return;

      const delta: -1 | 1 = event.key === "ArrowUp" || event.key === "PageUp" ? -1 : 1;
      const inScrubberRail = Boolean(active?.closest("[data-turn-scrubber-rail]"));
      const bubbleScroll = stage.querySelector<HTMLElement>("[data-bubble-scroll]");
      if (
        !inScrubberRail &&
        bubbleScroll &&
        bubbleScroll.scrollHeight > bubbleScroll.clientHeight + 2
      ) {
        const canScroll =
          delta > 0
            ? bubbleScroll.scrollTop + bubbleScroll.clientHeight < bubbleScroll.scrollHeight - 2
            : bubbleScroll.scrollTop > 1;
        if (canScroll) {
          if (!active || !bubbleScroll.contains(active)) {
            event.preventDefault();
            const isPage = event.key === "PageUp" || event.key === "PageDown";
            const stepPx = isPage
              ? Math.max(120, Math.round(bubbleScroll.clientHeight * 0.85))
              : 72;
            const reduceMotion = document.documentElement.dataset.reduceMotion === "true";
            bubbleScroll.scrollBy({
              top: delta * stepPx,
              behavior: reduceMotion ? "auto" : "smooth",
            });
          }
          return;
        }
      }

      event.preventDefault();
      clearHoverState();
      setNav((current) => {
        const next = Math.max(0, Math.min(cardCountRef.current - 1, current.index + delta));
        if (next === current.index) return current;
        // Routine keyboard stepping lands immediately with zero entrance motion.
        return { index: next, dir: null };
      });
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [clearHoverState]);

  const safeIndex = Math.max(0, Math.min(cards.length - 1, nav.index));
  const activeCard = cards[safeIndex];
  const imageActions = React.useMemo<MessageImageActions | undefined>(
    () => (storedImageActions ? { chatId } : undefined),
    [chatId, storedImageActions],
  );

  // Idle-time neighbor pre-warming: pre-populates pure Markdown AST & outcome
  // LRU caches for the immediately adjacent turns without mounting off-screen DOM.
  React.useEffect(() => {
    if (typeof window === "undefined") return;
    const neighbors = [cards[safeIndex - 1], cards[safeIndex + 1]].filter((c): c is TurnCard =>
      Boolean(c && !c.isLive && c.assistantMessage),
    );
    if (neighbors.length === 0) return;
    let cancelled = false;
    const run = (deadline?: { timeRemaining(): number }) => {
      if (cancelled) return;
      for (const card of neighbors) {
        if (cancelled || (deadline && deadline.timeRemaining() < 3)) return;
        const msg = card.assistantMessage;
        if (!msg) continue;
        const extracted = extractFinalAnswer(msg.content, msg.timeline, "", false);
        deriveTurnOutcomes({
          timeline: msg.timeline,
          attachments: attachmentsShownWithVisuals(msg),
          subagentReference: msg.subagents,
        });
        if (extracted.finalContent) {
          prewarmSettledMarkdown(extracted.finalContent, true, deadline);
        }
      }
    };
    const rIC = (
      window as unknown as {
        requestIdleCallback?: (
          cb: (deadline: { timeRemaining(): number }) => void,
          opts?: { timeout: number },
        ) => number;
        cancelIdleCallback?: (id: number) => void;
      }
    ).requestIdleCallback;
    const cIC = (window as unknown as { cancelIdleCallback?: (id: number) => void })
      .cancelIdleCallback;
    if (typeof rIC === "function") {
      const id = rIC(run, { timeout: 250 });
      return () => {
        cancelled = true;
        cIC?.(id);
      };
    }
    const timer = window.setTimeout(() => run(), 40);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [cards, safeIndex]);

  const userFork = React.useMemo<MessageForkAction | undefined>(() => {
    const msg = activeCard?.userMessage;
    if (!msg || !onFork || msg.notice) return undefined;
    return {
      onFork: () => onFork(msg.id, "before"),
      ...(onForkWithSummary
        ? { onForkWithSummary: () => onForkWithSummary(msg.id, "before") }
        : {}),
    };
  }, [activeCard?.userMessage, onFork, onForkWithSummary]);

  const assistantFork = React.useMemo<MessageForkAction | undefined>(() => {
    const msg = activeCard?.assistantMessage;
    if (!msg || !onFork || msg.notice) return undefined;
    return {
      onFork: () => onFork(msg.id, "after"),
      ...(onForkWithSummary ? { onForkWithSummary: () => onForkWithSummary(msg.id, "after") } : {}),
    };
  }, [activeCard?.assistantMessage, onFork, onForkWithSummary]);

  const previousCard = safeIndex > 0 ? cards[safeIndex - 1] : undefined;
  const nextCard = safeIndex < cards.length - 1 ? cards[safeIndex + 1] : undefined;
  const newerCount = cards.length - 1 - safeIndex;

  const onVisualPromptRef = React.useRef(onVisualPrompt);
  React.useLayoutEffect(() => {
    onVisualPromptRef.current = onVisualPrompt;
  }, [onVisualPrompt]);
  const stableVisualPrompt = React.useCallback<GuestPromptHandler>(
    (text, mediaId) => onVisualPromptRef.current?.(text, mediaId),
    [],
  );

  // Extra structured cards attached to the settled assistant message (visuals,
  // HTML artifacts, recordings, recaps, MCP apps, app controls).
  const activeAssistant = activeCard?.assistantMessage;
  const extraContent = React.useMemo(() => {
    if (!activeAssistant || activeCard?.isLive) return undefined;
    const steps = activeAssistant.timeline?.steps ?? [];
    const questionnaires = steps.filter(isQuestionnaireStep);
    const extractions = steps.filter(isExtractionStep);
    const recordings = steps.filter(isRecordingStep);
    const appPanels = activeAssistant.appPanels ?? [];
    const htmlArtifacts = activeAssistant.htmlArtifacts ?? [];
    const uiVisuals = activeAssistant.uiVisuals ?? [];
    const visualPlacements = new Map<string, string>();
    const wideVisuals = new Set<string>();
    for (const placement of activeAssistant.htmlArtifactPlacements ?? []) {
      visualPlacements.set(placement.mediaId, placement.toolCallId);
      if (placement.layout === "wide") wideVisuals.add(placement.mediaId);
    }
    const hasMcpSteps = steps.some(
      (step) =>
        isToolStep(step) && step.toolName.includes("__") && isTerminalAgentStep(step.status),
    );
    if (
      questionnaires.length === 0 &&
      extractions.length === 0 &&
      recordings.length === 0 &&
      appPanels.length === 0 &&
      htmlArtifacts.length === 0 &&
      uiVisuals.length === 0 &&
      !hasMcpSteps
    ) {
      return undefined;
    }
    return (
      <div className="flex flex-col gap-2.5">
        {htmlArtifacts.map((artifact) => (
          <FollowUpAwareHtmlArtifactFrame
            key={`html:${artifact.mediaId}`}
            chatId={chatId}
            artifact={artifact}
            onGuestPrompt={stableVisualPrompt}
            placementCallId={visualPlacements.get(artifact.mediaId)}
            layout={wideVisuals.has(artifact.mediaId) ? "wide" : "column"}
          />
        ))}
        {uiVisuals.map((visual) => (
          <FollowUpAwareAidenUiBlock
            key={`ui:${visual.id}`}
            visual={visual}
            messageId={activeAssistant.id}
            attachments={activeAssistant.attachments}
            onAction={(action) => {
              if (action.kind === "send") stableVisualPrompt(action.text, visual.id);
            }}
            onStateChange={(state) =>
              scheduleUiVisualStateSave(chatId, activeAssistant.id, visual.id, state)
            }
          />
        ))}
        {recordings.map((step) => (
          <div key={`rec-${step.id}`} data-turn-recording={step.recording.id}>
            <BrowserRecordingCard recording={step.recording} />
          </div>
        ))}
        {questionnaires.map((step) => (
          <AskUserQuestionRecap key={`q-${step.id}`} recap={step.questionnaire} />
        ))}
        {extractions.map((step) => (
          <WebExtractRecap key={`e-${step.id}`} recap={step.extraction} />
        ))}
        {hasMcpSteps ? (
          <McpAppSlot generationId={activeAssistant.timeline?.generationId} steps={steps} />
        ) : null}
        {appPanels.length > 0 ? (
          <React.Suspense fallback={null}>
            {appPanels.map((panel) => (
              <LazyAppControlsPanel key={panel.id} panel={panel} chatId={chatId} />
            ))}
          </React.Suspense>
        ) : null}
      </div>
    );
  }, [activeAssistant, activeCard?.isLive, chatId, stableVisualPrompt]);

  // Memoize settled attachments & footer per assistant message so React.memo(AssistantBubble)
  // stays intact across rail interactions and parent re-renders.
  const settledAttachments = React.useMemo(
    () => (activeAssistant ? attachmentsShownWithVisuals(activeAssistant) : undefined),
    [activeAssistant],
  );
  const settledFooter = React.useMemo(
    () => (activeAssistant ? settledFooterNode(activeAssistant) : undefined),
    [activeAssistant],
  );

  // Map each subagent runId -> owner messageId once per messages change so
  // backgroundSubagents progress ticks never re-scan the full message history.
  const subagentOwnerByRunId = React.useMemo(() => {
    const owners = new Map<string, string>();
    for (const msg of messages) {
      for (const runId of msg.subagents?.runIds ?? []) owners.set(runId, msg.id);
    }
    return owners;
  }, [messages]);

  // Scope background subagents strictly to the active turn so earlier turns never
  // inherit scouts from later turns, and the latest turn doesn't absorb already-referenced scouts.
  const activeTurnSubagents = React.useMemo<readonly SubagentRunSnapshot[] | undefined>(() => {
    if (!subagentsEnabled || !activeAssistant || !backgroundSubagents?.length) return undefined;
    if (activeAssistant.subagents?.runIds.length) {
      const owned = new Set(activeAssistant.subagents.runIds);
      const filtered = backgroundSubagents.filter((run) => owned.has(run.runId));
      return filtered.length > 0 ? filtered : undefined;
    }
    if (safeIndex === cards.length - 1) {
      const unowned = backgroundSubagents.filter((run) => {
        const owner = subagentOwnerByRunId.get(run.runId);
        return owner === undefined || owner === activeAssistant.id;
      });
      return unowned.length > 0 ? unowned : undefined;
    }
    return undefined;
  }, [
    activeAssistant,
    backgroundSubagents,
    cards.length,
    safeIndex,
    subagentOwnerByRunId,
    subagentsEnabled,
  ]);

  const mcpAppPrompt = React.useCallback(
    (text: string) => onVisualPrompt?.(text, "MCP app"),
    [onVisualPrompt],
  );

  const activeCardId = activeCard?.id ?? null;
  const activeTraceOpen = activeCardId !== null && traceOpenCardId === activeCardId;
  const handleActiveTraceOpenChange = React.useCallback(
    (open: boolean) => {
      setTraceOpenCardId(open ? activeCardId : null);
    },
    [activeCardId],
  );
  const activeShelfExpanded = activeCardId !== null && expandedShelfCardIds.has(activeCardId);
  const handleActiveShelfExpandedChange = React.useCallback(
    (expanded: boolean) => {
      if (!activeCardId) return;
      setExpandedShelfCardIds((current) => {
        const next = new Set(current);
        if (expanded) next.add(activeCardId);
        else next.delete(activeCardId);
        return next;
      });
    },
    [activeCardId],
  );

  const matchesForkSummary = Boolean(
    forkSummary &&
    (activeCard?.assistantMessage?.id === forkSummary.afterMessageId ||
      activeCard?.userMessage?.id === forkSummary.afterMessageId),
  );

  const forkMenuHandlerRef = React.useRef<DelegatedForkMenuHandle | null>(null);
  const forkEnabled = Boolean(onFork);
  const onForkRef = React.useRef(onFork);
  const onForkWithSummaryRef = React.useRef(onForkWithSummary);
  onForkRef.current = onFork;
  onForkWithSummaryRef.current = onForkWithSummary;
  const stableOnFork = React.useCallback((messageId: string, position: ChatForkPosition) => {
    onForkRef.current?.(messageId, position);
  }, []);
  const stableOnForkWithSummary = React.useCallback(
    (messageId: string, position: ChatForkPosition) => {
      onForkWithSummaryRef.current?.(messageId, position);
    },
    [],
  );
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
  const handleOpenRecording = React.useCallback((recordingId: string) => {
    const stage = stageRef.current;
    if (!stage) return;
    const escaped =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(recordingId)
        : recordingId.replace(/["\\]/gu, "\\$&");
    const container = stage.querySelector<HTMLElement>(`[data-turn-recording="${escaped}"]`);
    if (!container) return;
    const reduceMotion = document.documentElement.dataset.reduceMotion === "true";
    container.scrollIntoView({ block: "nearest", behavior: reduceMotion ? "auto" : "smooth" });
    const focusable = container.querySelector<HTMLElement>(
      "button, video, [tabindex]:not([tabindex='-1'])",
    );
    focusable?.focus({ preventScroll: true });
  }, []);

  return (
    <VisualFollowUpBusyContext.Provider value={visualFollowUpBusy}>
      <ForkDisabledReasonContext.Provider value={forkDisabledReason ?? null}>
        <McpAppsTranscriptProvider
          chatId={chatId}
          onPrompt={onVisualPrompt ? mcpAppPrompt : undefined}
          followUpBusy={visualFollowUpBusy}
        >
          <MessageAttachmentPreviewProvider>
            <div
              ref={stageRef}
              onContextMenu={forkEnabled ? handleTranscriptContextMenu : undefined}
              onKeyDown={forkEnabled ? handleTranscriptKeyDown : undefined}
              data-turn-deck=""
              data-live-content="chat"
              data-subagent-chip-focus-scope="true"
              data-active-turn-index={safeIndex}
              data-turn-count={cards.length}
              onTouchStart={(event) => {
                if (event.touches.length === 1) {
                  touchStartRef.current = {
                    x: event.touches[0]!.clientX,
                    y: event.touches[0]!.clientY,
                    target: event.target,
                  };
                }
              }}
              onTouchCancel={() => {
                touchStartRef.current = null;
              }}
              onTouchEnd={(event) => {
                const start = touchStartRef.current;
                touchStartRef.current = null;
                if (!start || event.changedTouches.length === 0 || hasOpenOverlayLayer()) return;
                const dx = start.x - event.changedTouches[0]!.clientX;
                const dy = start.y - event.changedTouches[0]!.clientY;
                if (Math.abs(dx) >= Math.abs(dy) || Math.abs(dy) < TOUCH_SWIPE_THRESHOLD_PX) return;
                const stage = stageRef.current;
                if (stage) {
                  const inner = readVerticalScrollState(
                    resolveVerticalScroller(start.target, stage),
                  );
                  if (inner && (dy > 0 ? inner.canScrollDown : inner.canScrollUp)) return;
                }
                goToTurn(safeIndex + (dy > 0 ? 1 : -1));
              }}
              className="relative flex h-full min-h-0 w-full overflow-hidden [contain:strict]"
            >
              {/* Isolated left-edge vertical turn scrubber rail */}
              {cards.length > 1 ? (
                <TurnScrubberRail
                  cards={cards}
                  safeIndex={safeIndex}
                  onSelectTurn={selectTurnFromRail}
                  clearHoverRef={clearHoverRef}
                />
              ) : null}

              {/* Active Magnetic Turn Card Stage */}
              <div className="aiden-dock-inset relative flex min-h-0 flex-1 flex-col overflow-hidden px-3 sm:px-6">
                {previousCard ? (
                  <div className="pointer-events-none absolute inset-x-0 top-2 z-10 flex justify-center px-4">
                    <button
                      type="button"
                      data-turn-peek="previous"
                      onClick={() => goToTurn(safeIndex - 1)}
                      className="no-squircle pointer-events-auto inline-flex max-w-[min(28rem,85%)] items-center gap-1.5 rounded-pill bg-well px-3 py-1 text-mini text-tertiary outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover hover:text-primary motion-reduce:transition-none"
                    >
                      <ChevronUp aria-hidden="true" className="size-3 shrink-0" />
                      <span className="truncate">{previousCard.previewPrompt}</span>
                    </button>
                  </div>
                ) : null}

                <div className="chat-content-column flex min-h-0 flex-1 flex-col justify-start pb-8 pt-10">
                  {draftWorktreeSend && cards.length === 0 ? (
                    <div className="flex flex-col gap-3">
                      <SafeMessageBubble
                        imageScope={chatId}
                        role="user"
                        content={draftWorktreeSend.text}
                        attachments={
                          draftWorktreeSend.attachments
                            ? [...draftWorktreeSend.attachments]
                            : undefined
                        }
                        inputSource={draftWorktreeSend.inputSource}
                        grabbedElements={draftWorktreeGrabbedElements}
                        showCopy={false}
                      />
                      <DraftWorktreeSendStatus
                        view={draftWorktreeSend.view}
                        onDecide={draftWorktreeSend.decide}
                      />
                    </div>
                  ) : activeCard ? (
                    <section
                      key={activeCard.id}
                      data-turn-card={activeCard.id}
                      data-transcript-reply={
                        activeCard.assistantMessage || activeCard.isLive ? "" : undefined
                      }
                      data-turn-direction={nav.dir ?? undefined}
                      aria-label={`Turn ${activeCard.index + 1} of ${cards.length}`}
                      className={cn(
                        "flex max-h-full min-h-0 w-full flex-col gap-3 [contain:layout_style]",
                        nav.dir === "down" && "turn-card-enter-down",
                        nav.dir === "up" && "turn-card-enter-up",
                      )}
                    >
                      {activeCard.userMessage ? (
                        <div
                          data-live-item=""
                          data-fork-message-id={userFork ? activeCard.userMessage.id : undefined}
                          data-fork-kind={userFork ? "edit" : undefined}
                          data-fork-has-summary={userFork?.onForkWithSummary ? "true" : undefined}
                          className="max-h-[40%] shrink-0 overflow-y-auto"
                        >
                          <SafeMessageBubble
                            imageScope={chatId}
                            role="user"
                            content={activeCard.userMessage.content}
                            attachments={activeCard.userMessage.attachments}
                            grabbedElements={activeCard.userMessage.grabbedElements}
                            skill={activeCard.userMessage.skill}
                            inputSource={activeCard.userMessage.inputSource}
                            {...(activeCard.userMessage.fromLeadChat && leadChatLabel
                              ? { fromLeadChat: leadChatLabel }
                              : {})}
                            fork={userFork}
                          />
                          {activeCard.userMessage.hookBlocked ? (
                            <div className="mt-1 flex justify-end px-1">
                              <Text variant="mini" color="tertiary" role="status">
                                Stopped by hook: {activeCard.userMessage.hookBlocked.reason}
                              </Text>
                            </div>
                          ) : null}
                        </div>
                      ) : null}

                      {activeCard.isLive && liveTurnStore ? (
                        <LiveTurnDeckReply
                          chatId={chatId}
                          liveTurnStore={liveTurnStore}
                          liveTurnContext={liveTurnContext}
                          handoffMessage={activeCard.assistantMessage}
                          onStreamHandoffComplete={onStreamHandoffComplete}
                          onOpenSubagent={onOpenSubagent}
                          onRetryUsageLimit={onRetryUsageLimit}
                          imageActions={imageActions}
                          externalError={error}
                          onVisualPrompt={stableVisualPrompt}
                          compact={compact}
                          traceOpen={activeTraceOpen}
                          onTraceOpenChange={handleActiveTraceOpenChange}
                          shelfExpanded={activeShelfExpanded}
                          onShelfExpandedChange={handleActiveShelfExpandedChange}
                        />
                      ) : activeCard.assistantMessage ? (
                        <div
                          data-fork-message-id={
                            assistantFork ? activeCard.assistantMessage.id : undefined
                          }
                          data-fork-kind={assistantFork ? "fork" : undefined}
                          data-fork-has-summary={
                            assistantFork?.onForkWithSummary ? "true" : undefined
                          }
                          className="flex min-h-0 max-h-full flex-1 flex-col"
                        >
                          <AssistantBubble
                            imageScope={chatId}
                            content={activeCard.assistantMessage.content}
                            timeline={activeCard.assistantMessage.timeline}
                            reasoning={activeCard.assistantMessage.reasoning}
                            attachments={settledAttachments}
                            subagents={activeTurnSubagents}
                            subagentReference={
                              subagentsEnabled ? activeCard.assistantMessage.subagents : undefined
                            }
                            imageActions={imageActions}
                            onOpenSubagent={onOpenSubagent}
                            onOpenRecording={handleOpenRecording}
                            readAloud={
                              readAloud && readAloudMessageId === activeCard.assistantMessage.id
                                ? readAloud
                                : undefined
                            }
                            footer={settledFooter}
                            fork={assistantFork}
                            extraContent={extraContent}
                            scrollableBody
                            compact={compact}
                            traceOpen={activeTraceOpen}
                            onTraceOpenChange={handleActiveTraceOpenChange}
                            shelfExpanded={activeShelfExpanded}
                            onShelfExpandedChange={handleActiveShelfExpandedChange}
                          />
                        </div>
                      ) : null}

                      {activeCard.notices.map((noticeMsg) =>
                        noticeMsg.notice ? (
                          <div key={noticeMsg.id} data-live-item="" className="shrink-0">
                            <AgentNoticeCard
                              notice={noticeMsg.notice}
                              content={noticeMsg.content}
                              imageScope={chatId}
                            />
                          </div>
                        ) : noticeMsg.content ? (
                          <div key={noticeMsg.id} data-live-item="" className="shrink-0">
                            <Callout>
                              <Text variant="small" color="secondary">
                                {noticeMsg.content}
                              </Text>
                            </Callout>
                          </div>
                        ) : null,
                      )}

                      {matchesForkSummary && forkSummary ? (
                        <div className="shrink-0">{forkSummary.node}</div>
                      ) : null}

                      {!activeCard.isLive && activeCard.assistantMessage?.providerFailure ? (
                        <div className="shrink-0">
                          <ProviderFailureCallout
                            failure={activeCard.assistantMessage.providerFailure}
                            actions={
                              failureActions?.messageId === activeCard.assistantMessage.id
                                ? failureActions
                                : undefined
                            }
                          />
                        </div>
                      ) : null}

                      {!activeCard.isLive && interruptedReply && safeIndex === cards.length - 1 ? (
                        <div className="shrink-0">
                          <InterruptedReplyCallout actions={interruptedReply} />
                        </div>
                      ) : null}

                      {!activeCard.isLive && error && safeIndex === cards.length - 1 ? (
                        <div className="shrink-0">
                          <Callout color="red" role="alert" aria-atomic="true">
                            <Text variant="small-strong" color="red">
                              Generation failed
                            </Text>
                            <Text variant="small" color="secondary" className="mt-0.5 block">
                              {error}
                            </Text>
                          </Callout>
                        </div>
                      ) : null}
                    </section>
                  ) : null}
                </div>

                {nextCard ? (
                  <div className="pointer-events-none absolute inset-x-0 bottom-2 z-10 flex justify-center px-4">
                    <button
                      type="button"
                      data-turn-peek="next"
                      onClick={() => goToTurn(safeIndex + 1)}
                      className="no-squircle pointer-events-auto inline-flex max-w-[min(28rem,85%)] items-center gap-1.5 rounded-pill bg-popover px-3 py-1 text-mini text-primary shadow-popover outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard hover:bg-list-hover motion-reduce:transition-none"
                    >
                      <span className="truncate">
                        {newerCount === 1 ? nextCard.previewPrompt : `${newerCount} newer`}
                      </span>
                      <ChevronDown
                        aria-hidden="true"
                        className="size-3 shrink-0 text-accent-text"
                      />
                    </button>
                  </div>
                ) : null}
              </div>
            </div>
            <DelegatedForkContextMenu
              enabled={forkEnabled}
              transcriptRef={stageRef}
              handlerRef={forkMenuHandlerRef}
              onFork={stableOnFork}
              onForkWithSummary={onForkWithSummary ? stableOnForkWithSummary : undefined}
            />
          </MessageAttachmentPreviewProvider>
        </McpAppsTranscriptProvider>
      </ForkDisabledReasonContext.Provider>
    </VisualFollowUpBusyContext.Provider>
  );
});
