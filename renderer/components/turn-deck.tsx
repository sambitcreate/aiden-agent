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
import { McpAppSlot, McpAppsTranscriptProvider } from "./mcp-app-slot";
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
import { useStableCallback } from "../lib/use-stable-callback";
import {
  advanceTurnDeckLiveGrouping,
  buildTurnCardsWithLiveGrouping,
  computeVisibleDotWindow,
  createInitialTurnDeckLiveGrouping,
  createInitialWheelGestureState,
  decideWheelTurnStep,
  isTurnDeckLiveActive,
  normalizeWheelDelta,
  WHEEL_MIN_DELTA_PX,
  type TurnCard,
  type TurnDeckLiveGroupingState,
  type TurnDotKind,
  type WheelGestureState,
} from "../lib/turn-deck";
import { deriveTurnOutcomes } from "../lib/turn-outcomes";
import { mergeSubagentSnapshots } from "../lib/subagent-view-state";
import { withSubagentApprovalWaitSnapshots } from "../lib/subagent-helper-chat-state";
import { prefersReducedMotion } from "../lib/appearance-runtime";
import {
  isToolStep,
  isTerminalAgentStep,
  latestActiveAgentStep,
  type GenerationTimeline,
} from "../shared/generation-timeline";
import type { ChatUiVisualV1 } from "../shared/aiden-ui/types";
import type { GuestPromptHandler } from "../lib/html-artifact-preview-cache";
import {
  isChatHtmlArtifact,
  isChatImageArtifact,
  type ChatArtifactV1,
} from "../shared/chat-artifacts";
import type { ActiveWorktreeSend } from "../lib/draft-worktree-send";
import type { Attachment, ChatMessage } from "../lib/types";
import type { GrabbedElementContextV1 } from "../shared/browser-element-grab";
import type { ChatForkPosition } from "../shared/chat-copy-contract";
import type { ReadAloudActionProps } from "./read-aloud-button";
import type { SubagentRunSnapshot } from "../shared/subagent-runs";

const LazyAppControlsPanel = React.lazy(() =>
  import("./app-controls-panel").then((module) => ({ default: module.AppControlsPanel })),
);

const EMPTY_LIVE_ARTIFACTS: readonly ChatArtifactV1[] = [];
const EMPTY_LIVE_UI_VISUALS: readonly ChatUiVisualV1[] = [];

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
  jumpToTurn?: { chatId?: string; index?: number; messageId?: string; nonce: number } | null;
  /** Shared live prompt/steering grouping state mirrored for the ⌘F Find adapter. */
  liveGroupingRef?: React.RefObject<TurnDeckLiveGroupingState | null>;
  /** Registers TurnDeck's live-searchable card getter so ChatPane avoids statically importing turn-deck. */
  findCardsRef?: React.RefObject<(() => readonly TurnCard[]) | null>;
  /** Windowed local-chat history paging controls (mirroring MessageList). */
  hasOlder?: boolean;
  hasNewer?: boolean;
  onLoadOlder?: () => void;
  onLoadNewer?: () => void;
  onJumpToOldest?: () => void;
  onJumpToNewest?: () => void;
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
 * Find the nearest vertically scrollable descendant inside `boundary` that can
 * still scroll in `dir` (-1 up, +1 down), chaining past inner at-edge scrollers
 * up to `[data-bubble-scroll]` (and any outer scroller) before falling back to
 * the nearest overflowing scroller for edge-momentum absorption.
 */
