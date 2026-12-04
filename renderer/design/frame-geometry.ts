// Between the screen and a live frame's page (design mode v2 Phase 4a, S122,
// S142): the iframe is laid out at the page's own width and scaled to its
// box, so one screen pixel is `pageWidth / box width` page pixels. Page rects
// are in document CSS px, scroll included; the latest scroll the page
// reported places them on screen.

import type { DesignRect } from "../shared/design-canvas/schema";
import { frameScroll } from "./frame-probe";

export type PageGeometry = {
  pagePoint(clientX: number, clientY: number): [number, number] | null;
  screenRect(page: DesignRect, frameId: string): DOMRect;
};

export function rectOf(x: number, y: number, width: number, height: number): DOMRect {
  if (typeof DOMRect === "function") return new DOMRect(x, y, width, height);
  return {
    x,
    y,
    width,
    height,
    left: x,
    top: y,
    right: x + width,
    bottom: y + height,
    toJSON: () => ({}),
  } as DOMRect;
}

/** The iframe's geometry now, or null when it isn't on screen. */
export function pageGeometry(
  iframe: HTMLIFrameElement | null,
  pageWidth: number,
): PageGeometry | null {
  const box = iframe?.getBoundingClientRect();
  if (!box || box.width <= 0 || box.height <= 0 || pageWidth <= 0) return null;
  const factor = pageWidth / box.width;
  return {
    pagePoint(clientX, clientY) {
      const x = (clientX - box.left) * factor;
      const y = (clientY - box.top) * factor;
      if (x < 0 || y < 0 || x > box.width * factor || y > box.height * factor) return null;
      return [x, y];
    },
    screenRect(page, frameId) {
      const scroll = frameScroll(frameId);
      return rectOf(
        box.left + (page.x - scroll.x) / factor,
        box.top + (page.y - scroll.y) / factor,
        page.w / factor,
        page.h / factor,
      );
    },
  };
}
