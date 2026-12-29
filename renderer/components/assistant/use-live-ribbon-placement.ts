// Where Aiden Live's floating ribbon sits: centred above the chat composer by
// default, or wherever the user dragged it in this window. Double-click puts
// it back. The offset is a per-window convenience in localStorage.

import * as React from "react";
import { observeResize } from "../../lib/observe-resize";

export interface LiveRibbonOffset {
  x: number;
  y: number;
}

export interface LiveRibbonAnchor {
  /** Horizontal centre of the chat column, in viewport pixels. */
  centerX: number;
  /** Distance from the window's bottom edge to the pill's bottom edge. */
  bottom: number;
}

const STORAGE_PREFIX = "aiden.live.ribbon-offset";
const GAP_ABOVE_COMPOSER = 12;
const EDGE_MARGIN = 8;

function storageKey(): string {
  let name = "";
  try {
    name = window.name;
  } catch {
    // Some embedders forbid reading the window name.
  }
  return `${STORAGE_PREFIX}:${name || "main"}`;
}

export function readLiveRibbonOffset(): LiveRibbonOffset {
  try {
    const parsed: unknown = JSON.parse(window.localStorage.getItem(storageKey()) ?? "null");
    if (parsed && typeof parsed === "object") {
      const { x, y } = parsed as Record<string, unknown>;
      if (
        typeof x === "number" &&
        typeof y === "number" &&
        Number.isFinite(x) &&
        Number.isFinite(y)
      )
        return { x, y };
    }
  } catch {
    // Missing, blocked or malformed storage means the default place.
  }
  return { x: 0, y: 0 };
}

function writeLiveRibbonOffset(offset: LiveRibbonOffset): void {
  try {
    if (offset.x === 0 && offset.y === 0) window.localStorage.removeItem(storageKey());
    else window.localStorage.setItem(storageKey(), JSON.stringify(offset));
  } catch {
    // The position still applies for this session.
  }
}

/** The visible chat composer's box, or null when no chat composer is on screen. */
export function measureChatComposer(doc: Document = document): DOMRect | null {
  const composers = Array.from(
    doc.querySelectorAll<HTMLElement>('[data-browser-composer-inset="true"]'),
  );
  for (const inset of composers) {
    const target = inset.querySelector<HTMLElement>('[data-focus-region="composer"]') ?? inset;
    const rect = target.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) return rect;
  }
  return null;
}

/** The chat composer's column, or the window's bottom centre when no chat is open. */
export function measureLiveRibbonAnchor(
  doc: Document = document,
  view: Window = window,
): LiveRibbonAnchor {
  const rect = measureChatComposer(doc);
  if (rect) {
    return {
      centerX: rect.left + rect.width / 2,
      bottom: Math.max(EDGE_MARGIN, view.innerHeight - rect.top + GAP_ABOVE_COMPOSER),
    };
  }
  return { centerX: view.innerWidth / 2, bottom: 24 };
}

/**
 * The lowest the window's corner Live pill (and the details beside it) may
 * sit, as a distance up from the bottom of its container, so it never covers
 * the chat composer's Send button. It is 0 (the usual corner) when no
 * composer is showing, the pill's column is clear of the composer, or a
 * floating tools panel above the corner already keeps that slot for the pill.
 * It never lifts the pill past the container's top: with a composer too tall
 * to clear, the pill goes as high as it fits and stays reachable.
 */
export function liveCornerClearance(input: {
  composer: { left: number; right: number; top: number } | null;
  dock: { left: number; right: number; height: number };
  container: { top: number; bottom: number };
  floatingPanel?: { left: number; right: number } | null;
}): number {
  const { composer, dock, container, floatingPanel } = input;
  if (!composer) return 0;
  const crosses = (box: { left: number; right: number }) =>
    dock.left < box.right && dock.right > box.left;
  if (!crosses(composer)) return 0;
  if (floatingPanel && crosses(floatingPanel)) return 0;
  const wanted = Math.ceil(container.bottom - composer.top + GAP_ABOVE_COMPOSER);
  const highest = Math.floor(container.bottom - container.top - dock.height - EDGE_MARGIN);
  return Math.max(0, Math.min(wanted, highest));
}

/**
 * The ribbon's footprint: the pill and every card stacked above it (captions,
 * hints, errors, approvals). The captions card is wider than the pill and
 * overflows it equally on both sides.
 */
export function measureLiveRibbonFootprint(section: HTMLElement): {
  width: number;
  height: number;
} {
  let width = section.offsetWidth;
  for (const child of Array.from(section.children)) {
    if (child instanceof HTMLElement) width = Math.max(width, child.offsetWidth);
  }
  return { width, height: section.offsetHeight };
}

/** Keeps the whole ribbon (pill and the cards above it) inside the window, whatever the stored offset says. */
export function placeLiveRibbon(
  anchor: LiveRibbonAnchor,
  offset: LiveRibbonOffset,
  size: { width: number; height: number },
  viewport: { width: number; height: number },
): { left: number; bottom: number } {
  const half = size.width / 2;
  const minCenter = half + EDGE_MARGIN;
  const maxCenter = Math.max(minCenter, viewport.width - half - EDGE_MARGIN);
  const maxBottom = Math.max(EDGE_MARGIN, viewport.height - size.height - EDGE_MARGIN);
  return {
    left: Math.min(maxCenter, Math.max(minCenter, anchor.centerX + offset.x)),
    // A drag downwards (positive y) brings the pill closer to the bottom edge.
    bottom: Math.min(maxBottom, Math.max(EDGE_MARGIN, anchor.bottom - offset.y)),
  };
}

