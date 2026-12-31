import type { Page } from "@playwright/test";

export interface DividerEdgePoint {
  x: number;
  y: number;
  hitsDivider: boolean;
  windowDrag: boolean;
}

export interface DividerEdge {
  panelLeft: number;
  left: number;
  /** Points along the edge where a press would not reach the divider. */
  misses: DividerEdgePoint[];
  /** The fewest pixel columns any probed row offers a press, native page excluded. */
  narrowestRow: number;
  pageLeft: number | null;
  /** The rows probed: beside the top of the panel, its middle and its bottom. */
  rows: number[];
}

/**
 * Probes a workbench panel's divider down its whole height: at each probed row,
 * every pixel column of the divider where a real press could land must reach
 * it. A press can't land where the native browser page covers the panel (it
 * sits above the whole window), and the window takes it as a window drag where
 * a drag area wins: Electron applies drag and no-drag areas in document order,
 * last one wins, whatever is on top, and the walk below resolves them the same
 * way.
 */
export function probeDividerEdge(page: Page, panelSelector: string): Promise<DividerEdge> {
  return page.evaluate((selector) => {
    const panel = document.querySelector(selector)!;
    const handle = panel.querySelector<HTMLElement>('[role="separator"]')!;
    const box = handle.getBoundingClientRect();
    const panelBox = panel.getBoundingClientRect();
    const pageBox = panel.querySelector("[data-browser-viewport]")?.getBoundingClientRect();
    const regions = [...document.querySelectorAll<HTMLElement>("*")].flatMap((element) => {
      const style = getComputedStyle(element);
      const region =
        style.getPropertyValue("app-region") || style.getPropertyValue("-webkit-app-region");
      return region === "drag" || region === "no-drag"
        ? [{ region, rect: element.getBoundingClientRect() }]
        : [];
    });
    const inside = (rect: DOMRect, x: number, y: number) =>
      x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom;
    const windowDrag = (x: number, y: number) =>
      regions.reduce(
        (drag, { region, rect }) => (inside(rect, x, y) ? region === "drag" : drag),
        false,
      );
    const rows = [panelBox.top + 8, panelBox.top + panelBox.height / 2, panelBox.bottom - 8];
    const points = rows.map((y) => {
      const columns: DividerEdgePoint[] = [];
      for (let x = Math.ceil(box.left); x < box.right; x += 1) {
        if (pageBox && pageBox.width > 0 && inside(pageBox, x, y)) continue;
        columns.push({
          x,
          y,
          hitsDivider: document.elementFromPoint(x, y) === handle,
          windowDrag: windowDrag(x, y),
        });
      }
      return columns;
    });
    return {
      panelLeft: panelBox.left,
      left: box.left,
      misses: points.flat().filter((point) => !point.hitsDivider || point.windowDrag),
      narrowestRow: Math.min(...points.map((row) => row.length)),
      pageLeft: pageBox && pageBox.width > 0 ? pageBox.left : null,
      rows,
    };
  }, panelSelector);
}
