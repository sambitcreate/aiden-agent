import * as React from "react";
import { createPortal } from "react-dom";
import { Quote } from "lucide-react";
import {
  computeQuoteToolbarPlacement,
  findScrollViewportRect,
  resolveSelectionWithinScope,
  subscribeDocumentSelectionChange,
  type QuoteToolbarPlacement,
} from "../lib/selection-quote";
import type { TextQuoteInput, TextQuoteSource } from "../lib/text-quote";

const DEFAULT_TOOLBAR_WIDTH = 86;
const DEFAULT_TOOLBAR_HEIGHT = 30;

export interface SelectionQuoteToolbarProps {
  containerRef: React.RefObject<HTMLElement | null>;
  resolveSource: (range: Range) => TextQuoteSource | null;
  onQuote: (quote: TextQuoteInput) => void;
  disabled?: boolean;
}

interface VisibleToolbarState {
  quote: TextQuoteInput;
  placement: QuoteToolbarPlacement;
}

/**
 * Floating Quote pill that appears when a non-empty text selection settles
 * inside `containerRef`. Stays hidden while the user drags a selection, while
 * a reply streams over the selected range, or when scrolled out of view.
 */
export function SelectionQuoteToolbar({
  containerRef,
  resolveSource,
  onQuote,
  disabled = false,
}: SelectionQuoteToolbarProps) {
  const [visible, setVisible] = React.useState<VisibleToolbarState | null>(null);
  const toolbarRef = React.useRef<HTMLDivElement | null>(null);
  const draggingRef = React.useRef(false);
  const dismissedRef = React.useRef(false);
  const rafRef = React.useRef<number | null>(null);
  const resolveSourceRef = React.useRef(resolveSource);
  const onQuoteRef = React.useRef(onQuote);

  React.useLayoutEffect(() => {
    resolveSourceRef.current = resolveSource;
    onQuoteRef.current = onQuote;
  }, [onQuote, resolveSource]);

  const cancelScheduled = React.useCallback(() => {
    if (rafRef.current !== null && typeof window !== "undefined") {
      window.cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
  }, []);

  const evaluateSelection = React.useCallback(() => {
    if (disabled || draggingRef.current || dismissedRef.current || typeof window === "undefined") {
      setVisible(null);
      return;
    }
    const container = containerRef.current;
    const selection = typeof window.getSelection === "function" ? window.getSelection() : null;
    const resolved = resolveSelectionWithinScope(selection, container, resolveSourceRef.current);
    if (!resolved) {
      setVisible(null);
      return;
    }
    const viewportRect = findScrollViewportRect(container);
    const toolbarRect = toolbarRef.current?.getBoundingClientRect();
    const toolbarWidth =
      toolbarRect && toolbarRect.width > 0 ? toolbarRect.width : DEFAULT_TOOLBAR_WIDTH;
    const toolbarHeight =
      toolbarRect && toolbarRect.height > 0 ? toolbarRect.height : DEFAULT_TOOLBAR_HEIGHT;

    const placement = computeQuoteToolbarPlacement({
      selectionRect: resolved.selectionRect,
      viewportRect,
      toolbarWidth,
      toolbarHeight,
      isBackward: resolved.isBackward,
      isMultiLine: resolved.isMultiLine,
    });
    if (!placement) {
      setVisible(null);
      return;
    }
    setVisible({ quote: resolved.quote, placement });
  }, [containerRef, disabled]);

  const scheduleEvaluate = React.useCallback(() => {
    if (typeof window === "undefined") return;
    cancelScheduled();
    rafRef.current = window.requestAnimationFrame(() => {
      rafRef.current = null;
      evaluateSelection();
    });
  }, [cancelScheduled, evaluateSelection]);

  React.useEffect(() => {
    if (disabled) {
      cancelScheduled();
      return;
    }
    if (typeof document === "undefined" || typeof window === "undefined") return;

    const onPointerDown = (event: PointerEvent) => {
      // Clicking the floating toolbar itself must not collapse or hide before click runs.
      if (toolbarRef.current?.contains(event.target as Node)) return;
      draggingRef.current = true;
      dismissedRef.current = false;
      cancelScheduled();
      setVisible(null);
    };

    const onPointerUp = () => {
      if (!draggingRef.current) return;
      draggingRef.current = false;
      scheduleEvaluate();
    };

    const onSelectionChange = () => {
      dismissedRef.current = false;
      if (draggingRef.current) return;
      scheduleEvaluate();
    };

    const onScrollOrResize = () => {
      if (draggingRef.current || dismissedRef.current) return;
      scheduleEvaluate();
    };

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        dismissedRef.current = true;
        cancelScheduled();
        setVisible(null);
      }
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("pointerup", onPointerUp, true);
    window.addEventListener("pointercancel", onPointerUp, true);
    const unsubscribeSelectionChange = subscribeDocumentSelectionChange(onSelectionChange);
    document.addEventListener("scroll", onScrollOrResize, true);
    window.addEventListener("resize", onScrollOrResize);
    document.addEventListener("keydown", onKeyDown);
    // Evaluate any selection that already settled before this toolbar mounted (e.g. via React.lazy).
    scheduleEvaluate();

    return () => {
      cancelScheduled();
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("pointerup", onPointerUp, true);
      window.removeEventListener("pointercancel", onPointerUp, true);
      unsubscribeSelectionChange();
      document.removeEventListener("scroll", onScrollOrResize, true);
      window.removeEventListener("resize", onScrollOrResize);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [cancelScheduled, disabled, scheduleEvaluate]);

  if (disabled || !visible || typeof document === "undefined") return null;

  const toolbar = (
    <div
      ref={toolbarRef}
      role="toolbar"
      aria-label="Quote selection"
      data-selection-quote-toolbar=""
      data-placement={visible.placement.placement}
      data-quote-ignore="true"
      style={{
        position: "fixed",
        top: `${Math.round(visible.placement.top)}px`,
        left: `${Math.round(visible.placement.left)}px`,
      }}
      className="z-50 inline-flex items-center rounded-pill bg-popover p-0.5 shadow-popover"
    >
      <button
        type="button"
        data-selection-quote-button=""
        onMouseDown={(event) => {
          // Keep the browser selection intact while the click registers.
          event.preventDefault();
        }}
        onClick={() => {
          const payload = visible.quote;
          dismissedRef.current = true;
          setVisible(null);
          try {
            window.getSelection()?.removeAllRanges();
          } catch {
            // Ignore selection clearing errors in non-standard environments.
          }
          onQuoteRef.current(payload);
        }}
        className="inline-flex cursor-default items-center gap-1.5 rounded-pill border-0 bg-transparent px-2.5 py-1 text-small font-medium text-primary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring select-none whitespace-nowrap"
      >
        <Quote aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />
        <span>Quote</span>
      </button>
    </div>
  );

  return createPortal(toolbar, document.body);
}
