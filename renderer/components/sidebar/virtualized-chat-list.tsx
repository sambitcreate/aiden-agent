import * as React from "react";
import { flushSync } from "react-dom";
import { observeResize } from "../../lib/observe-resize";
import { rovingItems } from "../../lib/roving-rows";
import { cn } from "../../lib/ui-utils";
import { useSidebarScrollStore } from "../ui-split-view";

/** Standard one-line `SidebarListItem` min height (`min-h-9` = 36px) plus `gap-0.5` (2px). */
export const SIDEBAR_CHAT_ROW_HEIGHT_PX = 36;
export const SIDEBAR_CHAT_ROW_GAP_PX = 2;
export const SIDEBAR_CHAT_ROW_STRIDE_PX = SIDEBAR_CHAT_ROW_HEIGHT_PX + SIDEBAR_CHAT_ROW_GAP_PX;
export const DEFAULT_SIDEBAR_VIEWPORT_HEIGHT_PX = 760;
export const SIDEBAR_VIRTUAL_OVERSCAN = 8;

export interface SidebarVirtualWindowInput {
  itemCount: number;
  rowStridePx?: number;
  rowGapPx?: number;
  scrollTop: number;
  viewportHeight: number;
  listOffsetTop: number;
  overscan?: number;
}

export interface SidebarVirtualWindow {
  startIndex: number;
  endIndex: number;
  topPaddingPx: number;
  bottomPaddingPx: number;
  totalHeightPx: number;
}

/**
 * Pure visible-slice calculation for a vertical sidebar chat list inside a
 * shared scroll viewport. Returns an empty range (`startIndex === endIndex`)
 * when the list sits wholly outside the overscanned viewport so off-screen
 * sections and workspaces mount zero row components.
 */
export function computeSidebarVirtualWindow({
  itemCount,
  rowStridePx = SIDEBAR_CHAT_ROW_STRIDE_PX,
  rowGapPx = SIDEBAR_CHAT_ROW_GAP_PX,
  scrollTop,
  viewportHeight,
  listOffsetTop,
  overscan = SIDEBAR_VIRTUAL_OVERSCAN,
}: SidebarVirtualWindowInput): SidebarVirtualWindow {
  if (itemCount <= 0) {
    return {
      startIndex: 0,
      endIndex: 0,
      topPaddingPx: 0,
      bottomPaddingPx: 0,
      totalHeightPx: 0,
    };
  }
  const stride = Math.max(1, rowStridePx);
  const gap = Math.max(0, Math.min(rowGapPx, stride - 1));
  const totalHeightPx = itemCount * stride - gap;
  const effectiveViewport = Math.max(stride, viewportHeight);
  const localTop = scrollTop - listOffsetTop;
  const localBottom = localTop + effectiveViewport;
  const firstVisible = Math.floor(localTop / stride);
  const lastVisible = Math.ceil(localBottom / stride);
  const startIndex = Math.max(0, firstVisible - overscan);
  const endIndex = Math.min(itemCount, lastVisible + overscan);

  if (startIndex >= endIndex) {
    return {
      startIndex: 0,
      endIndex: 0,
      topPaddingPx: 0,
      bottomPaddingPx: 0,
      totalHeightPx,
    };
  }

  return {
    startIndex,
    endIndex,
    topPaddingPx: startIndex * stride,
    bottomPaddingPx: (itemCount - endIndex) * stride,
    totalHeightPx,
  };
}

interface ScrollMetrics {
  scrollTop: number;
  viewportHeight: number;
  listOffsetTop: number;
  hasLayout: boolean;
  rowStridePx: number;
}

