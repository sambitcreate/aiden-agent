import * as React from "react";

const DEFAULT_FADE_PX = 16;

const scrollFadeCallbacks = new WeakMap<Element, () => void>();
let sharedResizeObserver: ResizeObserver | null = null;
let sharedResizeObserverCtor: typeof ResizeObserver | null = null;
let observedCount = 0;

function observeElementResize(element: HTMLElement, onResize: () => void): () => void {
  if (typeof ResizeObserver === "undefined") return () => {};
  if (!sharedResizeObserver || sharedResizeObserverCtor !== ResizeObserver) {
    sharedResizeObserver?.disconnect();
    sharedResizeObserverCtor = ResizeObserver;
    sharedResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        scrollFadeCallbacks.get(entry.target)?.();
      }
    });
    observedCount = 0;
  }
  scrollFadeCallbacks.set(element, onResize);
  sharedResizeObserver.observe(element);
  observedCount += 1;
  let cleaned = false;
  return () => {
    if (cleaned) return;
    cleaned = true;
    scrollFadeCallbacks.delete(element);
    sharedResizeObserver?.unobserve(element);
    observedCount = Math.max(0, observedCount - 1);
    if (observedCount === 0 && sharedResizeObserver) {
      sharedResizeObserver.disconnect();
      sharedResizeObserver = null;
      sharedResizeObserverCtor = null;
    }
  };
}

export interface HorizontalScrollFade {
  ref: React.RefObject<HTMLDivElement | null>;
  fade: { start: boolean; end: boolean };
  onScroll: () => void;
  maskStyle: React.CSSProperties | undefined;
  stepBy: (deltaPx: number) => void;
}

/**
 * Low-power horizontal edge-fade measurement backed by one shared module-level
 * ResizeObserver (torn down when zero elements remain) and rAF-coalesced scroll
 * checks so 120Hz trackpad gestures never thrash React state.
 */
export function useHorizontalScrollFade(
  contentKey: string | number,
  fadePx = DEFAULT_FADE_PX,
): HorizontalScrollFade {
  const ref = React.useRef<HTMLDivElement | null>(null);
  const [fade, setFade] = React.useState({ start: false, end: false });
  const fadeRef = React.useRef(fade);
  const rafIdRef = React.useRef<number | null>(null);

  const measureNow = React.useCallback(() => {
    const el = ref.current;
    if (!el) return;
    const start = el.scrollLeft > 1;
    const end = el.scrollLeft + el.clientWidth < el.scrollWidth - 1;
    if (fadeRef.current.start === start && fadeRef.current.end === end) return;
    const next = { start, end };
    fadeRef.current = next;
    setFade(next);
  }, []);

  const scheduleMeasure = React.useCallback(() => {
    if (typeof requestAnimationFrame === "undefined") {
      measureNow();
      return;
    }
    if (rafIdRef.current !== null) return;
    rafIdRef.current = requestAnimationFrame(() => {
      rafIdRef.current = null;
      measureNow();
    });
  }, [measureNow]);

  React.useLayoutEffect(() => {
    measureNow();
  }, [contentKey, measureNow]);

  const observedNodeRef = React.useRef<HTMLDivElement | null>(null);
  const stopResizeRef = React.useRef<(() => void) | null>(null);

  // Re-attach ResizeObserver only when the actual DOM node mounts/swaps, not on
  // every outcome update, avoiding redundant disconnect + initial-callback cycles.
  React.useEffect(() => {
    const el = ref.current;
    if (el === observedNodeRef.current) return;
    stopResizeRef.current?.();
    stopResizeRef.current = el ? observeElementResize(el, scheduleMeasure) : null;
    observedNodeRef.current = el;
  });

  React.useEffect(() => {
    return () => {
      stopResizeRef.current?.();
      stopResizeRef.current = null;
      observedNodeRef.current = null;
      if (rafIdRef.current !== null && typeof cancelAnimationFrame !== "undefined") {
        cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
    };
  }, []);

  const maskStyle = React.useMemo<React.CSSProperties | undefined>(() => {
    if (!fade.start && !fade.end) return undefined;
    const mask = `linear-gradient(to right, ${fade.start ? "transparent" : "black"} 0, black ${fadePx}px, black calc(100% - ${fadePx}px), ${fade.end ? "transparent" : "black"} 100%)`;
    return { maskImage: mask, WebkitMaskImage: mask };
  }, [fade.end, fade.start, fadePx]);

  const stepBy = React.useCallback((deltaPx: number) => {
    const el = ref.current;
    if (!el) return;
    const reduce =
      typeof document !== "undefined" && document.documentElement.dataset.reduceMotion === "true";
    el.scrollBy({ left: deltaPx, behavior: reduce ? "auto" : "smooth" });
  }, []);

  return { ref, fade, onScroll: scheduleMeasure, maskStyle, stepBy };
}