export function useLiveRibbonPlacement(sectionRef: React.RefObject<HTMLElement | null>): {
  left: number;
  bottom: number;
  dragging: boolean;
  onPointerDown(event: React.PointerEvent<HTMLElement>): void;
  onDoubleClick(event: React.MouseEvent<HTMLElement>): void;
} {
  const [anchor, setAnchor] = React.useState<LiveRibbonAnchor>(() =>
    typeof document === "undefined" ? { centerX: 0, bottom: 24 } : measureLiveRibbonAnchor(),
  );
  const [offset, setOffset] = React.useState<LiveRibbonOffset>(() =>
    typeof window === "undefined" ? { x: 0, y: 0 } : readLiveRibbonOffset(),
  );
  const [viewport, setViewport] = React.useState(() =>
    typeof window === "undefined"
      ? { width: 0, height: 0 }
      : { width: window.innerWidth, height: window.innerHeight },
  );
  const [dragging, setDragging] = React.useState(false);
  const [size, setSize] = React.useState({ width: 380, height: 64 });

  React.useEffect(() => {
    let frame = 0;
    const measure = () => {
      frame = 0;
      const next = measureLiveRibbonAnchor();
      setAnchor((current) =>
        current.centerX === next.centerX && current.bottom === next.bottom ? current : next,
      );
      setViewport((current) =>
        current.width === window.innerWidth && current.height === window.innerHeight
          ? current
          : { width: window.innerWidth, height: window.innerHeight },
      );
      const section = sectionRef.current;
      if (section) {
        const footprint = measureLiveRibbonFootprint(section);
        if (footprint.width > 0 && footprint.height > 0) {
          setSize((current) =>
            current.width === footprint.width && current.height === footprint.height
              ? current
              : footprint,
          );
        }
      }
    };
    const schedule = () => {
      if (document.visibilityState === "hidden") return;
      if (!frame) frame = window.requestAnimationFrame(measure);
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") schedule();
    };
    window.addEventListener("resize", schedule);
    document.addEventListener("transitionend", schedule, true);
    document.addEventListener("visibilitychange", onVisibility);
    // Cards appear and disappear above the pill as Live talks and asks.
    const onResize = () => {
      if (document.visibilityState === "hidden") return;
      if (frame) {
        window.cancelAnimationFrame(frame);
        frame = 0;
      }
      measure();
    };
    const stopObserving = sectionRef.current ? observeResize(sectionRef.current, onResize) : null;
    // Chats open and close and the composer grows while the session runs.
    const interval = window.setInterval(schedule, 500);
    measure();
    return () => {
      window.cancelAnimationFrame(frame);
      window.clearInterval(interval);
      stopObserving?.();
      window.removeEventListener("resize", schedule);
      document.removeEventListener("transitionend", schedule, true);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [sectionRef]);

  const placed = placeLiveRibbon(anchor, offset, size, viewport);
  const layoutRef = React.useRef({ anchor, size, viewport });
  layoutRef.current = { anchor, size, viewport };

  const onPointerDown = React.useCallback(
    (event: React.PointerEvent<HTMLElement>) => {
      if (event.button !== 0) return;
      // Buttons and menus keep their own clicks.
      if ((event.target as Element).closest("button, a, input, [role='menu'], [role='menuitem']"))
        return;
      const element = event.currentTarget;
      const start = { x: event.clientX, y: event.clientY, offset };
      let latest = offset;
      try {
        element.setPointerCapture(event.pointerId);
      } catch {
        // Synthetic events in tests have no capturable pointer.
      }
      setDragging(true);
      const move = (moveEvent: PointerEvent) => {
        const wanted = {
          x: start.offset.x + moveEvent.clientX - start.x,
          y: start.offset.y + moveEvent.clientY - start.y,
        };
        // Store only an offset the window can show, so dragging back responds at once.
        const layout = layoutRef.current;
        const at = placeLiveRibbon(layout.anchor, wanted, layout.size, layout.viewport);
        latest = { x: at.left - layout.anchor.centerX, y: layout.anchor.bottom - at.bottom };
        setOffset(latest);
      };
      const end = () => {
        element.removeEventListener("pointermove", move);
        element.removeEventListener("pointerup", end);
        element.removeEventListener("pointercancel", end);
        setDragging(false);
        writeLiveRibbonOffset(latest);
      };
      element.addEventListener("pointermove", move);
      element.addEventListener("pointerup", end);
      element.addEventListener("pointercancel", end);
    },
    [offset],
  );

  const onDoubleClick = React.useCallback((event: React.MouseEvent<HTMLElement>) => {
    if ((event.target as Element).closest("button, a, input")) return;
    setOffset({ x: 0, y: 0 });
    writeLiveRibbonOffset({ x: 0, y: 0 });
  }, []);

  return { ...placed, dragging, onPointerDown, onDoubleClick };
}