export interface VirtualizedSidebarChatListProps<T> {
  items: readonly T[];
  getItemKey: (item: T) => string;
  renderItem: (item: T, index: number) => React.ReactNode;
  /** Currently open chat key; scrolled into view when it changes. */
  activeKey?: string | null;
  /**
   * Estimated offset (px) from the scroll viewport top before layout
   * measurement, so multi-section views avoid mounting off-screen sections on
   * first render or in headless DOM environments.
   */
  estimatedOffsetTop?: number;
  /** Optional explicit scroll container ref when rendered outside `<Sidebar>`. */
  scrollContainerRef?: React.RefObject<HTMLElement | null>;
  overscan?: number;
  defaultViewportHeight?: number;
  className?: string;
}

/**
 * Windowed vertical list for sidebar chat rows (`ChatRow`). Preserves normal
 * flex flow (`flex flex-col gap-0.5`) with top/bottom spacer padding so rows
 * never overlap across UI font sizes, keeps any focused row mounted in-place
 * during wheel scrolling, and advances the scroll window smoothly during
 * keyboard navigation.
 */
export function VirtualizedSidebarChatList<T>({
  items,
  getItemKey,
  renderItem,
  activeKey = null,
  estimatedOffsetTop = 0,
  scrollContainerRef,
  overscan = SIDEBAR_VIRTUAL_OVERSCAN,
  defaultViewportHeight = DEFAULT_SIDEBAR_VIEWPORT_HEIGHT_PX,
  className,
}: VirtualizedSidebarChatListProps<T>) {
  const scrollStore = useSidebarScrollStore();
  const listRef = React.useRef<HTMLDivElement>(null);
  const [focusedKey, setFocusedKey] = React.useState<string | null>(null);
  const [metrics, setMetrics] = React.useState<ScrollMetrics>(() => ({
    scrollTop: 0,
    viewportHeight: defaultViewportHeight,
    listOffsetTop: estimatedOffsetTop,
    hasLayout: false,
    rowStridePx: SIDEBAR_CHAT_ROW_STRIDE_PX,
  }));
  const lastScrolledActiveKeyRef = React.useRef<string | null>(null);

  const getScrollElement = React.useCallback((): HTMLElement | null => {
    if (scrollContainerRef?.current) return scrollContainerRef.current;
    const fromStore = scrollStore?.getViewport();
    if (fromStore) return fromStore;
    return listRef.current?.closest<HTMLElement>("[data-sidebar-scroll]") ?? null;
  }, [scrollContainerRef, scrollStore]);

  const readMetrics = React.useCallback((): ScrollMetrics => {
    const scrollEl = getScrollElement();
    const listEl = listRef.current;
    const scrollTop = scrollEl?.scrollTop ?? 0;
    const clientHeight = scrollEl?.clientHeight ?? 0;
    const hasLayout = clientHeight > 0;
    const viewportHeight = hasLayout ? clientHeight : defaultViewportHeight;
    let listOffsetTop = estimatedOffsetTop;
    if (hasLayout && scrollEl && listEl) {
      const scrollRect = scrollEl.getBoundingClientRect();
      const listRect = listEl.getBoundingClientRect();
      if (scrollRect.height > 0) {
        listOffsetTop = Math.max(0, listRect.top - scrollRect.top + scrollTop);
      }
    }
    let rowStridePx = SIDEBAR_CHAT_ROW_STRIDE_PX;
    if (hasLayout && listEl) {
      const sampleRow = listEl.querySelector<HTMLElement>("[data-roving-row]");
      const measuredHeight = sampleRow?.getBoundingClientRect().height ?? 0;
      if (measuredHeight > 0) {
        rowStridePx = Math.max(1, Math.round(measuredHeight + SIDEBAR_CHAT_ROW_GAP_PX));
      }
    }
    return { scrollTop, viewportHeight, listOffsetTop, hasLayout, rowStridePx };
  }, [defaultViewportHeight, estimatedOffsetTop, getScrollElement]);

  const syncMetrics = React.useCallback(() => {
    const next = readMetrics();
    setMetrics((current) =>
      current.scrollTop === next.scrollTop &&
      current.viewportHeight === next.viewportHeight &&
      Math.abs(current.listOffsetTop - next.listOffsetTop) < 1 &&
      current.hasLayout === next.hasLayout &&
      current.rowStridePx === next.rowStridePx
        ? current
        : next,
    );
  }, [readMetrics]);

  React.useLayoutEffect(() => {
    // check-aiden-rules: allow no-unreasoned-state-sync syncs visible window with external DOM scroll/layout metrics
    syncMetrics();
    if (scrollStore && !scrollContainerRef) {
      return scrollStore.subscribe(syncMetrics);
    }
    return undefined;
  }, [items.length, scrollContainerRef, scrollStore, syncMetrics]);

  // Attach native scroll/resize listeners in useEffect (after parent refs commit)
  // when rendered with an explicit scrollContainerRef or outside <Sidebar>.
  React.useEffect(() => {
    if (scrollStore && !scrollContainerRef) return;
    const scrollEl = getScrollElement();
    if (!scrollEl) return;
    // check-aiden-rules: allow no-unreasoned-state-sync syncs visible window with external DOM scroll container
    syncMetrics();
    scrollEl.addEventListener("scroll", syncMetrics, { passive: true });
    const stopResize = observeResize(scrollEl, syncMetrics);
    return () => {
      scrollEl.removeEventListener("scroll", syncMetrics);
      stopResize();
    };
  }, [getScrollElement, items.length, scrollContainerRef, scrollStore, syncMetrics]);

  const effectiveListOffsetTop = metrics.hasLayout ? metrics.listOffsetTop : estimatedOffsetTop;
  const effectiveViewportHeight = metrics.hasLayout
    ? metrics.viewportHeight
    : defaultViewportHeight;
  const rowStridePx = metrics.rowStridePx;
  const rowHeightPx = Math.max(1, rowStridePx - SIDEBAR_CHAT_ROW_GAP_PX);

  const windowRange = computeSidebarVirtualWindow({
    itemCount: items.length,
    rowStridePx,
    rowGapPx: SIDEBAR_CHAT_ROW_GAP_PX,
    scrollTop: metrics.scrollTop,
    viewportHeight: effectiveViewportHeight,
    listOffsetTop: effectiveListOffsetTop,
    overscan,
  });

  const focusedIndex = React.useMemo(() => {
    if (focusedKey === null) return -1;
    return items.findIndex((item) => getItemKey(item) === focusedKey);
  }, [focusedKey, getItemKey, items]);

  // Keep the active chat visible when selection changes (e.g. ⌘1–9, Cmd+K, Next/Prev).
  React.useLayoutEffect(() => {
    if (!activeKey) {
      lastScrolledActiveKeyRef.current = null;
      return;
    }
    if (lastScrolledActiveKeyRef.current === activeKey) return;
    const index = items.findIndex((item) => getItemKey(item) === activeKey);
    if (index < 0) return;
    lastScrolledActiveKeyRef.current = activeKey;
    const scrollEl = getScrollElement();
    if (!scrollEl) return;
    const currentTop = scrollEl.scrollTop;
    const itemTop = effectiveListOffsetTop + index * rowStridePx;
    const itemBottom = itemTop + rowHeightPx;
    if (itemTop < currentTop || itemBottom > currentTop + effectiveViewportHeight) {
      const nextTop = Math.max(
        0,
        Math.round(itemTop - Math.max(0, effectiveViewportHeight - rowStridePx) / 2),
      );
      scrollEl.scrollTop = nextTop;
      if (scrollStore && !scrollContainerRef) scrollStore.notify();
      else syncMetrics();
    }
  }, [
    activeKey,
    effectiveListOffsetTop,
    effectiveViewportHeight,
    getItemKey,
    getScrollElement,
    items,
    rowHeightPx,
    rowStridePx,
    scrollContainerRef,
    scrollStore,
    syncMetrics,
  ]);

  if (items.length === 0) return null;

  const hasPinnedBefore = focusedIndex >= 0 && focusedIndex < windowRange.startIndex;
  const hasPinnedAfter =
    focusedIndex >= 0 &&
    (windowRange.endIndex === 0
      ? focusedIndex >= windowRange.startIndex
      : focusedIndex >= windowRange.endIndex);
  const pinnedBeforeIndex = hasPinnedBefore ? focusedIndex : -1;
  const pinnedAfterIndex = hasPinnedAfter && !hasPinnedBefore ? focusedIndex : -1;

  const isEmptyWindow = windowRange.startIndex === windowRange.endIndex;
  const hasMoreAbove =
    windowRange.startIndex > 0 || (isEmptyWindow && metrics.scrollTop > effectiveListOffsetTop);
  const hasMoreBelow =
    windowRange.endIndex < items.length &&
    (!isEmptyWindow ||
      metrics.scrollTop + effectiveViewportHeight <
        effectiveListOffsetTop + windowRange.totalHeightPx);
  const isVirtualized = hasMoreAbove || hasMoreBelow;

  const handleFocus = (event: React.FocusEvent<HTMLDivElement>) => {
    if (!isVirtualized && focusedKey === null) return;
    const listEl = listRef.current;
    if (!listEl || !(event.target instanceof Element)) return;
    const pinnedWrapper = event.target.closest<HTMLElement>("[data-virtual-pinned-index]");
    let index = -1;
    if (pinnedWrapper && pinnedWrapper.parentElement === listEl) {
      const parsed = Number(pinnedWrapper.dataset.virtualPinnedIndex);
      if (Number.isInteger(parsed) && parsed >= 0 && parsed < items.length) index = parsed;
    } else {
      const rovingRow = event.target.closest<HTMLElement>("[data-roving-row]");
      if (rovingRow && rovingRow.parentElement === listEl) {
        let sliceOffset = 0;
        for (const child of listEl.children) {
          if (child === rovingRow) {
            index = windowRange.startIndex + sliceOffset;
            break;
          }
          if (!child.hasAttribute("data-virtual-pinned-index")) {
            sliceOffset += 1;
          }
        }
      }
    }
    if (index < 0 || index >= items.length) return;
    const key = getItemKey(items[index]!);
    if (focusedKey !== key) setFocusedKey(key);

    // Advance the scroll viewport when keyboard navigation enters the overscan margin.
    const scrollEl = getScrollElement();
    if (!scrollEl) return;
    const currentTop = scrollEl.scrollTop;
    const itemTop = effectiveListOffsetTop + index * rowStridePx;
    const itemBottom = itemTop + rowHeightPx;
    if (itemBottom > currentTop + effectiveViewportHeight) {
      scrollEl.scrollTop = Math.max(0, Math.ceil(itemBottom - effectiveViewportHeight));
      if (scrollStore && !scrollContainerRef) scrollStore.notify();
      else syncMetrics();
    } else if (itemTop < currentTop) {
      scrollEl.scrollTop = Math.max(0, Math.floor(itemTop));
      if (scrollStore && !scrollContainerRef) scrollStore.notify();
      else syncMetrics();
    }
  };

  const handleBlur = (event: React.FocusEvent<HTMLDivElement>) => {
    if (event.relatedTarget instanceof Node && listRef.current?.contains(event.relatedTarget)) {
      return;
    }
    if (focusedKey !== null) setFocusedKey(null);
  };

  const renderedRows: React.ReactNode[] = [];
  if (pinnedBeforeIndex >= 0) {
    const item = items[pinnedBeforeIndex]!;
    renderedRows.push(
      <div
        key={`pinned:${getItemKey(item)}`}
        data-virtual-pinned-index={pinnedBeforeIndex}
        className="pointer-events-auto"
        style={{
          position: "absolute",
          top: pinnedBeforeIndex * rowStridePx,
          left: 0,
          right: 0,
        }}
      >
        {renderItem(item, pinnedBeforeIndex)}
      </div>,
    );
  }
  for (let index = windowRange.startIndex; index < windowRange.endIndex; index += 1) {
    renderedRows.push(renderItem(items[index]!, index));
  }
  if (pinnedAfterIndex >= 0) {
    const item = items[pinnedAfterIndex]!;
    renderedRows.push(
      <div
        key={`pinned:${getItemKey(item)}`}
        data-virtual-pinned-index={pinnedAfterIndex}
        className="pointer-events-auto"
        style={{
          position: "absolute",
          top: pinnedAfterIndex * rowStridePx,
          left: 0,
          right: 0,
        }}
      >
        {renderItem(item, pinnedAfterIndex)}
      </div>,
    );
  }

  const containerStyle: React.CSSProperties | undefined = isEmptyWindow
    ? { height: windowRange.totalHeightPx }
    : windowRange.topPaddingPx > 0 || windowRange.bottomPaddingPx > 0
      ? {
          paddingTop: windowRange.topPaddingPx || undefined,
          paddingBottom: windowRange.bottomPaddingPx || undefined,
        }
      : undefined;

  return (
    <div
      ref={listRef}
      data-virtualized-chat-list=""
      data-virtual-total={items.length}
      data-virtual-bottom={Math.round(effectiveListOffsetTop + windowRange.totalHeightPx)}
      data-virtual-has-more-above={hasMoreAbove ? "true" : undefined}
      data-virtual-has-more-below={hasMoreBelow ? "true" : undefined}
      className={cn("relative flex flex-col gap-0.5", className)}
      style={containerStyle}
      onFocus={handleFocus}
      onBlur={handleBlur}
    >
      {renderedRows}
    </div>
  );
}

