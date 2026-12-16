import type { TextQuoteInput, TextQuoteSource } from "./text-quote";

export interface RectLike {
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
  readonly left: number;
  readonly width: number;
  readonly height: number;
}

export interface QuoteToolbarPlacementInput {
  selectionRect: RectLike;
  viewportRect: RectLike;
  toolbarWidth: number;
  toolbarHeight: number;
  isBackward: boolean;
  isMultiLine: boolean;
  gap?: number;
  padding?: number;
}

export interface QuoteToolbarPlacement {
  top: number;
  left: number;
  placement: "above" | "below";
}

export interface ResolvedSelectionQuote {
  quote: TextQuoteInput;
  selectionRect: RectLike;
  isBackward: boolean;
  isMultiLine: boolean;
}

const DEFAULT_GAP_PX = 8;
const DEFAULT_PADDING_PX = 8;
const MULTI_LINE_HEIGHT_THRESHOLD_PX = 32;

function clamp(value: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(value, min), max);
}

/**
 * Computes viewport-clamped coordinates for the floating Quote toolbar.
 * Prefers placing the toolbar above short or backward selections, and below
 * longer multi-line forward selections, flipping if space is insufficient.
 * Returns `null` when the selection has scrolled completely out of the viewport.
 */
export function computeQuoteToolbarPlacement({
  selectionRect,
  viewportRect,
  toolbarWidth,
  toolbarHeight,
  isBackward,
  isMultiLine,
  gap = DEFAULT_GAP_PX,
  padding = DEFAULT_PADDING_PX,
}: QuoteToolbarPlacementInput): QuoteToolbarPlacement | null {
  if (selectionRect.width <= 0 && selectionRect.height <= 0) return null;

  const visibleHorizontally =
    selectionRect.right > viewportRect.left && selectionRect.left < viewportRect.right;
  const visibleVertically =
    selectionRect.bottom > viewportRect.top && selectionRect.top < viewportRect.bottom;
  if (!visibleHorizontally || !visibleVertically) return null;

  const preferAbove = isBackward || !isMultiLine;
  const aboveTop = selectionRect.top - toolbarHeight - gap;
  const belowTop = selectionRect.bottom + gap;
  const minTop = viewportRect.top + padding;
  const maxTop = viewportRect.bottom - toolbarHeight - padding;

  const fitsAbove = aboveTop >= minTop;
  const fitsBelow = belowTop <= maxTop;

  let placement: "above" | "below";
  let rawTop: number;
  if (preferAbove) {
    if (fitsAbove || !fitsBelow) {
      placement = "above";
      rawTop = aboveTop;
    } else {
      placement = "below";
      rawTop = belowTop;
    }
  } else {
    if (fitsBelow || !fitsAbove) {
      placement = "below";
      rawTop = belowTop;
    } else {
      placement = "above";
      rawTop = aboveTop;
    }
  }

  const top = clamp(rawTop, minTop, maxTop);
  const centerX = selectionRect.left + selectionRect.width / 2;
  const minLeft = viewportRect.left + padding;
  const maxLeft = viewportRect.right - toolbarWidth - padding;
  const left = clamp(centerX - toolbarWidth / 2, minLeft, maxLeft);

  return { top, left, placement };
}

export function isBackwardSelection(selection: Selection): boolean {
  const { anchorNode, anchorOffset, focusNode, focusOffset } = selection;
  if (!anchorNode || !focusNode) return false;
  if (anchorNode === focusNode) return focusOffset < anchorOffset;
  if (typeof anchorNode.compareDocumentPosition !== "function") return false;
  const relation = anchorNode.compareDocumentPosition(focusNode);
  // DOCUMENT_POSITION_PRECEDING === 2
  return Boolean(relation & 2);
}

function elementForNode(node: Node | null): Element | null {
  if (!node) return null;
  return node.nodeType === 1 ? (node as Element) : node.parentElement;
}

function isEditableOrIgnored(node: Node | null): boolean {
  const element = elementForNode(node);
  if (!element) return false;
  if (element.closest("input, textarea, [contenteditable='true'], [contenteditable='']")) {
    return true;
  }
  if (element.closest("[data-quote-ignore='true']")) {
    return true;
  }
  return false;
}

function intersectsStreamingReply(range: Range, scopeRoot: HTMLElement): boolean {
  const startEl = elementForNode(range.startContainer);
  const endEl = elementForNode(range.endContainer);
  const commonEl = elementForNode(range.commonAncestorContainer);
  if (
    startEl?.closest("[data-streaming-reply='true']") ||
    endEl?.closest("[data-streaming-reply='true']") ||
    commonEl?.closest("[data-streaming-reply='true']")
  ) {
    return true;
  }
  if (typeof range.intersectsNode === "function") {
    const streamingNodes = scopeRoot.querySelectorAll("[data-streaming-reply='true']");
    for (const node of streamingNodes) {
      try {
        if (range.intersectsNode(node)) return true;
      } catch {
        // Ignore detached or cross-document nodes.
      }
    }
  }
  return false;
}

