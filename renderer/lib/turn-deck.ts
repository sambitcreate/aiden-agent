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

const TEXT_RUN_SEPARATOR = "\0";

function stripProseMarkdown(prose: string): string {
  const inlineCodes: string[] = [];
  const withCodePlaceholders = prose
    // Drop HTML comments (never rendered in DOM).
    .replace(/<!--[\s\S]*?-->/gu, TEXT_RUN_SEPARATOR)
    // Preserve inline code verbatim while isolating it as its own text run.
    .replace(/`([^`\n]+)`/gu, (_match, code: string) => {
      const idx = inlineCodes.length;
      inlineCodes.push(code);
      return `${TEXT_RUN_SEPARATOR}\uE000${idx}\uE001${TEXT_RUN_SEPARATOR}`;
    });

  const stripped = withCodePlaceholders
    // Drop reference link definitions (invisible in rendered Markdown).
    .replace(/^\s*\[[^\]]+\]:\s*\S+.*$/gmu, TEXT_RUN_SEPARATOR)
    // Drop inline images (rendered as <img> / consent button, not alt text nodes).
    .replace(/!\[[^\]]*\]\((?:[^()\\]|\\.|(?:\([^()]*\)))*\)/gu, TEXT_RUN_SEPARATOR)
    .replace(/!\[[^\]]*\]\[[^\]]*\]/gu, TEXT_RUN_SEPARATOR)
    // Keep visible label from inline links, drop URLs/titles (handling balanced parens in URLs).
    .replace(
      /\[([^\]]+)\]\((?:[^()\\]|\\.|(?:\([^()]*\)))*\)/gu,
      `${TEXT_RUN_SEPARATOR}$1${TEXT_RUN_SEPARATOR}`,
    )
    // Keep visible label from reference links.
    .replace(/\[([^\]]+)\]\[[^\]]*\]/gu, `${TEXT_RUN_SEPARATOR}$1${TEXT_RUN_SEPARATOR}`)
    // Keep visible URL text from Markdown autolinks without angle brackets.
    .replace(/<(https?:\/\/[^\s<>]+)>/gu, `${TEXT_RUN_SEPARATOR}$1${TEXT_RUN_SEPARATOR}`)
    // Drop raw HTML tags so tag names and attributes (such as href="...") are not indexed.
    .replace(/<\/?[a-zA-Z][^>\n]*>/gu, TEXT_RUN_SEPARATOR)
    // Drop horizontal rules and GFM table delimiter rows.
    .replace(/^[ \t]*(?:[-*_][ \t]*){3,}$/gmu, TEXT_RUN_SEPARATOR)
    .replace(
      /^[ \t]*\|?(?:[ \t]*:?-{2,}:?[ \t]*\|)+[ \t]*:?-{2,}:?[ \t]*\|?[ \t]*$/gmu,
      TEXT_RUN_SEPARATOR,
    )
    // Strip leading heading, blockquote, and list / task markers (rendered as CSS/inputs, not text).
    .replace(/^[ \t]*(?:#{1,6}[ \t]+|>[ \t]?)/gmu, TEXT_RUN_SEPARATOR)
    .replace(/^[ \t]*(?:[-*+]|\d+\.)[ \t]+(?:\[[ xX]\][ \t]+)?/gmu, TEXT_RUN_SEPARATOR)
    // Separate paragraph breaks so matches cannot bridge distinct DOM text nodes.
    .replace(/\n{2,}/gu, TEXT_RUN_SEPARATOR)
    // Remove inline formatting markers while preserving element text-node boundaries.
    .replace(/\*\*([^*]+)\*\*/gu, `${TEXT_RUN_SEPARATOR}$1${TEXT_RUN_SEPARATOR}`)
    .replace(/__([^_]+)__/gu, `${TEXT_RUN_SEPARATOR}$1${TEXT_RUN_SEPARATOR}`)
    .replace(/~~([^~]+)~~/gu, `${TEXT_RUN_SEPARATOR}$1${TEXT_RUN_SEPARATOR}`)
    .replace(/(^|[^\w*])\*([^*\n]+)\*(?!\*)/gu, `$1${TEXT_RUN_SEPARATOR}$2${TEXT_RUN_SEPARATOR}`)
    .replace(/(^|[^\w_])_([^_\n]+)_(?!_)/gu, `$1${TEXT_RUN_SEPARATOR}$2${TEXT_RUN_SEPARATOR}`)
    // Unescape Markdown backslash escapes.
    .replace(/\\([\\`*_{}[\]()#+\-.!|>~])/gu, "$1");

  if (inlineCodes.length === 0) return stripped;
  return stripped.replace(/\uE000(\d+)\uE001/gu, (_match, rawIdx: string) => {
    const idx = Number.parseInt(rawIdx, 10);
    return inlineCodes[idx] ?? "";
  });
}

