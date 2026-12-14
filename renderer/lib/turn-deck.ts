import type { ChatMessage } from "./types";
import { activityIssueCount } from "./agent-steps";
import { withoutGrabbedElementThumbnails } from "../shared/browser-element-grab";
import { isCanonicalRasterImageMimeType } from "../shared/attachment-contract";
import type { ChatUiVisualV1 } from "../shared/aiden-ui/types";
import type { ChatHtmlArtifactV1 } from "../shared/chat-artifacts";
import { isToolStep, type GenerationTimeline } from "../shared/generation-timeline";
import {
  FILE_MUTATION_TOOLS,
  READ_ONLY_TOOLS,
  extractFinalAnswer,
  normalizeWorkspaceRelativePath,
} from "./turn-outcomes";
import { foldChatFindText } from "./chat-find";

export type TurnDotKind = "live" | "issue" | "diff" | "media" | "plain";

export interface TurnCard {
  id: string;
  index: number;
  userMessage?: ChatMessage;
  /** Mid-run steered user messages delivered to the same turn before its reply settled. */
  steeredUserMessages?: ChatMessage[];
  assistantMessage?: ChatMessage;
  notices: ChatMessage[];
  isLive: boolean;
  dotKind: TurnDotKind;
  previewPrompt: string;
  previewBadge?: string;
  /** Optional live-turn search payload supplied by `⌘F` find adapters. */
  liveContent?: string;
  liveTimeline?: GenerationTimeline | null;
  liveUiVisuals?: readonly ChatUiVisualV1[];
  liveHtmlArtifacts?: readonly ChatHtmlArtifactV1[];
}

export interface DotWindow {
  start: number;
  end: number;
  indices: number[];
  hasEarlier: boolean;
  hasLater: boolean;
}

/**
 * Tracks trackpad inertia across wheel events so a single energetic macOS flick
 * (which emits 40-80 decaying wheel events over 600-1200ms) never double-skips
 * turns or spills from a long bubble's edge into the next turn.
 */
export interface WheelGestureState {
  lastEventAt: number;
  lastAbsDeltaY: number;
  lastDir: -1 | 0 | 1;
  locked: boolean;
  lockedAt: number;
}

export function createInitialWheelGestureState(): WheelGestureState {
  return {
    lastEventAt: 0,
    lastAbsDeltaY: 0,
    lastDir: 0,
    locked: false,
    lockedAt: 0,
  };
}

export interface WheelTurnInput {
  deltaX: number;
  deltaY: number;
  /** `WheelEvent.deltaMode`: 0 = pixels, 1 = lines, 2 = pages. */
  deltaMode?: number;
  /** Viewport height in px (used only when `deltaMode === 2`). */
  viewportHeight?: number;
  now: number;
  gesture: WheelGestureState;
  /** Inner scroll state when the wheel originated inside a scrollable bubble/element. */
  innerScroll?: {
    canScrollUp: boolean;
    canScrollDown: boolean;
  } | null;
}

export type WheelTurnDecision =
  | { action: "ignore"; nextGesture: WheelGestureState }
  | { action: "inner-scroll"; nextGesture: WheelGestureState }
  | { action: "absorb-momentum"; nextGesture: WheelGestureState }
  | { action: "step"; delta: -1 | 1; nextGesture: WheelGestureState };

export const WHEEL_MIN_DELTA_PX = 6;
const WHEEL_LINE_HEIGHT_PX = 32;
/** Idle pause between wheel events that cleanly ends a trackpad momentum tail. */
export const WHEEL_IDLE_RESET_MS = 100;
/** Minimum time after a flip before a sharp re-acceleration can trigger a second flip. */
export const WHEEL_REFRACTORY_MS = 110;
/** Short detent debounce for discrete notched mouse wheels (`deltaMode === 1`). */
export const WHEEL_DISCRETE_COOLDOWN_MS = 55;