function resolveVerticalScroller(
  target: EventTarget | null,
  boundary: HTMLElement,
  dir: -1 | 1,
): HTMLElement | null {
  let node = target instanceof Element ? target : null;
  let edgeFallback: HTMLElement | null = null;
  while (node && node !== boundary) {
    if (node instanceof HTMLElement) {
      const isBubbleScroll = node.hasAttribute("data-bubble-scroll");
      if (node.scrollHeight > node.clientHeight + 2) {
        const scrollable =
          isBubbleScroll ||
          (() => {
            const overflowY = getComputedStyle(node).overflowY;
            return overflowY === "auto" || overflowY === "scroll";
          })();
        if (scrollable) {
          const state = readVerticalScrollState(node);
          if (state && (dir > 0 ? state.canScrollDown : state.canScrollUp)) {
            return node;
          }
          edgeFallback ??= node;
        }
      }
    }
    node = node.parentElement;
  }
  return edgeFallback;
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
function findCardIndexByMessageId(cards: readonly TurnCard[], messageId: string): number {
  return cards.findIndex(
    (card) =>
      card.userMessage?.id === messageId ||
      card.assistantMessage?.id === messageId ||
      card.steeredUserMessages?.some((msg) => msg.id === messageId) ||
      card.notices.some((msg) => msg.id === messageId),
  );
}

const TurnScrubberRail = React.memo(function TurnScrubberRail({
  cards,
  safeIndex,
  onSelectTurn,
  hasOlder = false,
  hasNewer = false,
  onLoadOlder,
  onLoadNewer,
  clearHoverRef,
  restoreDotFocusRef,
}: {
  cards: readonly TurnCard[];
  safeIndex: number;
  onSelectTurn: (index: number) => void;
  hasOlder?: boolean;
  hasNewer?: boolean;
  onLoadOlder?: () => void;
  onLoadNewer?: () => void;
  clearHoverRef: React.RefObject<(() => void) | null>;
  restoreDotFocusRef: React.RefObject<boolean>;
}) {
  const [hoveredDot, setHoveredDot] = React.useState<{
    index: number;
    top: number;
    railHeight: number;
  } | null>(null);
  const [focusedDot, setFocusedDot] = React.useState<{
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

  // Preserve keyboard focus on the newly active dot when Arrow stepping shifts
  // the 11-dot sliding window in >11-turn chats.
  // check-aiden-rules: allow no-unreasoned-state-sync measures shifted dot DOM offsetTop and railHeight after moving keyboard focus
  React.useLayoutEffect(() => {
    if (!restoreDotFocusRef.current) return;
    restoreDotFocusRef.current = false;
    const nav = navRef.current;
    if (!nav) return;
    const targetDot = nav.querySelector<HTMLButtonElement>(`[data-turn-dot="${safeIndex}"]`);
    if (targetDot) {
      targetDot.focus({ preventScroll: true });
      const railHeight = nav.clientHeight || window.innerHeight;
      setFocusedDot({ index: safeIndex, top: targetDot.offsetTop, railHeight });
    }
  }, [dotWindow.start, restoreDotFocusRef, safeIndex]);

  const activeTooltipDot = hoveredDot ?? focusedDot;
  const tooltipCard = activeTooltipDot ? cards[activeTooltipDot.index] : undefined;
  const tooltipTop = activeTooltipDot
    ? Math.max(
        12,
        Math.min(
          Math.max(12, activeTooltipDot.railHeight - TOOLTIP_ESTIMATED_HEIGHT_PX),
          activeTooltipDot.top - 10,
        ),
      )
    : 12;

  return (
    <nav
      ref={navRef}
      aria-label="Conversation turns"
      data-turn-scrubber-rail=""
      data-chat-find-skip=""
      className="absolute inset-y-0 left-0 z-10 flex w-10 shrink-0 select-none flex-col items-center justify-center py-3 sm:w-12"
      onPointerEnter={() => {
        railHeightRef.current = navRef.current?.clientHeight || window.innerHeight;
        setFrozenRailAnchor((current) => current ?? safeIndex);
      }}
      onPointerLeave={clearHover}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) {
          setFocusedDot(null);
        }
      }}
    >
      <Button
        variant="transparent"
        size="small"
        iconOnly
        disabled={safeIndex <= 0 && !(hasOlder && onLoadOlder)}
        aria-label={safeIndex <= 0 && hasOlder ? "Load earlier turns" : "Previous turn"}
        title={safeIndex <= 0 && hasOlder ? "Load earlier turns (↑)" : "Previous turn (↑)"}
        onClick={() => {
          clearHover();
          if (safeIndex <= 0 && hasOlder && onLoadOlder) {
            onLoadOlder();
          } else {
            onSelectTurn(safeIndex - 1);
          }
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
              onFocus={(event) => {
                let showForFocus = true;
                try {
                  if (
                    document.documentElement.dataset.inputModality === "pointer" &&
                    !event.currentTarget.matches(":focus-visible")
                  ) {
                    showForFocus = false;
                  }
                } catch {
                  // Ignore unsupported selector environments.
                }
                if (!showForFocus) return;
                const railHeight = navRef.current?.clientHeight || window.innerHeight;
                railHeightRef.current = railHeight;
                setFocusedDot({
                  index: dotIndex,
                  top: event.currentTarget.offsetTop,
                  railHeight,
                });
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
                  "block rounded-pill transition-[transform,background-color] duration-(--motion-fast-duration) ease-standard motion-reduce:transform-none motion-reduce:transition-none",
                  isActive
                    ? "h-5 w-2"
                    : isEdgeSmall
                      ? "size-1.5 group-hover/dot:scale-125 group-focus-visible/dot:scale-125"
                      : "size-2 group-hover/dot:scale-125 group-focus-visible/dot:scale-125",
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
        disabled={safeIndex >= cards.length - 1 && !(hasNewer && onLoadNewer)}
        aria-label={safeIndex >= cards.length - 1 && hasNewer ? "Load newer turns" : "Next turn"}
        title={safeIndex >= cards.length - 1 && hasNewer ? "Load newer turns (↓)" : "Next turn (↓)"}
        onClick={() => {
          clearHover();
          if (safeIndex >= cards.length - 1 && hasNewer && onLoadNewer) {
            onLoadNewer();
          } else {
            onSelectTurn(safeIndex + 1);
          }
        }}
        className="mt-1.5 size-7 text-tertiary hover:text-primary"
      >
        <ChevronDown aria-hidden="true" className="size-3.5" />
      </Button>

      {tooltipCard && activeTooltipDot ? (
        <div
          role="tooltip"
          data-turn-dot-tooltip=""
          style={{ top: 0, transform: `translate3d(0, ${tooltipTop}px, 0)` }}
          className="pointer-events-none absolute left-11 z-20 w-56 rounded-popover bg-popover px-3 py-2 shadow-popover"
        >
          <div className="mb-0.5 flex items-center justify-between gap-2">
            <span className="text-mini font-medium tabular-nums text-accent-text">
              {tooltipCard.index + 1} / {cards.length}
            </span>
            {tooltipCard.previewBadge ? (
              <span className="font-mono text-mini text-tertiary">{tooltipCard.previewBadge}</span>
            ) : null}
          </div>
          <p className="line-clamp-2 text-small text-primary">{tooltipCard.previewPrompt}</p>
        </div>
      ) : null}
    </nav>
  );
});

/**
 * Isolated error callout for settled/post-live cards so liveTurnStore.error is
 * never silently swallowed when `liveActive` flips false (e.g. pre-first-token
 * failures or persisted partial errors lacking `providerFailure`).
 */
const TurnDeckErrorCallout = React.memo(function TurnDeckErrorCallout({
  liveTurnStore,
  externalError,
}: {
  liveTurnStore?: LiveTurnStore;
  externalError?: string | null;
}) {
  const live = useLiveTurnSnapshot(liveTurnStore);
  const message = live?.error ?? externalError ?? null;
  if (!message) return null;
  return (
    <div className="shrink-0">
      <Callout color="red" role="alert" aria-atomic="true">
        <Text variant="small-strong" color="red">
          Generation failed
        </Text>
        <Text variant="small" color="secondary" className="mt-0.5 block">
          {message}
        </Text>
      </Callout>
    </div>
  );
});

/**
 * Completes `waitForStreamHandoff` immediately when a live turn finishes while
 * the user is viewing an earlier card (so the live card's reveal isn't mounted
 * and cannot stall for the 2,000ms fallback timeout).
 */
const HiddenLiveHandoffCompleter = React.memo(function HiddenLiveHandoffCompleter({
  liveTurnStore,
  liveTurnContext,
  onStreamHandoffComplete,
}: {
  liveTurnStore?: LiveTurnStore;
  liveTurnContext?: LiveTurnMessageListContext;
  onStreamHandoffComplete?: () => void;
}) {
  const live = useLiveTurnSnapshot(liveTurnStore);
  const streamComplete = Boolean(live?.streamComplete || liveTurnContext?.detachedStreamComplete);
  React.useEffect(() => {
    if (streamComplete) {
      onStreamHandoffComplete?.();
    }
  }, [onStreamHandoffComplete, streamComplete]);
  return null;
});

/**
 * Unified live + settled reply slot so `live -> settled` handoff NEVER unmounts
 * `AssistantBubble`, live HTML artifact iframes, `AidenUiBlock` interactive state,
 * `TranscriptImage` consent, or inner bubble scroll position.
 * Only subscribes to `liveTurnStore` while `isLive` is true so settled turns and
 * the left scrubber rail experience zero 60Hz re-renders.
 */
const TurnDeckReply = React.memo(function TurnDeckReply({
  chatId,
  isLive,
  liveTurnStore,
  liveTurnContext,
  assistantMessage,
  onStreamHandoffComplete,
  subagentsEnabled,
  settledSubagents,
  onOpenSubagent,
  onOpenRecording,
  onRetryUsageLimit,
  imageActions,
  readAloud,
  footer,
  fork,
  externalError,
  onVisualPrompt,
  compact,
  traceOpen,
  onTraceOpenChange,
  shelfExpanded,
  onShelfExpandedChange,
}: {
  chatId: string;
  isLive: boolean;
  liveTurnStore?: LiveTurnStore;
  liveTurnContext?: LiveTurnMessageListContext;
  assistantMessage?: ChatMessage;
  onStreamHandoffComplete?: () => void;
  subagentsEnabled: boolean;
  settledSubagents?: readonly SubagentRunSnapshot[];
  onOpenSubagent: (runId: string, trigger: HTMLButtonElement) => void;
  onOpenRecording: (recordingId: string) => void;
  onRetryUsageLimit?: () => void;
  imageActions?: MessageImageActions;
  readAloud?: ReadAloudActionProps;
  footer?: React.ReactNode;
  fork?: MessageForkAction;
  externalError?: string | null;
  onVisualPrompt?: GuestPromptHandler;
  compact?: boolean;
  traceOpen?: boolean;
  onTraceOpenChange?: (open: boolean) => void;
  shelfExpanded?: boolean;
  onShelfExpandedChange?: (expanded: boolean) => void;
}) {
  const live = useLiveTurnSnapshot(isLive ? liveTurnStore : undefined);
  const usageLimitWait = isLive ? (liveTurnContext?.usageLimitWait ?? null) : null;
  const now = useUsageLimitNow(usageLimitWait ?? undefined);

  const content = isLive
    ? (live?.streamingText ?? liveTurnContext?.detachedContent ?? assistantMessage?.content ?? "")
    : (assistantMessage?.content ?? "");
  const reasoning = isLive
    ? (live?.streamingReasoning ??
      liveTurnContext?.detachedReasoning ??
      assistantMessage?.reasoning ??
      null)
    : (assistantMessage?.reasoning ?? null);
  const timeline = isLive
    ? (live?.generationTimeline ??
      liveTurnContext?.detachedTimeline ??
      assistantMessage?.timeline ??
      null)
    : (assistantMessage?.timeline ?? null);
  const streamComplete = isLive
    ? Boolean(live?.streamComplete || liveTurnContext?.detachedStreamComplete)
    : true;
  const effectiveError = isLive ? (live?.error ?? externalError ?? null) : null;

  const streamingArtifacts = isLive ? live?.streamingArtifacts : undefined;
  const streamingArtifactPlacements = isLive ? live?.streamingArtifactPlacements : undefined;
  const streamingWideVisuals = isLive ? live?.streamingWideVisuals : undefined;
  const visualDrafts = isLive ? live?.visualDrafts : undefined;
  const streamingUiVisuals = isLive ? live?.streamingUiVisuals : undefined;
  const uiDrafts = isLive ? live?.uiDrafts : undefined;

  const rawAttachments = React.useMemo<readonly Attachment[]>(() => {
    if (!isLive) {
      return assistantMessage ? attachmentsShownWithVisuals(assistantMessage) : [];
    }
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
    for (const att of assistantMessage?.attachments ?? []) {
      if (!seen.has(att.id)) {
        seen.add(att.id);
        out.push(att);
      }
    }
    return out;
  }, [assistantMessage, isLive, liveTurnContext?.detachedArtifacts, streamingArtifacts]);

  const imageGeneration = useImageGenerationSlots(
    timeline,
    rawAttachments,
    streamingArtifactPlacements ?? EMPTY_IMAGE_PLACEMENTS,
    isLive,
  );

  const shownAttachments = React.useMemo<readonly Attachment[]>(
    () =>
      imageGeneration.hiddenAttachmentIds.size > 0
        ? rawAttachments.filter((att) => !imageGeneration.hiddenAttachmentIds.has(att.id))
        : rawAttachments,
    [imageGeneration.hiddenAttachmentIds, rawAttachments],
  );

  // Unified extra content (visuals, HTML artifacts, drafts, recordings, recaps,
  // MCP apps, app controls) so live -> settled keeps identical keys and never
  // unmounts iframes or AidenUiBlock interactive state.
  const extraContent = React.useMemo<React.ReactNode>(() => {
    const steps = timeline?.steps ?? [];
    const recordings = steps.filter(isRecordingStep);
    const questionnaires = steps.filter(isQuestionnaireStep);
    const extractions = steps.filter(isExtractionStep);
    const appPanels = !isLive ? (assistantMessage?.appPanels ?? []) : [];
    const hasMcpSteps =
      !isLive &&
      steps.some(
        (step) =>
          isToolStep(step) && step.toolName.includes("__") && isTerminalAgentStep(step.status),
      );

    const htmlArtifacts = isLive
      ? (streamingArtifacts && streamingArtifacts.length > 0
          ? streamingArtifacts
          : (liveTurnContext?.detachedArtifacts ?? [])
        ).filter(isChatHtmlArtifact)
      : (assistantMessage?.htmlArtifacts ?? []);
    const uiList = isLive
      ? streamingUiVisuals && streamingUiVisuals.length > 0
        ? streamingUiVisuals
        : (liveTurnContext?.detachedUiVisuals ?? [])
      : (assistantMessage?.uiVisuals ?? []);

    const visualPlacements = new Map<string, string>();
    const wideVisuals = new Set<string>();
    if (isLive) {
      if (streamingArtifactPlacements) {
        for (const [mediaId, callId] of streamingArtifactPlacements) {
          visualPlacements.set(mediaId, callId);
        }
      }
      if (streamingWideVisuals) {
        for (const mediaId of streamingWideVisuals) wideVisuals.add(mediaId);
      }
    } else {
      for (const placement of assistantMessage?.htmlArtifactPlacements ?? []) {
        visualPlacements.set(placement.mediaId, placement.toolCallId);
        if (placement.layout === "wide") wideVisuals.add(placement.mediaId);
      }
    }

    const liveHtmlDrafts = isLive && visualDrafts ? [...visualDrafts.entries()] : [];
    const liveUiDrafts = isLive && uiDrafts ? [...uiDrafts.values()] : [];
    const activeHtmlPlacementIds = new Set(
      htmlArtifacts.map((a) => visualPlacements.get(a.mediaId) ?? a.mediaId),
    );
    const activeUiIds = new Set(uiList.map((v) => v.id));
    const pendingHtmlDrafts = liveHtmlDrafts.filter(
      ([toolCallId]) => !activeHtmlPlacementIds.has(toolCallId),
    );
    const pendingUiDrafts = liveUiDrafts.filter((visual) => !activeUiIds.has(visual.id));
    const uiMessageId = assistantMessage?.id;
    const uiAttachments = isLive ? rawAttachments : assistantMessage?.attachments;

    if (
      imageGeneration.slots.length === 0 &&
      htmlArtifacts.length === 0 &&
      pendingHtmlDrafts.length === 0 &&
      uiList.length === 0 &&
      pendingUiDrafts.length === 0 &&
      recordings.length === 0 &&
      questionnaires.length === 0 &&
      extractions.length === 0 &&
      appPanels.length === 0 &&
      !hasMcpSteps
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
            placementCallId={visualPlacements.get(artifact.mediaId)}
            layout={wideVisuals.has(artifact.mediaId) ? "wide" : "column"}
          />
        ))}
        {pendingUiDrafts.map((visual) => (
          <FollowUpAwareAidenUiBlock
            key={`ui-draft:${visual.id}`}
            visual={visual}
            draft
            messageId={uiMessageId}
            attachments={uiAttachments}
            onAction={(action) => {
              if (action.kind === "send") onVisualPrompt?.(action.text, visual.id);
            }}
            onStateChange={
              uiMessageId
                ? (state) => scheduleUiVisualStateSave(chatId, uiMessageId, visual.id, state)
                : undefined
            }
          />
        ))}
        {uiList.map((visual) => (
          <FollowUpAwareAidenUiBlock
            key={`ui:${visual.id}`}
            visual={visual}
            draft={false}
            messageId={uiMessageId}
            attachments={uiAttachments}
            onAction={(action) => {
              if (action.kind === "send") onVisualPrompt?.(action.text, visual.id);
            }}
            onStateChange={
              uiMessageId
                ? (state) => scheduleUiVisualStateSave(chatId, uiMessageId, visual.id, state)
                : undefined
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
        {hasMcpSteps ? <McpAppSlot generationId={timeline?.generationId} steps={steps} /> : null}
        {appPanels.length > 0 ? (
          <React.Suspense fallback={null}>
            {appPanels.map((panel) => (
              <LazyAppControlsPanel key={panel.id} panel={panel} chatId={chatId} />
            ))}
          </React.Suspense>
        ) : null}
      </div>
    );
  }, [
    assistantMessage,
    chatId,
    imageGeneration.onRevealed,
    imageGeneration.slots,
    isLive,
    liveTurnContext?.detachedArtifacts,
    liveTurnContext?.detachedUiVisuals,
    onVisualPrompt,
    rawAttachments,
    streamingArtifactPlacements,
    streamingArtifacts,
    streamingUiVisuals,
    streamingWideVisuals,
    timeline,
    uiDrafts,
    visualDrafts,
  ]);

  const effectiveSubagents = React.useMemo<readonly SubagentRunSnapshot[] | undefined>(() => {
    if (!subagentsEnabled) return undefined;
    if (!isLive) return settledSubagents;
    const merged = mergeSubagentSnapshots(
      live?.liveSubagents ?? [],
      liveTurnContext?.detachedSubagents ?? [],
      {
        chatId,
        workspaceId: liveTurnContext?.workspaceId ?? undefined,
      },
    );
    return withSubagentApprovalWaitSnapshots(
      merged,
      liveTurnContext?.approvals ?? [],
      liveTurnContext?.chatSubagentViews ?? merged,
      liveTurnContext?.chatSubagentEscalations ?? [],
    );
  }, [
    chatId,
    isLive,
    live?.liveSubagents,
    liveTurnContext?.approvals,
    liveTurnContext?.chatSubagentEscalations,
    liveTurnContext?.chatSubagentViews,
    liveTurnContext?.detachedSubagents,
    liveTurnContext?.workspaceId,
    settledSubagents,
    subagentsEnabled,
  ]);

  const effectiveStreamingText = isLive
    ? (live?.streamingText ?? liveTurnContext?.detachedContent ?? null)
    : null;
  const streamingTextState =
    effectiveStreamingText === null ? "null" : effectiveStreamingText.length > 0 ? "text" : "empty";
  const activity = React.useMemo<AgentActivity | null>(() => {
    if (!isLive) return null;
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
    isLive,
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
    <div
      data-message-id={assistantMessage?.id}
      data-fork-message-id={!isLive && fork && assistantMessage ? assistantMessage.id : undefined}
      data-fork-kind={!isLive && fork ? "fork" : undefined}
      data-fork-has-summary={!isLive && fork?.onForkWithSummary ? "true" : undefined}
      className="flex min-h-0 max-h-full flex-1 flex-col"
    >
      <AssistantBubble
        imageScope={chatId}
        content={content}
        timeline={timeline}
        reasoning={reasoning}
        attachments={shownAttachments}
        subagents={effectiveSubagents}
        subagentReference={!isLive && subagentsEnabled ? assistantMessage?.subagents : undefined}
        streaming={isLive}
        streamComplete={streamComplete}
        onStreamHandoffComplete={isLive ? onStreamHandoffComplete : undefined}
        agentActivity={activity}
        onRetryUsageLimit={isLive ? onRetryUsageLimit : undefined}
        imageActions={!isLive || streamComplete ? imageActions : undefined}
        onOpenSubagent={onOpenSubagent}
        onOpenRecording={onOpenRecording}
        readAloud={!isLive ? readAloud : undefined}
        footer={!isLive ? footer : undefined}
        fork={!isLive ? fork : undefined}
        extraContent={extraContent}
        scrollableBody
        compact={compact}
        traceOpen={traceOpen}
        onTraceOpenChange={onTraceOpenChange}
        shelfExpanded={shelfExpanded}
        onShelfExpandedChange={onShelfExpandedChange}
      />
      {effectiveError ? (
        <div className="mt-2 shrink-0">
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
    </div>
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
  liveGroupingRef,
  findCardsRef,
  hasOlder = false,
  hasNewer = false,
  onLoadOlder,
  onLoadNewer,
  onJumpToOldest,
  onJumpToNewest,
  compact = false,
}: TurnDeckProps) {
  const liveLayout = useLiveTurnListLayout(liveTurnStore);
  const livePhase = useLiveTurnPhase(liveTurnStore ?? IDLE_LIVE_TURN_STORE);
  const liveActive = isTurnDeckLiveActive({
    hasStreamingText: liveLayout?.hasStreamingText,
    streamingRowVisibleBase: liveLayout?.streamingRowVisibleBase,
    liveImageArtifactIdsKey: liveLayout?.liveImageArtifactIdsKey,
    hasVisualDrafts: liveLayout?.hasVisualDrafts,
    isStartingGeneration: livePhase?.isStartingGeneration,
    detachedActive: liveTurnContext?.detachedActive,
    detachedContent: liveTurnContext?.detachedContent,
  });
  const handoffMessageId = liveLayout?.persistedHandoffMessageId ?? null;

  // Track the prompt that initiated the active live run (and any mid-run steered
  // prompts appended before its reply settles) so steering never strands the
  // initial prompt or remounts the live reply onto a new card prematurely.
  const [liveGroupingState, setLiveGroupingState] = React.useState<TurnDeckLiveGroupingState>(() =>
    createInitialTurnDeckLiveGrouping(chatId),
  );
  const liveGrouping = React.useMemo(
    () =>
      advanceTurnDeckLiveGrouping(liveGroupingState, {
        chatId,
        messages,
        liveActive,
        handoffMessageId,
      }),
    [chatId, handoffMessageId, liveActive, liveGroupingState, messages],
  );
  if (liveGrouping !== liveGroupingState) {
    setLiveGroupingState(liveGrouping);
  }
  React.useLayoutEffect(() => {
    if (liveGroupingRef) liveGroupingRef.current = liveGrouping;
  }, [liveGrouping, liveGroupingRef]);

  const cards = React.useMemo<TurnCard[]>(
    () =>
      buildTurnCardsWithLiveGrouping(messages, liveGrouping, {
        liveActive,
        handoffMessageId,
      }),
    [handoffMessageId, liveActive, liveGrouping, messages],
  );

  const findCardsCacheRef = React.useRef<{
    baseCards: readonly TurnCard[] | null;
    messages: readonly ChatMessage[];
    active: boolean;
    handoffId: string | null;
    grouping: TurnDeckLiveGroupingState;
    liveContent: string;
    liveTimeline: GenerationTimeline | null;
    liveArtifacts: readonly ChatArtifactV1[];
    liveUiVisuals: readonly ChatUiVisualV1[];
    result: readonly TurnCard[];
  } | null>(null);

  const getFindCards = useStableCallback((): readonly TurnCard[] => {
    const store = liveTurnStore;
    const liveSnap = store?.getSnapshot();
    const layoutSnap = store?.getListLayoutSnapshot();
    const phaseSnap = store?.getPhaseSnapshot();
    const active = isTurnDeckLiveActive({
      hasStreamingText: layoutSnap?.hasStreamingText,
      streamingRowVisibleBase: layoutSnap?.streamingRowVisibleBase,
      liveImageArtifactIdsKey: layoutSnap?.liveImageArtifactIdsKey,
      hasVisualDrafts: layoutSnap?.hasVisualDrafts,
      isStartingGeneration: phaseSnap?.isStartingGeneration,
      detachedActive: liveTurnContext?.detachedActive,
      detachedContent: liveTurnContext?.detachedContent,
    });
    const handoffId = layoutSnap?.persistedHandoffMessageId ?? null;
    const grouping = advanceTurnDeckLiveGrouping(liveGrouping, {
      chatId,
      messages,
      liveActive: active,
      handoffMessageId: handoffId,
    });
    const liveContent = liveSnap?.streamingText ?? liveTurnContext?.detachedContent ?? "";
    const liveTimeline = liveSnap?.generationTimeline ?? liveTurnContext?.detachedTimeline ?? null;
    const liveArtifacts =
      liveSnap && liveSnap.streamingArtifacts.length > 0
        ? liveSnap.streamingArtifacts
        : (liveTurnContext?.detachedArtifacts ?? EMPTY_LIVE_ARTIFACTS);
    const liveUiVisuals =
      liveSnap && liveSnap.streamingUiVisuals.length > 0
        ? liveSnap.streamingUiVisuals
        : (liveTurnContext?.detachedUiVisuals ?? EMPTY_LIVE_UI_VISUALS);

    const baseCards =
      active === liveActive && handoffId === handoffMessageId && grouping === liveGrouping
        ? cards
        : null;
    const cached = findCardsCacheRef.current;
    if (
      cached &&
      cached.baseCards === baseCards &&
      cached.messages === messages &&
      cached.active === active &&
      cached.handoffId === handoffId &&
      cached.grouping === grouping &&
      cached.liveContent === liveContent &&
      cached.liveTimeline === liveTimeline &&
      cached.liveArtifacts === liveArtifacts &&
      cached.liveUiVisuals === liveUiVisuals
    ) {
      return cached.result;
    }

    let result: readonly TurnCard[];
    if (!active) {
      result =
        baseCards ??
        buildTurnCardsWithLiveGrouping(messages, grouping, {
          liveActive: false,
          handoffMessageId: handoffId,
        });
    } else {
      const liveHtmlArtifacts = liveArtifacts.filter(isChatHtmlArtifact);
      if (baseCards) {
        let liveIndex = -1;
        for (let i = baseCards.length - 1; i >= 0; i -= 1) {
          if (baseCards[i]!.isLive) {
            liveIndex = i;
            break;
          }
        }
        if (liveIndex >= 0) {
          const patched = baseCards.slice();
          patched[liveIndex] = {
            ...baseCards[liveIndex]!,
            liveContent,
            liveTimeline,
            liveUiVisuals,
            liveHtmlArtifacts,
          };
          result = patched;
        } else {
          result = baseCards;
        }
      } else {
        result = buildTurnCardsWithLiveGrouping(messages, grouping, {
          liveActive: active,
          handoffMessageId: handoffId,
          liveSearch: {
            content: liveContent,
            timeline: liveTimeline,
            uiVisuals: liveUiVisuals,
            htmlArtifacts: liveHtmlArtifacts,
          },
        });
      }
    }

    findCardsCacheRef.current = {
      baseCards,
      messages,
      active,
      handoffId,
      grouping,
      liveContent,
      liveTimeline,
      liveArtifacts,
      liveUiVisuals,
      result,
    };
    return result;
  });

  React.useLayoutEffect(() => {
    if (!findCardsRef) return;
    findCardsRef.current = getFindCards;
    return () => {
      if (findCardsRef.current === getFindCards) findCardsRef.current = null;
    };
  }, [findCardsRef, getFindCards]);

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
  const restoreDotFocusRef = React.useRef(false);
  const navIndexRef = React.useRef(nav.index);
  const cardCountRef = React.useRef(cards.length);
  const activeCardIdRef = React.useRef<string | null>(
    cards[Math.max(0, Math.min(cards.length - 1, nav.index))]?.id ?? null,
  );
  React.useLayoutEffect(() => {
    navIndexRef.current = nav.index;
    cardCountRef.current = cards.length;
  }, [cards.length, nav.index]);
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
  const prevFirstCardIdRef = React.useRef<string | null>(cards[0]?.id ?? null);
  const prevLastCardIdRef = React.useRef<string | null>(cards[cards.length - 1]?.id ?? null);
  const pendingEdgeStepRef = React.useRef<"older" | "newer" | "oldest" | "newest" | null>(null);
  const pendingJumpMessageIdRef = React.useRef<string | null>(null);

  const clearHoverState = React.useCallback(() => {
    clearHoverRef.current?.();
  }, []);

  const requestLoadOlder = useStableCallback(() => {
    if (!hasOlder || !onLoadOlder) return false;
    pendingEdgeStepRef.current = "older";
    onLoadOlder();
    return true;
  });
  const requestLoadNewer = useStableCallback(() => {
    if (!hasNewer || !onLoadNewer) return false;
    pendingEdgeStepRef.current = "newer";
    onLoadNewer();
    return true;
  });
  const requestJumpToOldest = useStableCallback(() => {
    clearHoverState();
    if (hasOlder && onJumpToOldest) {
      pendingEdgeStepRef.current = "oldest";
      onJumpToOldest();
      return;
    }
    setNav((current) => (current.index === 0 ? current : { index: 0, dir: null }));
  });
  const requestJumpToNewest = useStableCallback(() => {
    clearHoverState();
    if (hasNewer && onJumpToNewest) {
      pendingEdgeStepRef.current = "newest";
      onJumpToNewest();
      return;
    }
    setNav((current) => {
      const last = Math.max(0, cardCountRef.current - 1);
      return current.index === last ? current : { index: last, dir: null };
    });
  });

  const lastJumpNonceRef = React.useRef<number | null>(null);
  // check-aiden-rules: allow no-unreasoned-state-sync applies imperative Find-in-chat turn jump requests and resets hover rail
  React.useEffect(() => {
    if (!jumpToTurn) return;
    if (jumpToTurn.chatId && jumpToTurn.chatId !== chatId) return;
    if (lastJumpNonceRef.current === jumpToTurn.nonce) return;
    lastJumpNonceRef.current = jumpToTurn.nonce;
    clearHoverState();
    if (jumpToTurn.messageId) {
      const targetIdx = findCardIndexByMessageId(cards, jumpToTurn.messageId);
      if (targetIdx >= 0) {
        pendingJumpMessageIdRef.current = null;
        pendingEdgeStepRef.current = null;
        setNav((current) => {
          if (targetIdx === current.index) return current;
          return { index: targetIdx, dir: targetIdx > current.index ? "down" : "up" };
        });
      } else {
        // Target message is being loaded by a window jump; snap as soon as cards includes it.
        pendingJumpMessageIdRef.current = jumpToTurn.messageId;
      }
      return;
    }
    if (jumpToTurn.index !== undefined) {
      pendingJumpMessageIdRef.current = null;
      const requestedIndex = jumpToTurn.index;
      setNav((current) => {
        const clamped = Math.max(0, Math.min(cardCountRef.current - 1, requestedIndex));
        if (clamped === current.index) return current;
        return { index: clamped, dir: clamped > current.index ? "down" : "up" };
      });
    }
  }, [cards, chatId, clearHoverState, jumpToTurn]);

  const liveCardIndex = React.useMemo(() => cards.findIndex((card) => card.isLive), [cards]);

  // Clamp or auto-snap to the newest turn when switching chats, sending a prompt,
  // paging windowed history, or starting a live turn while following the tail.
  // check-aiden-rules: allow no-unreasoned-state-sync resets wheel/hover DOM state and clamps active turn index before paint on chat switch, window paging, or tail growth
  React.useLayoutEffect(() => {
    const lastIndex = Math.max(0, cards.length - 1);
    const currentIndex = navIndexRef.current;
    const prevFirstId = prevFirstCardIdRef.current;
    const prevLastId = prevLastCardIdRef.current;
    const prevActiveId = activeCardIdRef.current;
    const nextFirstId = cards[0]?.id ?? null;
    const nextLastId = cards[cards.length - 1]?.id ?? null;

    if (prevChatIdRef.current !== chatId) {
      prevChatIdRef.current = chatId;
      prevCardCountRef.current = cards.length;
      prevLiveActiveRef.current = liveActive;
      prevFirstCardIdRef.current = nextFirstId;
      prevLastCardIdRef.current = nextLastId;
      lastJumpNonceRef.current = null;
      pendingEdgeStepRef.current = null;
      pendingJumpMessageIdRef.current = null;
      wheelGestureRef.current = createInitialWheelGestureState();
      cachedWheelTargetRef.current = { target: null, scroller: null };
      clearHoverState();
      setNav({ index: lastIndex, dir: null });
      return;
    }

    if (cards.length <= 1 && !hasOlder && !hasNewer) {
      clearHoverState();
    }

    const grew = cards.length > prevCardCountRef.current;
    const justStartedLive = liveActive && !prevLiveActiveRef.current;
    const wasAtTail = currentIndex >= Math.max(0, prevCardCountRef.current - 1);
    const currentlyOnLiveCard = liveCardIndex >= 0 && currentIndex === liveCardIndex;
    prevCardCountRef.current = cards.length;
    prevLiveActiveRef.current = liveActive;
    prevFirstCardIdRef.current = nextFirstId;
    prevLastCardIdRef.current = nextLastId;

    if (pendingJumpMessageIdRef.current) {
      const targetIdx = findCardIndexByMessageId(cards, pendingJumpMessageIdRef.current);
      if (targetIdx >= 0) {
        pendingJumpMessageIdRef.current = null;
        pendingEdgeStepRef.current = null;
        setNav({ index: targetIdx, dir: null });
        return;
      }
    }

    const anchoredIndex = prevActiveId ? cards.findIndex((card) => card.id === prevActiveId) : -1;
    const pendingEdge = pendingEdgeStepRef.current;
    if (pendingEdge === "older" && anchoredIndex > 0) {
      pendingEdgeStepRef.current = null;
      setNav({ index: anchoredIndex - 1, dir: "up" });
      return;
    }
    if (pendingEdge === "newer" && anchoredIndex >= 0 && anchoredIndex < lastIndex) {
      pendingEdgeStepRef.current = null;
      setNav({ index: anchoredIndex + 1, dir: "down" });
      return;
    }
    if (pendingEdge === "oldest" && nextFirstId !== prevFirstId) {
      pendingEdgeStepRef.current = null;
      setNav({ index: 0, dir: null });
      return;
    }
    if (pendingEdge === "newest" && nextLastId !== prevLastId) {
      pendingEdgeStepRef.current = null;
      setNav({ index: lastIndex, dir: null });
      return;
    }

    if (justStartedLive) {
      const targetIndex = liveCardIndex >= 0 ? liveCardIndex : lastIndex;
      if (targetIndex !== currentIndex) {
        setNav({ index: targetIndex, dir: targetIndex > currentIndex ? "down" : "up" });
      }
      return;
    }

    if (grew && wasAtTail && !currentlyOnLiveCard && !hasNewer && nextLastId !== prevLastId) {
      if (lastIndex !== currentIndex) {
        setNav({ index: lastIndex, dir: lastIndex > currentIndex ? "down" : "up" });
      }
      return;
    }

    // Preserve the active card when older/newer pages prepend or evict cards around it.
    if (anchoredIndex >= 0 && anchoredIndex !== currentIndex) {
      setNav({ index: anchoredIndex, dir: null });
      return;
    }

    if (currentIndex > lastIndex) {
      setNav({ index: lastIndex, dir: null });
    }
  }, [cards, chatId, clearHoverState, hasNewer, hasOlder, liveActive, liveCardIndex]);

  // Runs after the anchoring layout effect above so the next commit can anchor
  // against the previously committed active card id.
  React.useLayoutEffect(() => {
    const clamped = Math.max(0, Math.min(cards.length - 1, nav.index));
    activeCardIdRef.current = cards[clamped]?.id ?? null;
  }, [cards, nav.index]);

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

      const dir: -1 | 1 = normY > 0 ? 1 : -1;
      let scroller: HTMLElement | null = null;
      const cached = cachedWheelTargetRef.current;
      if (
        cached.target === event.target &&
        cached.scroller !== null &&
        cached.scroller.isConnected
      ) {
        const cachedState = readVerticalScrollState(cached.scroller);
        if (cachedState && (dir > 0 ? cachedState.canScrollDown : cachedState.canScrollUp)) {
          scroller = cached.scroller;
        }
      }
      if (!scroller) {
        scroller = resolveVerticalScroller(event.target, stage, dir);
        // Never cache `scroller: null`: a streaming bubble may grow and overflow
        // under the same pointer target between wheel events.
        cachedWheelTargetRef.current = scroller
          ? { target: event.target, scroller }
          : { target: null, scroller: null };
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
        if (decision.delta < 0 && navIndexRef.current <= 0) {
          requestLoadOlder();
          return;
        }
        if (decision.delta > 0 && navIndexRef.current >= cardCountRef.current - 1) {
          requestLoadNewer();
          return;
        }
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
  }, [clearHoverState, requestLoadNewer, requestLoadOlder]);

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
        event.key !== "PageDown" &&
        event.key !== "Home" &&
        event.key !== "End"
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

      if (event.key === "Home") {
        event.preventDefault();
        requestJumpToOldest();
        return;
      }
      if (event.key === "End") {
        event.preventDefault();
        requestJumpToNewest();
        return;
      }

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
            bubbleScroll.scrollBy({
              top: delta * stepPx,
              behavior: prefersReducedMotion() ? "auto" : "smooth",
            });
          }
          return;
        }
      }

      event.preventDefault();
      clearHoverState();
      if (delta < 0 && navIndexRef.current <= 0) {
        requestLoadOlder();
        return;
      }
      if (delta > 0 && navIndexRef.current >= cardCountRef.current - 1) {
        requestLoadNewer();
        return;
      }
      const onRailDot = Boolean(active?.closest("[data-turn-dot]"));
      setNav((current) => {
        const next = Math.max(0, Math.min(cardCountRef.current - 1, current.index + delta));
        if (next === current.index) return current;
        if (onRailDot) restoreDotFocusRef.current = true;
        // Routine keyboard stepping lands immediately with zero entrance motion.
        return { index: next, dir: null };
      });
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    clearHoverState,
    requestJumpToNewest,
    requestJumpToOldest,
    requestLoadNewer,
    requestLoadOlder,
  ]);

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

  const activeAssistant = activeCard?.assistantMessage;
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
  const stableOnFork = useStableCallback((messageId: string, position: ChatForkPosition) => {
    onFork?.(messageId, position);
  });
  const stableOnForkWithSummary = useStableCallback(
    (messageId: string, position: ChatForkPosition) => {
      onForkWithSummary?.(messageId, position);
    },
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
    container.scrollIntoView({
      block: "nearest",
      behavior: prefersReducedMotion() ? "auto" : "smooth",
    });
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
              data-has-rail={cards.length > 1 || hasOlder || hasNewer ? "true" : undefined}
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
                  const dir: -1 | 1 = dy > 0 ? 1 : -1;
                  const inner = readVerticalScrollState(
                    resolveVerticalScroller(start.target, stage, dir),
                  );
                  if (inner && (dy > 0 ? inner.canScrollDown : inner.canScrollUp)) return;
                }
                goToTurn(safeIndex + (dy > 0 ? 1 : -1));
              }}
              className="relative h-full min-h-0 w-full overflow-x-clip overflow-y-hidden"
            >
              {liveActive && !activeCard?.isLive ? (
                <HiddenLiveHandoffCompleter
                  liveTurnStore={liveTurnStore}
                  liveTurnContext={liveTurnContext}
                  onStreamHandoffComplete={onStreamHandoffComplete}
                />
              ) : null}

              {/* Isolated left-edge vertical turn scrubber rail (floats in left gutter so column matches Composer) */}
              {cards.length > 1 || hasOlder || hasNewer ? (
                <TurnScrubberRail
                  cards={cards}
                  safeIndex={safeIndex}
                  onSelectTurn={selectTurnFromRail}
                  hasOlder={hasOlder}
                  hasNewer={hasNewer}
                  onLoadOlder={onLoadOlder ? requestLoadOlder : undefined}
                  onLoadNewer={onLoadNewer ? requestLoadNewer : undefined}
                  clearHoverRef={clearHoverRef}
                  restoreDotFocusRef={restoreDotFocusRef}
                />
              ) : null}

              {/* Active Magnetic Turn Card Stage: keep aiden-dock-inset + chat-content-column together */}
              <div
                className={cn(
                  "relative flex h-full min-h-0 flex-col justify-start pb-8 pt-10",
                  compact ? "px-4" : "aiden-dock-inset chat-content-column",
                )}
              >
                {previousCard ? (
                  <div
                    data-chat-find-skip=""
                    className="pointer-events-none absolute inset-x-0 top-2 z-10 flex justify-center px-4"
                  >
                    <button
                      type="button"
                      data-turn-peek="previous"
                      onClick={() => goToTurn(safeIndex - 1)}
                      className="surface-popover-interactive pointer-events-auto inline-flex max-w-[min(28rem,85%)] items-center gap-1.5 rounded-button px-3 py-1 text-mini text-tertiary shadow-popover outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:text-primary motion-reduce:transition-none"
                    >
                      <ChevronUp aria-hidden="true" className="size-3 shrink-0" />
                      <span className="truncate">{previousCard.previewPrompt}</span>
                    </button>
                  </div>
                ) : hasOlder && onLoadOlder ? (
                  <div
                    data-chat-find-skip=""
                    className="pointer-events-none absolute inset-x-0 top-2 z-10 flex justify-center px-4"
                  >
                    <button
                      type="button"
                      data-turn-peek="load-older"
                      onClick={requestLoadOlder}
                      className="surface-popover-interactive pointer-events-auto inline-flex max-w-[min(28rem,85%)] items-center gap-1.5 rounded-button px-3 py-1 text-mini text-tertiary shadow-popover outline-none transition-[background-color,color] duration-(--motion-fast-duration) ease-standard hover:text-primary motion-reduce:transition-none"
                    >
                      <ChevronUp aria-hidden="true" className="size-3 shrink-0" />
                      <span className="truncate">Load earlier turns</span>
                    </button>
                  </div>
                ) : null}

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
                      "flex h-full min-h-0 w-full flex-1 flex-col gap-3 overflow-y-auto",
                      nav.dir === "down" && "turn-card-enter-down",
                      nav.dir === "up" && "turn-card-enter-up",
                    )}
                  >
                    {activeCard.userMessage ? (
                      <div className="-mx-1.5 flex max-h-[40%] shrink-0 flex-col gap-2 overflow-y-auto px-1.5 py-1">
                        <div
                          data-live-item=""
                          data-message-id={activeCard.userMessage.id}
                          data-fork-message-id={userFork ? activeCard.userMessage.id : undefined}
                          data-fork-kind={userFork ? "edit" : undefined}
                          data-fork-has-summary={userFork?.onForkWithSummary ? "true" : undefined}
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
                        {activeCard.steeredUserMessages?.map((steeredMsg) => {
                          const steeredFork: MessageForkAction | undefined =
                            onFork && !steeredMsg.notice
                              ? {
                                  onFork: () => onFork(steeredMsg.id, "before"),
                                  ...(onForkWithSummary
                                    ? {
                                        onForkWithSummary: () =>
                                          onForkWithSummary(steeredMsg.id, "before"),
                                      }
                                    : {}),
                                }
                              : undefined;
                          return (
                            <div
                              key={steeredMsg.id}
                              data-live-item=""
                              data-message-id={steeredMsg.id}
                              data-fork-message-id={steeredFork ? steeredMsg.id : undefined}
                              data-fork-kind={steeredFork ? "edit" : undefined}
                              data-fork-has-summary={
                                steeredFork?.onForkWithSummary ? "true" : undefined
                              }
                            >
                              <SafeMessageBubble
                                imageScope={chatId}
                                role="user"
                                content={steeredMsg.content}
                                attachments={steeredMsg.attachments}
                                grabbedElements={steeredMsg.grabbedElements}
                                skill={steeredMsg.skill}
                                inputSource={steeredMsg.inputSource}
                                {...(steeredMsg.fromLeadChat && leadChatLabel
                                  ? { fromLeadChat: leadChatLabel }
                                  : {})}
                                fork={steeredFork}
                              />
                            </div>
                          );
                        })}
                      </div>
                    ) : null}

                    {(activeCard.isLive && liveTurnStore) || activeCard.assistantMessage ? (
                      <TurnDeckReply
                        chatId={chatId}
                        isLive={Boolean(activeCard.isLive && liveTurnStore)}
                        liveTurnStore={liveTurnStore}
                        liveTurnContext={liveTurnContext}
                        assistantMessage={activeCard.assistantMessage}
                        onStreamHandoffComplete={onStreamHandoffComplete}
                        subagentsEnabled={subagentsEnabled}
                        settledSubagents={activeTurnSubagents}
                        onOpenSubagent={onOpenSubagent}
                        onOpenRecording={handleOpenRecording}
                        onRetryUsageLimit={onRetryUsageLimit}
                        imageActions={imageActions}
                        readAloud={
                          readAloud &&
                          activeCard.assistantMessage &&
                          readAloudMessageId === activeCard.assistantMessage.id
                            ? readAloud
                            : undefined
                        }
                        footer={settledFooter}
                        fork={assistantFork}
                        externalError={error}
                        onVisualPrompt={stableVisualPrompt}
                        compact={compact}
                        traceOpen={activeTraceOpen}
                        onTraceOpenChange={handleActiveTraceOpenChange}
                        shelfExpanded={activeShelfExpanded}
                        onShelfExpandedChange={handleActiveShelfExpandedChange}
                      />
                    ) : null}

                    {activeCard.notices.map((noticeMsg) =>
                      noticeMsg.notice ? (
                        <div
                          key={noticeMsg.id}
                          data-live-item=""
                          data-message-id={noticeMsg.id}
                          className="shrink-0"
                        >
                          <AgentNoticeCard
                            notice={noticeMsg.notice}
                            content={noticeMsg.content}
                            imageScope={chatId}
                          />
                        </div>
                      ) : noticeMsg.content ? (
                        <div
                          key={noticeMsg.id}
                          data-live-item=""
                          data-message-id={noticeMsg.id}
                          className="shrink-0"
                        >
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

                    {!activeCard.isLive && safeIndex === cards.length - 1 ? (
                      <TurnDeckErrorCallout liveTurnStore={liveTurnStore} externalError={error} />
                    ) : null}
                  </section>
                ) : null}

                {nextCard ? (
                  <div
                    data-chat-find-skip=""
                    className="pointer-events-none absolute inset-x-0 bottom-2 z-10 flex justify-center px-4"
                  >
                    <button
                      type="button"
                      data-turn-peek="next"
                      onClick={() => goToTurn(safeIndex + 1)}
                      className="surface-popover-interactive pointer-events-auto inline-flex max-w-[min(28rem,85%)] items-center gap-1.5 rounded-button px-3 py-1 text-mini text-primary shadow-popover outline-none transition-[background-color] duration-(--motion-fast-duration) ease-standard motion-reduce:transition-none"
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