function stripMarkdownToVisibleText(markdown: string): string {
  const lines = markdown.split("\n");
  const segments: string[] = [];
  let proseLines: string[] = [];
  let codeLines: string[] = [];
  let activeFence: { char: "`" | "~"; length: number } | null = null;

  const flushProse = () => {
    if (proseLines.length === 0) return;
    segments.push(stripProseMarkdown(proseLines.join("\n")));
    proseLines = [];
  };
  const flushCode = () => {
    if (codeLines.length === 0) return;
    segments.push(codeLines.join("\n"));
    codeLines = [];
  };

  for (const line of lines) {
    if (!activeFence) {
      const openMatch = /^[ \t]{0,3}(`{3,}|~{3,})[^\n]*$/u.exec(line);
      if (openMatch) {
        const fence = openMatch[1]!;
        flushProse();
        activeFence = { char: fence[0] as "`" | "~", length: fence.length };
        continue;
      }
      proseLines.push(line);
    } else {
      const closeMatch = /^[ \t]{0,3}(`{3,}|~{3,})[ \t]*$/u.exec(line);
      if (
        closeMatch &&
        closeMatch[1]![0] === activeFence.char &&
        closeMatch[1]!.length >= activeFence.length
      ) {
        flushCode();
        activeFence = null;
        continue;
      }
      codeLines.push(line);
    }
  }
  flushProse();
  flushCode();
  return segments.join(TEXT_RUN_SEPARATOR);
}

function visibleMessageContent(message: ChatMessage): string {
  if (message.notice) {
    const parts: string[] = [];
    if (message.notice.title) parts.push(message.notice.title);
    if (message.content) parts.push(stripMarkdownToVisibleText(message.content));
    return parts.join(TEXT_RUN_SEPARATOR);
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
  const folded = parts.length > 0 ? foldChatFindText(parts.join(TEXT_RUN_SEPARATOR)) : "";
  foldedSearchTextCache.set(message, folded);
  return folded;
}

interface LiveFoldedCacheEntry {
  liveContent: string;
  liveTimeline: GenerationTimeline | null | undefined;
  liveUiVisuals: readonly ChatUiVisualV1[] | undefined;
  liveHtmlArtifacts: readonly ChatHtmlArtifactV1[] | undefined;
  finalContent: string;
  prefixEnd: number;
  tailStart: number;
  foldedPrefix: string;
  foldedContent: string;
  foldedFull: string;
}

const MAX_LIVE_FOLDED_CACHE_ENTRIES = 8;
const liveFoldedTextCache = new Map<string, LiveFoldedCacheEntry>();

function hasUnsafeCrossParagraphConstruct(prose: string): boolean {
  const withoutComments = prose.replace(/<!--[\s\S]*?-->/gu, "");
  if (withoutComments.includes("<!--")) return true;
  const withoutInlineCode = withoutComments.replace(/`[^`\n]+`/gu, "");
  let bracketDepth = 0;
  for (let i = 0; i < withoutInlineCode.length; i += 1) {
    const ch = withoutInlineCode[i]!;
    if (ch === "\\") {
      i += 1;
      continue;
    }
    if (ch === "[") bracketDepth += 1;
    else if (ch === "]" && bracketDepth > 0) bracketDepth -= 1;
  }
  if (bracketDepth > 0) return true;
  const withoutCompleteLinks = withoutInlineCode.replace(
    /\]\((?:[^()\\]|\\.|(?:\([^()]*\)))*\)/gu,
    "",
  );
  if (withoutCompleteLinks.includes("](")) return true;
  const boldStripped = withoutCompleteLinks.replace(/\*\*([^*]+)\*\*/gu, "");
  if (boldStripped.includes("**")) return true;
  const underStripped = boldStripped.replace(/__([^_]+)__/gu, "");
  if (underStripped.includes("__")) return true;
  const strikeStripped = underStripped.replace(/~~([^~]+)~~/gu, "");
  if (strikeStripped.includes("~~")) return true;
  return false;
}

/**
 * Finds the latest `\n\n` block boundary in `chunk` that is outside any fenced
 * code block and free of cross-paragraph constructs (unclosed HTML comments,
 * links/brackets, reference definitions, or multi-line formatting markers).
 */
function findSafeMarkdownBlockSplit(
  chunk: string,
): { prefixEnd: number; tailStart: number } | null {
  if (!chunk.includes("\n\n")) return null;
  let activeFence: { char: "`" | "~"; length: number } | null = null;
  const proseLines: string[] = [];
  let latestCandidate: { prefixEnd: number; tailStart: number; proseCount: number } | null = null;
  let offset = 0;
  let sawContent = false;

  while (offset <= chunk.length) {
    const nl = chunk.indexOf("\n", offset);
    const lineEnd = nl === -1 ? chunk.length : nl;
    const line = chunk.slice(offset, lineEnd);

    if (!activeFence) {
      const openMatch = /^[ \t]{0,3}(`{3,}|~{3,})[^\n]*$/u.exec(line);
      if (openMatch) {
        const fence = openMatch[1]!;
        activeFence = { char: fence[0] as "`" | "~", length: fence.length };
        sawContent = true;
      } else if (line.length === 0) {
        if (sawContent && nl !== -1) {
          // Collapse consecutive blank lines to find the start of the next block.
          let nextOffset = nl + 1;
          while (nextOffset < chunk.length && chunk[nextOffset] === "\n") {
            nextOffset += 1;
          }
          if (nextOffset < chunk.length) {
            latestCandidate = {
              prefixEnd: offset - 1,
              tailStart: nextOffset,
              proseCount: proseLines.length,
            };
          }
        }
        proseLines.push(line);
      } else {
        sawContent = true;
        proseLines.push(line);
      }
    } else {
      const closeMatch = /^[ \t]{0,3}(`{3,}|~{3,})[ \t]*$/u.exec(line);
      if (
        closeMatch &&
        closeMatch[1]![0] === activeFence.char &&
        closeMatch[1]!.length >= activeFence.length
      ) {
        activeFence = null;
      }
    }

    if (nl === -1) break;
    offset = nl + 1;
  }

  if (!latestCandidate || latestCandidate.prefixEnd <= 0) return null;
  const tail = chunk.slice(latestCandidate.tailStart);
  if (/^[ \t]*\[[^\]]+\]:/u.test(tail)) return null;
  const prefixProse = proseLines.slice(0, latestCandidate.proseCount).join("\n");
  if (hasUnsafeCrossParagraphConstruct(prefixProse)) return null;
  return { prefixEnd: latestCandidate.prefixEnd, tailStart: latestCandidate.tailStart };
}

function joinFoldedLiveParts(
  foldedContent: string,
  uiVisuals: readonly ChatUiVisualV1[] | undefined,
  htmlArtifacts: readonly ChatHtmlArtifactV1[] | undefined,
): string {
  const titleParts: string[] = [];
  for (const visual of uiVisuals ?? []) {
    if (visual.title) titleParts.push(visual.title);
  }
  for (const artifact of htmlArtifacts ?? []) {
    if (artifact.title) titleParts.push(artifact.title);
  }
  if (titleParts.length === 0) return foldedContent;
  const foldedTitles = foldChatFindText(titleParts.join(TEXT_RUN_SEPARATOR));
  return foldedContent ? `${foldedContent}${TEXT_RUN_SEPARATOR}${foldedTitles}` : foldedTitles;
}

function setLiveFoldedCache(cardId: string, entry: LiveFoldedCacheEntry): void {
  if (liveFoldedTextCache.has(cardId)) {
    liveFoldedTextCache.delete(cardId);
  } else if (liveFoldedTextCache.size >= MAX_LIVE_FOLDED_CACHE_ENTRIES) {
    const oldestKey = liveFoldedTextCache.keys().next().value;
    if (oldestKey !== undefined) liveFoldedTextCache.delete(oldestKey);
  }
  liveFoldedTextCache.set(cardId, entry);
}

function foldedLiveCardText(card: TurnCard): string {
  const liveContent = card.liveContent ?? "";
  const liveTimeline = card.liveTimeline;
  const liveUiVisuals = card.liveUiVisuals;
  const liveHtmlArtifacts = card.liveHtmlArtifacts;
  const cached = liveFoldedTextCache.get(card.id);

  if (cached && cached.liveContent === liveContent && cached.liveTimeline === liveTimeline) {
    if (cached.liveUiVisuals === liveUiVisuals && cached.liveHtmlArtifacts === liveHtmlArtifacts) {
      return cached.foldedFull;
    }
    const foldedFull = joinFoldedLiveParts(cached.foldedContent, liveUiVisuals, liveHtmlArtifacts);
    setLiveFoldedCache(card.id, {
      ...cached,
      liveUiVisuals,
      liveHtmlArtifacts,
      foldedFull,
    });
    return foldedFull;
  }

  const finalContent = liveContent
    ? extractFinalAnswer(liveContent, liveTimeline, "", true).finalContent
    : "";

  let prefixEnd = 0;
  let tailStart = 0;
  let foldedPrefix = "";
  let foldedContent = "";

  if (finalContent) {
    const canReusePrefix =
      cached !== undefined &&
      cached.liveTimeline === liveTimeline &&
      cached.finalContent.length > 0 &&
      finalContent.length >= cached.finalContent.length &&
      finalContent.startsWith(cached.finalContent);

    if (canReusePrefix) {
      const baseTailStart = cached.tailStart;
      const tail = finalContent.slice(baseTailStart);
      const split = findSafeMarkdownBlockSplit(tail);
      if (split) {
        const newlyCompletedVisible = stripMarkdownToVisibleText(tail.slice(0, split.prefixEnd));
        const newlyCompletedFolded = newlyCompletedVisible
          ? foldChatFindText(newlyCompletedVisible)
          : "";
        if (cached.foldedPrefix && newlyCompletedFolded) {
          foldedPrefix = `${cached.foldedPrefix}${TEXT_RUN_SEPARATOR}${newlyCompletedFolded}`;
        } else {
          foldedPrefix = cached.foldedPrefix || newlyCompletedFolded;
        }
        prefixEnd = baseTailStart + split.prefixEnd;
        tailStart = baseTailStart + split.tailStart;
        const remainingTailVisible = stripMarkdownToVisibleText(tail.slice(split.tailStart));
        const remainingTailFolded = remainingTailVisible
          ? foldChatFindText(remainingTailVisible)
          : "";
        if (foldedPrefix && remainingTailFolded) {
          foldedContent = `${foldedPrefix}${TEXT_RUN_SEPARATOR}${remainingTailFolded}`;
        } else {
          foldedContent = foldedPrefix || remainingTailFolded;
        }
      } else {
        prefixEnd = cached.prefixEnd;
        tailStart = cached.tailStart;
        foldedPrefix = cached.foldedPrefix;
        const tailVisible = stripMarkdownToVisibleText(tail);
        const tailFolded = tailVisible ? foldChatFindText(tailVisible) : "";
        if (foldedPrefix && tailFolded) {
          foldedContent = `${foldedPrefix}${TEXT_RUN_SEPARATOR}${tailFolded}`;
        } else {
          foldedContent = foldedPrefix || tailFolded;
        }
      }
    } else {
      const split = findSafeMarkdownBlockSplit(finalContent);
      if (split) {
        const prefixVisible = stripMarkdownToVisibleText(finalContent.slice(0, split.prefixEnd));
        foldedPrefix = prefixVisible ? foldChatFindText(prefixVisible) : "";
        prefixEnd = split.prefixEnd;
        tailStart = split.tailStart;
        const tailVisible = stripMarkdownToVisibleText(finalContent.slice(split.tailStart));
        const tailFolded = tailVisible ? foldChatFindText(tailVisible) : "";
        if (foldedPrefix && tailFolded) {
          foldedContent = `${foldedPrefix}${TEXT_RUN_SEPARATOR}${tailFolded}`;
        } else {
          foldedContent = foldedPrefix || tailFolded;
        }
      } else {
        const visible = stripMarkdownToVisibleText(finalContent);
        foldedContent = visible ? foldChatFindText(visible) : "";
      }
    }
  }

  const foldedFull = joinFoldedLiveParts(foldedContent, liveUiVisuals, liveHtmlArtifacts);
  setLiveFoldedCache(card.id, {
    liveContent,
    liveTimeline,
    liveUiVisuals,
    liveHtmlArtifacts,
    finalContent,
    prefixEnd,
    tailStart,
    foldedPrefix,
    foldedContent,
    foldedFull,
  });
  return foldedFull;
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

export interface TurnDeckLiveGroupingState {
  chatId: string;
  liveRun: {
    promptId: string;
    handoffId: string | null;
  } | null;
  steeredToPrompt: ReadonlyMap<string, string>;
}

export interface TurnDeckLiveSearchPayload {
  content: string;
  timeline?: GenerationTimeline | null;
  uiVisuals?: readonly ChatUiVisualV1[];
  htmlArtifacts?: readonly ChatHtmlArtifactV1[];
}

export function isTurnDeckLiveActive(input: {
  hasStreamingText?: boolean;
  streamingRowVisibleBase?: boolean;
  liveImageArtifactIdsKey?: string;
  hasVisualDrafts?: boolean;
  isStartingGeneration?: boolean;
  detachedActive?: boolean;
  detachedContent?: string | null;
}): boolean {
  return Boolean(
    input.hasStreamingText ||
    input.streamingRowVisibleBase ||
    input.liveImageArtifactIdsKey ||
    input.hasVisualDrafts ||
    input.isStartingGeneration ||
    input.detachedActive ||
    (input.detachedContent !== null && input.detachedContent !== undefined),
  );
}

export function createInitialTurnDeckLiveGrouping(chatId: string): TurnDeckLiveGroupingState {
  return {
    chatId,
    liveRun: null,
    steeredToPrompt: new Map(),
  };
}

/**
 * Pure, idempotent state transition tracking the prompt that initiated the active
 * live run and any mid-run steered user messages appended before its reply settles.
 * Shared by `TurnDeck` and the `⌘F` Find adapter so both produce identical card indices.
 */
export function advanceTurnDeckLiveGrouping(
  prev: TurnDeckLiveGroupingState,
  input: {
    chatId: string;
    messages: readonly ChatMessage[];
    liveActive: boolean;
    handoffMessageId: string | null;
  },
): TurnDeckLiveGroupingState {
  const { chatId, messages, liveActive, handoffMessageId } = input;
  const chatChanged = prev.chatId !== chatId;
  let liveRun = chatChanged ? null : prev.liveRun;
  let steeredToPrompt = chatChanged ? new Map<string, string>() : prev.steeredToPrompt;

  if (
    !liveActive ||
    (liveRun && liveRun.handoffId !== null && liveRun.handoffId !== handoffMessageId)
  ) {
    liveRun = null;
  }

  if (liveActive) {
    if (!liveRun) {
      let promptId: string | null = null;
      if (handoffMessageId) {
        const handoffIdx = messages.findIndex((m) => m.id === handoffMessageId);
        for (let i = handoffIdx - 1; i >= 0; i -= 1) {
          const msg = messages[i]!;
          if (msg.notice) continue;
          if (msg.role === "user") {
            promptId = msg.id;
            break;
          }
          if (msg.role === "assistant") break;
        }
      } else {
        for (let i = messages.length - 1; i >= 0; i -= 1) {
          const msg = messages[i]!;
          if (msg.notice) continue;
          if (msg.role === "user") {
            promptId = msg.id;
            break;
          }
          if (msg.role === "assistant") break;
        }
      }
      if (promptId) {
        liveRun = { promptId, handoffId: handoffMessageId };
      }
    } else if (handoffMessageId && liveRun.handoffId !== handoffMessageId) {
      liveRun = { promptId: liveRun.promptId, handoffId: handoffMessageId };
    }

    // Any consecutive user message appended after the run's prompt before an
    // assistant reply arrives is a mid-run steer belonging to this same turn.
    if (liveRun) {
      const activePromptId = liveRun.promptId;
      const promptIdx = messages.findIndex((m) => m.id === activePromptId);
      if (promptIdx >= 0) {
        let nextMap: Map<string, string> | null = null;
        for (let i = promptIdx + 1; i < messages.length; i += 1) {
          const msg = messages[i]!;
          if (msg.notice) continue;
          if (msg.role === "assistant") break;
          if (msg.role === "user" && steeredToPrompt.get(msg.id) !== activePromptId) {
            nextMap ??= new Map(steeredToPrompt);
            nextMap.set(msg.id, activePromptId);
          }
        }
        if (nextMap) steeredToPrompt = nextMap;
      }
    }
  }

  if (!chatChanged && liveRun === prev.liveRun && steeredToPrompt === prev.steeredToPrompt) {
    return prev;
  }
  return { chatId, liveRun, steeredToPrompt };
}

export function buildTurnCardsWithLiveGrouping(
  messages: readonly ChatMessage[],
  grouping: TurnDeckLiveGroupingState,
  options: {
    liveActive: boolean;
    handoffMessageId: string | null;
    liveSearch?: TurnDeckLiveSearchPayload;
  },
): TurnCard[] {
  return buildTurnCards(messages, {
    liveActive: options.liveActive,
    persistedHandoffMessageId: options.handoffMessageId,
    livePromptMessageId: grouping.liveRun?.promptId ?? null,
    steeredToPrompt: grouping.steeredToPrompt.size > 0 ? grouping.steeredToPrompt : undefined,
    liveSearch: options.liveSearch,
  });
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
    liveSearch?: TurnDeckLiveSearchPayload;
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
