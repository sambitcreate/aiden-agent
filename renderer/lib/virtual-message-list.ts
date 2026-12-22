// Variable-height virtualizer math for MessageList.
// Keeps mounted DOM rows bounded to visible rows + overscan while preserving
// exact flex-gap spacing and prepend scroll anchoring.

import type { ChatMessage } from "./types";

/** Conversations at or below this count render directly without virtualization overhead. */
export const VIRTUALIZE_MESSAGE_THRESHOLD = 30;
/** Extra rows mounted above and below the visible viewport to prevent blank flashes while scrolling. */
export const VIRTUAL_OVERSCAN_ROWS = 6;
/** Fallback viewport height when measuring before layout or in headless DOM tests. */
export const DEFAULT_VIRTUAL_VIEWPORT_HEIGHT = 800;
/** Distance from the top of the scrollport that triggers fetching the preceding page. */
export const LOAD_OLDER_TOP_THRESHOLD_PX = 400;

export interface VirtualLayout {
  readonly count: number;
  readonly gapPx: number;
  readonly offsets: readonly number[];
  readonly heights: readonly number[];
  readonly totalHeight: number;
}

export interface VirtualRange {
  readonly startIndex: number;
  readonly endIndex: number;
  readonly topSpacerHeight: number;
  readonly bottomSpacerHeight: number;
  readonly totalHeight: number;
}

/** O(1) height estimate for unmeasured rows based on role, content length, and attachments. */
export function estimateMessageRowHeight(
  message: Pick<ChatMessage, "role" | "content" | "attachments">,
): number {
  const base = message.role === "user" ? 64 : 112;
  const text = message.content ?? "";
  const estimatedLines = Math.min(20, Math.ceil(text.length / 72));
  const attachmentExtra = message.attachments?.length ? 72 : 0;
  return Math.max(48, Math.min(600, base + estimatedLines * 22 + attachmentExtra));
}

export function computeVirtualLayout(
  messages: readonly Pick<ChatMessage, "id" | "role" | "content" | "attachments">[],
  measuredHeights: ReadonlyMap<string, number>,
  gapPx: number,
): VirtualLayout {
  const count = messages.length;
  const offsets = new Array<number>(count);
  const heights = new Array<number>(count);
  let cursor = 0;
  for (let i = 0; i < count; i += 1) {
    const message = messages[i]!;
    const measured = measuredHeights.get(message.id);
    const height =
      measured !== undefined && Number.isFinite(measured) && measured > 0
        ? measured
        : estimateMessageRowHeight(message);
    offsets[i] = cursor;
    heights[i] = height;
    cursor += height + (i < count - 1 ? gapPx : 0);
  }
  return {
    count,
    gapPx,
    offsets,
    heights,
    totalHeight: cursor,
  };
}

function findFirstIndexAtOrAfter(layout: VirtualLayout, y: number): number {
  let low = 0;
  let high = layout.count - 1;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (layout.offsets[mid]! + layout.heights[mid]! < y) {
      low = mid + 1;
    } else {
      high = mid;
    }
  }
  return low;
}

function findLastIndexAtOrBefore(layout: VirtualLayout, y: number): number {
  let low = 0;
  let high = layout.count - 1;
  while (low < high) {
    const mid = (low + high + 1) >>> 1;
    if (layout.offsets[mid]! <= y) {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  return low;
}

export function computeVirtualRange(
  layout: VirtualLayout,
  options: {
    scrollTop: number;
    viewportHeight: number;
    overscanRows?: number;
    anchorToBottom?: boolean;
  },
): VirtualRange {
  const { count, gapPx, offsets, heights, totalHeight } = layout;
  if (count === 0) {
    return {
      startIndex: 0,
      endIndex: -1,
      topSpacerHeight: 0,
      bottomSpacerHeight: 0,
      totalHeight: 0,
    };
  }
  const viewportHeight =
    Number.isFinite(options.viewportHeight) && options.viewportHeight > 0
      ? options.viewportHeight
      : DEFAULT_VIRTUAL_VIEWPORT_HEIGHT;
  const overscan = options.overscanRows ?? VIRTUAL_OVERSCAN_ROWS;
  const effectiveScrollTop = options.anchorToBottom
    ? Math.max(0, totalHeight - viewportHeight)
    : Math.max(0, options.scrollTop);
  const viewBottom = effectiveScrollTop + viewportHeight;

  const firstVisible = findFirstIndexAtOrAfter(layout, effectiveScrollTop);
  const lastVisible = findLastIndexAtOrBefore(layout, viewBottom);

  const startIndex = Math.max(0, firstVisible - overscan);
  const endIndex = Math.min(count - 1, Math.max(firstVisible, lastVisible) + overscan);

  // Inside a flex-col container with `gap: gapPx`, a non-zero top spacer adds one
  // flex gap before `startIndex`, and a non-zero bottom spacer adds one flex gap
  // after `endIndex`. Subtract `gapPx` so mounted rows sit at exact `offsets[i]`.
  const topSpacerHeight = startIndex > 0 ? Math.max(0, offsets[startIndex]! - gapPx) : 0;
  const mountedBottom = offsets[endIndex]! + heights[endIndex]!;
  const bottomSpacerHeight =
    endIndex < count - 1 ? Math.max(0, totalHeight - mountedBottom - gapPx) : 0;

  return {
    startIndex,
    endIndex,
    topSpacerHeight,
    bottomSpacerHeight,
    totalHeight,
  };
}

/**
 * When older messages are prepended before `previousFirstMessageId`, returns the
 * vertical pixel shift needed to keep `previousFirstMessageId` visually anchored.
 */
export function computePrependedHeight(
  previousFirstMessageId: string | null,
  messages: readonly Pick<ChatMessage, "id" | "role" | "content" | "attachments">[],
  measuredHeights: ReadonlyMap<string, number>,
  gapPx: number,
): number {
  if (!previousFirstMessageId || messages.length === 0) return 0;
  if (messages[0]?.id === previousFirstMessageId) return 0;
  const movedIndex = messages.findIndex((message) => message.id === previousFirstMessageId);
  if (movedIndex <= 0) return 0;
  let added = 0;
  for (let i = 0; i < movedIndex; i += 1) {
    const message = messages[i]!;
    const measured = measuredHeights.get(message.id);
    const height =
      measured !== undefined && Number.isFinite(measured) && measured > 0
        ? measured
        : estimateMessageRowHeight(message);
    added += height + gapPx;
  }
  return added;
}