export function resolveSelectionWithinScope(
  selection: Selection | null,
  scopeRoot: HTMLElement | null,
  resolveSource: (range: Range) => TextQuoteSource | null,
): ResolvedSelectionQuote | null {
  if (!selection || !scopeRoot || selection.isCollapsed || selection.rangeCount === 0) {
    return null;
  }
  const range = selection.getRangeAt(0);
  if (!scopeRoot.contains(range.startContainer) || !scopeRoot.contains(range.endContainer)) {
    return null;
  }
  if (isEditableOrIgnored(range.startContainer) || isEditableOrIgnored(range.endContainer)) {
    return null;
  }
  if (intersectsStreamingReply(range, scopeRoot)) {
    return null;
  }
  const text = selection.toString();
  if (!text.trim()) return null;

  const source = resolveSource(range);
  if (!source) return null;

  const boundingRect = range.getBoundingClientRect();
  const clientRects = typeof range.getClientRects === "function" ? range.getClientRects() : null;
  const nonEmptyRects = clientRects
    ? Array.from(clientRects).filter((rect) => rect.width > 0 || rect.height > 0)
    : [];
  const selectionRect: RectLike =
    boundingRect.width > 0 || boundingRect.height > 0
      ? boundingRect
      : (nonEmptyRects[0] ?? boundingRect);

  if (selectionRect.width <= 0 && selectionRect.height <= 0) {
    return null;
  }

  const isMultiLine =
    nonEmptyRects.length > 1 ||
    text.includes("\n") ||
    selectionRect.height > MULTI_LINE_HEIGHT_THRESHOLD_PX;

  return {
    quote: { source, text },
    selectionRect,
    isBackward: isBackwardSelection(selection),
    isMultiLine,
  };
}

const selectionChangeListeners = new Set<() => void>();
let sharedSelectionDocument: Document | null = null;

function dispatchSharedSelectionChange(): void {
  for (const listener of [...selectionChangeListeners]) {
    listener();
  }
}

/**
 * Shares a single document-level `selectionchange` listener across folded user
 * bubbles and floating selection toolbars so mounting multiple surfaces never
 * multiplies document listeners.
 */
export function subscribeDocumentSelectionChange(listener: () => void): () => void {
  if (typeof document === "undefined") return () => {};
  if (sharedSelectionDocument && sharedSelectionDocument !== document) {
    sharedSelectionDocument.removeEventListener("selectionchange", dispatchSharedSelectionChange);
    sharedSelectionDocument = null;
  }
  selectionChangeListeners.add(listener);
  if (!sharedSelectionDocument) {
    document.addEventListener("selectionchange", dispatchSharedSelectionChange);
    sharedSelectionDocument = document;
  }
  return () => {
    selectionChangeListeners.delete(listener);
    if (selectionChangeListeners.size === 0 && sharedSelectionDocument) {
      sharedSelectionDocument.removeEventListener("selectionchange", dispatchSharedSelectionChange);
      sharedSelectionDocument = null;
    }
  };
}

export function findScrollViewportRect(element: HTMLElement | null): RectLike {
  if (typeof window === "undefined") {
    return { top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 };
  }
  const windowRect: RectLike = {
    top: 0,
    left: 0,
    right: window.innerWidth,
    bottom: window.innerHeight,
    width: window.innerWidth,
    height: window.innerHeight,
  };
  if (!element) return windowRect;

  let current: HTMLElement | null = element;
  while (current) {
    const style = window.getComputedStyle(current);
    const overflowY = style.overflowY;
    const isScrollable =
      overflowY === "auto" ||
      overflowY === "scroll" ||
      overflowY === "overlay" ||
      current.hasAttribute("data-scroll-top");
    if (isScrollable) {
      const rect = current.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        return {
          top: Math.max(windowRect.top, rect.top),
          left: Math.max(windowRect.left, rect.left),
          right: Math.min(windowRect.right, rect.right),
          bottom: Math.min(windowRect.bottom, rect.bottom),
          width: Math.max(
            0,
            Math.min(windowRect.right, rect.right) - Math.max(windowRect.left, rect.left),
          ),
          height: Math.max(
            0,
            Math.min(windowRect.bottom, rect.bottom) - Math.max(windowRect.top, rect.top),
          ),
        };
      }
    }
    current = current.parentElement;
  }
  return windowRect;
}
