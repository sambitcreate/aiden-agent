import * as React from "react";

export interface VerticalScrollFade {
  top: boolean;
  bottom: boolean;
}

const EDGE_TOLERANCE_PX = 3;

// Single shared ResizeObserver across all mounted vertical scrollers; tears down
// cleanly once the last scroller unmounts so idle memory and wakeups stay zero.
let sharedVerticalObserver: ResizeObserver | null = null;
const observedElements = new WeakMap<Element, (entry: ResizeObserverEntry) => void>();
let observedCount = 0;

function ensureVerticalObserver(): ResizeObserver | null {
  if (typeof ResizeObserver === "undefined") return null;
  if (!sharedVerticalObserver) {
    sharedVerticalObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        observedElements.get(entry.target)?.(entry);
      }
    });
  }
  return sharedVerticalObserver;
}

function observeElement(el: Element, callback: (entry: ResizeObserverEntry) => void): () => void {
  const observer = ensureVerticalObserver();
  if (!observer) return () => {};
  observedElements.set(el, callback);
  observer.observe(el);
  observedCount += 1;
  return () => {
    observedElements.delete(el);
    sharedVerticalObserver?.unobserve(el);
    observedCount = Math.max(0, observedCount - 1);
    if (observedCount === 0 && sharedVerticalObserver) {
      sharedVerticalObserver.disconnect();
      sharedVerticalObserver = null;
    }
  };
}

function entryBlockSize(entry: ResizeObserverEntry): number {
  const box = entry.borderBoxSize?.[0];
  return box ? box.blockSize : entry.contentRect.height;
}

/**
 * Low-power vertical scroll overflow tracker for long assistant bubbles inside
 * TurnDeck.
 * - Uses one shared module-level ResizeObserver and reads `ResizeObserverEntry`
 *   block sizes directly to avoid forced layout reads.
 * - Short-circuits monotonic content growth during 60Hz streaming once the
 *   bottom overflow indicator is already visible (zero rAF, zero layout read).
 * - Caches `maxScroll` so 120Hz `onScroll` reads only `scrollTop`.
 * - Pauses resize measurements while the window is hidden.
 */
export function useVerticalScrollFade(enabled: boolean, resetKey?: string) {
  const scrollRef = React.useRef<HTMLDivElement | null>(null);
  const contentRef = React.useRef<HTMLDivElement | null>(null);
  const [fade, setFade] = React.useState<VerticalScrollFade>({ top: false, bottom: false });
  const fadeRef = React.useRef<VerticalScrollFade>(fade);
  const maxScrollRef = React.useRef(0);
  const maxScrollDirtyRef = React.useRef(false);
  const lastContentHeightRef = React.useRef(0);
  const dirtyWhileHiddenRef = React.useRef(false);
  const pendingFullRef = React.useRef(false);
  const rafRef = React.useRef<number | null>(null);

  const commitFade = React.useCallback((top: boolean, bottom: boolean) => {
    if (fadeRef.current.top !== top || fadeRef.current.bottom !== bottom) {
      fadeRef.current = { top, bottom };
      setFade(fadeRef.current);
    }
  }, []);

  const measureFull = React.useCallback(() => {
    maxScrollDirtyRef.current = false;
    const el = scrollRef.current;
    if (!el || !enabled) {
      maxScrollRef.current = 0;
      commitFade(false, false);
      return;
    }
    const maxScroll = Math.max(0, el.scrollHeight - el.clientHeight);
    maxScrollRef.current = maxScroll;
    const top = maxScroll > EDGE_TOLERANCE_PX && el.scrollTop > EDGE_TOLERANCE_PX;
    const bottom = maxScroll > EDGE_TOLERANCE_PX && el.scrollTop < maxScroll - EDGE_TOLERANCE_PX;
    commitFade(top, bottom);
  }, [commitFade, enabled]);

  const measureScrollOnly = React.useCallback(() => {
    if (maxScrollDirtyRef.current) {
      measureFull();
      return;
    }
    const el = scrollRef.current;
    if (!el || !enabled) return;
    const maxScroll = maxScrollRef.current;
    const top = maxScroll > EDGE_TOLERANCE_PX && el.scrollTop > EDGE_TOLERANCE_PX;
    const bottom = maxScroll > EDGE_TOLERANCE_PX && el.scrollTop < maxScroll - EDGE_TOLERANCE_PX;
    commitFade(top, bottom);
  }, [commitFade, enabled, measureFull]);

  const scheduleMeasure = React.useCallback(
    (full: boolean) => {
      if (full) pendingFullRef.current = true;
      if (typeof document !== "undefined" && document.visibilityState === "hidden") {
        if (full) dirtyWhileHiddenRef.current = true;
        return;
      }
      if (rafRef.current !== null) return;
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = null;
        const runFull = pendingFullRef.current;
        pendingFullRef.current = false;
        if (runFull) measureFull();
        else measureScrollOnly();
      });
    },
    [measureFull, measureScrollOnly],
  );

  const onScroll = React.useCallback(() => {
    scheduleMeasure(false);
  }, [scheduleMeasure]);

  React.useLayoutEffect(() => {
    lastContentHeightRef.current = 0;
    maxScrollDirtyRef.current = false;
    pendingFullRef.current = false;
    measureFull();
    if (!enabled) return;
    const scrollEl = scrollRef.current;
    const contentEl = contentRef.current;
    const cleanups: Array<() => void> = [];
    if (scrollEl) {
      cleanups.push(
        observeElement(scrollEl, () => {
          scheduleMeasure(true);
        }),
      );
    }
    if (contentEl) {
      cleanups.push(
        observeElement(contentEl, (entry) => {
          const nextHeight = entryBlockSize(entry);
          const grew = nextHeight >= lastContentHeightRef.current;
          lastContentHeightRef.current = nextHeight;
          // During 60Hz streaming, once overflow is already active at scrollTop=0,
          // monotonic height growth cannot flip `top` or `bottom`; defer the
          // exact `scrollHeight - clientHeight` read until the user scrolls or content shrinks.
          if (grew && fadeRef.current.bottom && !fadeRef.current.top) {
            maxScrollDirtyRef.current = true;
            return;
          }
          scheduleMeasure(true);
        }),
      );
    }
    const handleVisibility = () => {
      if (document.visibilityState === "visible" && dirtyWhileHiddenRef.current) {
        dirtyWhileHiddenRef.current = false;
        scheduleMeasure(true);
      }
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", handleVisibility);
    }
    return () => {
      for (const cleanup of cleanups) cleanup();
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", handleVisibility);
      }
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
    };
  }, [enabled, measureFull, resetKey, scheduleMeasure]);

  const scrollPage = React.useCallback((direction: 1 | -1) => {
    const el = scrollRef.current;
    if (!el) return;
    const stepPx = Math.max(140, Math.round(el.clientHeight * 0.78));
    const reduceMotion = document.documentElement.dataset.reduceMotion === "true";
    el.scrollBy({
      top: direction * stepPx,
      behavior: reduceMotion ? "auto" : "smooth",
    });
  }, []);

  return {
    scrollRef,
    contentRef,
    fade,
    onScroll,
    scrollPage,
  };
}