type DotSummary = { dotKind: TurnDotKind; previewBadge?: string };
const dotSummaryCache = new WeakMap<ChatMessage, DotSummary>();
const previewTextCache = new WeakMap<ChatMessage, string>();
const defaultCardsCache = new WeakMap<readonly ChatMessage[], TurnCard[]>();
const foldedSearchTextCache = new WeakMap<ChatMessage, string>();

const PLAIN_DOT: DotSummary = { dotKind: "plain" };

function stripMarkdownToVisibleText(markdown: string): string {
  return (
    markdown
      // Drop HTML comments (never rendered in DOM).
      .replace(/<!--[\s\S]*?-->/gu, "")
      // Drop reference link definitions (invisible in rendered Markdown).
      .replace(/^\s*\[[^\]]+\]:\s*\S+.*$/gmu, "")
      // Drop inline images (rendered as <img> / consent button, not alt text nodes).
      .replace(/!\[[^\]]*\]\((?:[^()\\]|\\.|(?:\([^()]*\)))*\)/gu, "")
      .replace(/!\[[^\]]*\]\[[^\]]*\]/gu, "")
      // Keep visible label from inline links, drop URLs/titles (handling balanced parens in URLs).
      .replace(/\[([^\]]+)\]\((?:[^()\\]|\\.|(?:\([^()]*\)))*\)/gu, "$1")
      // Keep visible label from reference links.
      .replace(/\[([^\]]+)\]\[[^\]]*\]/gu, "$1")
      // Drop horizontal rules and GFM table delimiter rows.
      .replace(/^[ \t]*(?:[-*_][ \t]*){3,}$/gmu, "")
      .replace(/^[ \t]*\|?(?:[ \t]*:?-{2,}:?[ \t]*\|)+[ \t]*:?-{2,}:?[ \t]*\|?[ \t]*$/gmu, "")
      // Drop fenced code block delimiters while keeping the code body.
      .replace(/^[ \t]*(?:```|~~~)[^\n]*$/gmu, "")
      // Strip leading heading, blockquote, and list / task markers (rendered as CSS/inputs, not text).
      .replace(/^[ \t]*(?:#{1,6}[ \t]+|>[ \t]?)/gmu, "")
      .replace(/^[ \t]*(?:[-*+]|\d+\.)[ \t]+(?:\[[ xX]\][ \t]+)?/gmu, "")
      // Remove inline formatting markers.
      .replace(/`([^`]+)`/gu, "$1")
      .replace(/\*\*([^*]+)\*\*/gu, "$1")
      .replace(/__([^_]+)__/gu, "$1")
      .replace(/~~([^~]+)~~/gu, "$1")
      .replace(/(^|[^\w*])\*([^*\n]+)\*(?!\*)/gu, "$1$2")
      .replace(/(^|[^\w_])_([^_\n]+)_(?!_)/gu, "$1$2")
      // Unescape Markdown backslash escapes.
      .replace(/\\([\\`*_{}[\]()#+\-.!|>~])/gu, "$1")
  );
}

function visibleMessageContent(message: ChatMessage): string {
  if (message.notice) {
    const parts: string[] = [];
    if (message.notice.title) parts.push(message.notice.title);
    if (message.content) parts.push(stripMarkdownToVisibleText(message.content));
    return parts.join("\n");
  }
  if (!message.content) return "";
  if (message.role !== "assistant") return message.content;
  const extracted = extractFinalAnswer(message.content, message.timeline, "", false);
  return stripMarkdownToVisibleText(extracted.finalContent);
}

function foldedMessageText(message: ChatMessage): string {
  const hit = foldedSearchTextCache.get(message);
  if (hit !== undefined) return hit;
  const parts: string[] = [];
  const visible = visibleMessageContent(message);
  if (visible) parts.push(visible);
  for (const visual of message.uiVisuals ?? []) {
    if (visual.title) parts.push(visual.title);
  }
  for (const artifact of message.htmlArtifacts ?? []) {
    if (artifact.title) parts.push(artifact.title);
  }
  const folded = parts.length > 0 ? foldChatFindText(parts.join("\n")) : "";
  foldedSearchTextCache.set(message, folded);
  return folded;
}

function foldedLiveCardText(card: TurnCard): string {
  const parts: string[] = [];
  if (card.liveContent) {
    const extracted = extractFinalAnswer(card.liveContent, card.liveTimeline, "", true);
    const visible = stripMarkdownToVisibleText(extracted.finalContent);
    if (visible) parts.push(visible);
  }
  for (const visual of card.liveUiVisuals ?? []) {
    if (visual.title) parts.push(visual.title);
  }
  for (const artifact of card.liveHtmlArtifacts ?? []) {
    if (artifact.title) parts.push(artifact.title);
  }
  return parts.length > 0 ? foldChatFindText(parts.join("\n")) : "";
}

export function normalizeWheelDelta(delta: number, deltaMode = 0, viewportHeight = 600): number {
  if (deltaMode === 1) return delta * WHEEL_LINE_HEIGHT_PX;
  if (deltaMode === 2) return delta * Math.max(120, viewportHeight);
  return delta;
}

function summarizeAssistantDot(message: ChatMessage | undefined): DotSummary {
  if (!message) return PLAIN_DOT;
  const cached = dotSummaryCache.get(message);
  if (cached) return cached;

  const summary = computeAssistantDot(message);
  dotSummaryCache.set(message, summary);
  return summary;
}

function computeAssistantDot(message: ChatMessage): DotSummary {
  const timeline = message.timeline;
  if (
    message.providerFailure ||
    (timeline && (timeline.claimCheck || activityIssueCount(timeline) > 0))
  ) {
    return { dotKind: "issue", previewBadge: "Issue" };
  }

  let editedFiles = 0;
  let seenPaths: Set<string> | null = null;
  for (const step of timeline?.steps ?? []) {
    if (!isToolStep(step) || step.status !== "completed") continue;
    if (READ_ONLY_TOOLS.has(step.toolName)) continue;
    if (FILE_MUTATION_TOOLS.has(step.toolName) || step.producedFile || step.lineChanges) {
      const rawPath = step.producedFile?.relativePath ?? step.target;
      const key = normalizeWorkspaceRelativePath(rawPath) ?? rawPath ?? step.id;
      seenPaths ??= new Set<string>();
      if (!seenPaths.has(key)) {
        seenPaths.add(key);
        editedFiles += 1;
      }
    }
  }
  if (editedFiles > 0) {
    return {
      dotKind: "diff",
      previewBadge: editedFiles === 1 ? "1 file" : `${editedFiles} files`,
    };
  }

  const visualCount = (message.htmlArtifacts?.length ?? 0) + (message.uiVisuals?.length ?? 0);
  if (visualCount > 0) {
    return {
      dotKind: "media",
      previewBadge: visualCount === 1 ? "Visual" : `${visualCount} visuals`,
    };
  }

  if (message.attachments && message.attachments.length > 0) {
    let imageCount = 0;
    for (const att of withoutGrabbedElementThumbnails(message.attachments)) {
      if (
        att.kind === "image" &&
        isCanonicalRasterImageMimeType(att.mimeType) &&
        Boolean(att.data || att.url?.startsWith("aiden-attachment:"))
      ) {
        imageCount += 1;
      }
    }
    if (imageCount > 0) {
      return {
        dotKind: "media",
        previewBadge: imageCount === 1 ? "1 image" : `${imageCount} images`,
      };
    }
  }

  return PLAIN_DOT;
}

function previewTextForMessage(message: ChatMessage): string {
  const cached = previewTextCache.get(message);
  if (cached !== undefined) return cached;
  // Bound whitespace scanning to a short prefix so 50KB pasted prompts stay O(1).
  const raw = message.content;
  const sample = raw.length > 512 ? raw.slice(0, 512) : raw;
  const trimmed = sample.trim();
  const result = trimmed
    ? (() => {
        const singleLine = trimmed.replace(/\s+/gu, " ");
        return singleLine.length > 96 || raw.length > 512
          ? `${singleLine.slice(0, 95)}…`
          : singleLine;
      })()
    : "";
  previewTextCache.set(message, result);
  return result;
}

function previewPromptText(
  user: ChatMessage | undefined,
  assistant: ChatMessage | undefined,
): string {
  const userText = user ? previewTextForMessage(user) : "";
  if (userText) return userText;
  const assistantText = assistant ? previewTextForMessage(assistant) : "";
  if (assistantText) return assistantText;
  if (user?.attachments?.length) {
    return user.attachments.length === 1
      ? `Attachment: ${user.attachments[0]!.name}`
      : `${user.attachments.length} attachments`;
  }
  return "Reply";
}

/**
 * Groups persisted messages (plus an optional in-flight live turn) into atomic
 * magnetic TurnCards. Guarantees zero dropped messages and stable card IDs
 * across the live-to-persisted stream handoff.
 */
export function buildTurnCards(
  messages: readonly ChatMessage[],
  options?: {
    liveActive?: boolean;
    persistedHandoffMessageId?: string | null;
    livePromptMessageId?: string | null;
    steeredToPrompt?: ReadonlyMap<string, string>;
    liveSearch?: {
      content: string;
      timeline?: GenerationTimeline | null;
      uiVisuals?: readonly ChatUiVisualV1[];
      htmlArtifacts?: readonly ChatHtmlArtifactV1[];
    };
  },
): TurnCard[] {
  const liveActive = Boolean(options?.liveActive);
  const handoffId = options?.persistedHandoffMessageId ?? null;
  const livePromptId = options?.livePromptMessageId ?? null;
  const steeredToPrompt = options?.steeredToPrompt;
  const liveSearch = options?.liveSearch;
  const canUseDefaultCache =
    !liveActive && !handoffId && !livePromptId && !steeredToPrompt?.size && !liveSearch;
  if (canUseDefaultCache) {
    const cached = defaultCardsCache.get(messages);
    if (cached) return cached;
  }
  const raw: Array<{
    id: string;
    userMessage?: ChatMessage;
    steeredUserMessages?: ChatMessage[];
    assistantMessage?: ChatMessage;
    notices: ChatMessage[];
    isLive: boolean;
  }> = [];

  for (const message of messages) {
    if (message.notice) {
      const current = raw[raw.length - 1];
      if (current) {
        current.notices.push(message);
      } else {
        raw.push({ id: `notice:${message.id}`, notices: [message], isLive: false });
      }
      continue;
    }

    if (message.role === "user") {
      const current = raw[raw.length - 1];
      const belongsAsSteer = Boolean(
        current &&
        current.userMessage &&
        !current.assistantMessage &&
        ((liveActive && livePromptId && current.userMessage.id === livePromptId) ||
          (steeredToPrompt && steeredToPrompt.get(message.id) === current.userMessage.id)),
      );
      if (belongsAsSteer && current) {
        current.steeredUserMessages ??= [];
        current.steeredUserMessages.push(message);
        continue;
      }
      raw.push({
        id: `turn:${message.id}`,
        userMessage: message,
        notices: [],
        isLive: false,
      });
      continue;
    }

    if (message.role === "assistant") {
      const current = raw[raw.length - 1];
      const isHandoff = Boolean(liveActive && handoffId && message.id === handoffId);
      if (current && current.userMessage && !current.assistantMessage) {
        current.assistantMessage = message;
        current.isLive = isHandoff;
      } else {
        raw.push({
          id: `turn:${message.id}`,
          assistantMessage: message,
          notices: [],
          isLive: isHandoff,
        });
      }
      continue;
    }

    // System or other non-notice messages attach to a standalone card rather than disappearing.
    raw.push({
      id: `turn:${message.id}`,
      notices: [message],
      isLive: false,
    });
  }

  if (liveActive && !raw.some((card) => card.isLive)) {
    const promptOwner = livePromptId
      ? raw.find(
          (card) =>
            card.userMessage?.id === livePromptId &&
            (!card.assistantMessage ||
              (handoffId !== null && card.assistantMessage.id === handoffId)),
        )
      : undefined;
    if (promptOwner) {
      promptOwner.isLive = true;
    } else {
      const last = raw[raw.length - 1];
      if (last && last.userMessage && !last.assistantMessage) {
        last.isLive = true;
      } else {
        raw.push({
          id: "turn:live",
          notices: [],
          isLive: true,
        });
      }
    }
  }

  const built = raw.map((card, index) => {
    const summary = card.isLive
      ? { dotKind: "live" as const, previewBadge: "Working…" }
      : summarizeAssistantDot(card.assistantMessage);
    return {
      ...card,
      index,
      dotKind: summary.dotKind,
      previewPrompt: previewPromptText(card.userMessage, card.assistantMessage),
      previewBadge: summary.previewBadge,
      ...(card.isLive && liveSearch
        ? {
            liveContent: liveSearch.content,
            liveTimeline: liveSearch.timeline,
            liveUiVisuals: liveSearch.uiVisuals,
            liveHtmlArtifacts: liveSearch.htmlArtifacts,
          }
        : {}),
    };
  });
  if (canUseDefaultCache) {
    defaultCardsCache.set(messages, built);
  }
  return built;
}

/**
 * Computes a bounded sliding window of dot indices so even a 200-turn chat
 * renders at most `maxDots` DOM nodes in the left scrubber rail.
 */
export function computeVisibleDotWindow(
  total: number,
  activeIndex: number,
  maxDots = 11,
): DotWindow {
  if (total <= 0) {
    return { start: 0, end: -1, indices: [], hasEarlier: false, hasLater: false };
  }
  const safeMax = Math.max(3, Math.trunc(maxDots));
  const clampedActive = Math.max(0, Math.min(total - 1, activeIndex));
  if (total <= safeMax) {
    return {
      start: 0,
      end: total - 1,
      indices: Array.from({ length: total }, (_, i) => i),
      hasEarlier: false,
      hasLater: false,
    };
  }
  const half = Math.floor(safeMax / 2);
  let start = clampedActive - half;
  let end = start + safeMax - 1;
  if (start < 0) {
    start = 0;
    end = safeMax - 1;
  } else if (end >= total) {
    end = total - 1;
    start = Math.max(0, end - safeMax + 1);
  }
  const indices: number[] = [];
  for (let i = start; i <= end; i += 1) {
    indices.push(i);
  }
  return {
    start,
    end,
    indices,
    hasEarlier: start > 0,
    hasLater: end < total - 1,
  };
}

/**
 * Inertia-aware magnetic wheel state machine:
 * - Normalizes `deltaMode` (lines/pages/pixels) so discrete external mice work.
 * - Ignores horizontal gestures (reserved for OutcomeShelf) and tiny noise.
 * - Lets long AI bubbles scroll internally first, locking out trailing inertia
 *   at the edge until the user pauses or explicitly flicks again.
 * - Keeps same-direction decaying macOS trackpad momentum tails locked so one
 *   flick always equals exactly one turn step.
 */
export interface TurnCardMatch {
  cardIndex: number;
  localIndex: number;
}

/**
 * Search across all TurnDeck cards (user prompt, assistant reply, notices, visual
 * titles) so ⌘F works natively inside TurnDeck without mounting off-screen cards
 * or falling back to classic scroll.
 */
export function findTurnCardMatches(
  cards: readonly TurnCard[],
  rawQuery: string,
  limit = 1000,
): TurnCardMatch[] {
  if (!rawQuery.trim()) return [];
  const needle = foldChatFindText(rawQuery);
  const out: TurnCardMatch[] = [];
  for (let cardIndex = 0; cardIndex < cards.length && out.length < limit; cardIndex += 1) {
    const card = cards[cardIndex]!;
    let localIndex = 0;
    const scan = (haystack: string) => {
      if (!haystack) return;
      let from = 0;
      while (out.length < limit) {
        const idx = haystack.indexOf(needle, from);
        if (idx === -1) break;
        out.push({ cardIndex, localIndex });
        localIndex += 1;
        from = idx + needle.length;
      }
    };
    if (card.userMessage) scan(foldedMessageText(card.userMessage));
    for (const steered of card.steeredUserMessages ?? []) {
      scan(foldedMessageText(steered));
    }
    if (card.isLive && card.liveContent !== undefined) {
      scan(foldedLiveCardText(card));
    } else if (card.assistantMessage) {
      scan(foldedMessageText(card.assistantMessage));
    }
    for (const notice of card.notices) {
      scan(foldedMessageText(notice));
    }
  }
  return out;
}

export function decideWheelTurnStep({
  deltaX,
  deltaY,
  deltaMode = 0,
  viewportHeight = 600,
  now,
  gesture,
  innerScroll,
}: WheelTurnInput): WheelTurnDecision {
  const normX = normalizeWheelDelta(deltaX, deltaMode, viewportHeight);
  const normY = normalizeWheelDelta(deltaY, deltaMode, viewportHeight);
  const absY = Math.abs(normY);

  if (Math.abs(normX) > absY || absY < WHEEL_MIN_DELTA_PX) {
    return { action: "ignore", nextGesture: gesture };
  }

  const dir: -1 | 1 = normY > 0 ? 1 : -1;
  const idleGap = now - gesture.lastEventAt;
  const isDiscreteWheel = deltaMode === 1;
  const sameStream = gesture.lastDir === dir && idleGap < WHEEL_IDLE_RESET_MS;

  if (innerScroll) {
    const canScrollInDirection = dir > 0 ? innerScroll.canScrollDown : innerScroll.canScrollUp;
    if (canScrollInDirection) {
      return {
        action: "inner-scroll",
        nextGesture: {
          lastEventAt: now,
          lastAbsDeltaY: absY,
          lastDir: dir,
          locked: true,
          lockedAt: now,
        },
      };
    }
  }

  // Discrete notched mice (`deltaMode === 1`) emit one event per physical click
  // with no macOS momentum tail; use a short detent cooldown so rapid clicks
  // step crisply instead of locking out forever.
  if (isDiscreteWheel) {
    if (
      gesture.locked &&
      gesture.lastDir === dir &&
      now - gesture.lockedAt < WHEEL_DISCRETE_COOLDOWN_MS
    ) {
      return {
        action: "absorb-momentum",
        nextGesture: {
          ...gesture,
          lastEventAt: now,
          lastAbsDeltaY: absY,
          lastDir: dir,
        },
      };
    }
  } else if (gesture.locked && sameStream) {
    const pastRefractory = now - gesture.lockedAt >= WHEEL_REFRACTORY_MS;
    const sharpReacceleration = pastRefractory && absY > gesture.lastAbsDeltaY * 1.45 + 6;
    if (!sharpReacceleration) {
      return {
        action: "absorb-momentum",
        nextGesture: {
          ...gesture,
          lastEventAt: now,
          lastAbsDeltaY: absY,
          lastDir: dir,
        },
      };
    }
  }

  return {
    action: "step",
    delta: dir,
    nextGesture: {
      lastEventAt: now,
      lastAbsDeltaY: absY,
      lastDir: dir,
      locked: true,
      lockedAt: now,
    },
  };
}