/**
 * Keeps `Home` and `End` jumping to the true first and last rows when a
 * sidebar list is virtualized past the current viewport. When all rows are
 * mounted, it does nothing and lets `useRovingRows` handle the key synchronously.
 */
export function useSidebarVirtualHomeEnd(ref: React.RefObject<HTMLElement | null>): void {
  React.useEffect(() => {
    const container = ref.current;
    if (!container) return;

    const focusEdge = (edge: "start" | "end") => {
      const items = rovingItems(container);
      const target = edge === "start" ? items[0] : items[items.length - 1];
      target?.focus();
    };

    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey ||
        event.shiftKey
      )
        return;
      if (event.key !== "Home" && event.key !== "End") return;
      if (!(event.target instanceof HTMLElement) || !event.target.matches("[data-roving-item]"))
        return;
      const scrollEl = container.querySelector<HTMLElement>("[data-sidebar-scroll]") ?? container;
      if (event.key === "Home") {
        if (!container.querySelector("[data-virtual-has-more-above='true']")) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        scrollEl.scrollTop = 0;
        flushSync(() => {
          scrollEl.dispatchEvent(new Event("scroll"));
        });
        focusEdge("start");
        return;
      }
      if (!container.querySelector("[data-virtual-has-more-below='true']")) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      const viewportHeight =
        scrollEl.clientHeight > 0 ? scrollEl.clientHeight : DEFAULT_SIDEBAR_VIEWPORT_HEIGHT_PX;
      let maxBottom = scrollEl.scrollHeight;
      for (const list of container.querySelectorAll<HTMLElement>("[data-virtual-bottom]")) {
        const bottom = Number(list.dataset.virtualBottom);
        if (Number.isFinite(bottom) && bottom > maxBottom) maxBottom = bottom;
      }
      scrollEl.scrollTop = Math.max(0, maxBottom - viewportHeight);
      flushSync(() => {
        scrollEl.dispatchEvent(new Event("scroll"));
      });
      focusEdge("end");
    };

    container.addEventListener("keydown", onKeyDown, true);
    return () => {
      container.removeEventListener("keydown", onKeyDown, true);
    };
  }, [ref]);
}
