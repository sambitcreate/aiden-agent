// Copy as image (⇧⌘C, S194, S209): the selection as drawn on screen, or the
// whole view, goes to the clipboard through main. The canvas's chrome is
// hidden while the picture is taken (`html[data-design-capturing]`).

import type { designCanvasApi } from "../lib/ipc-design";

type Rect = { x: number; y: number; width: number; height: number };

const toRect = (value: DOMRect): Rect => ({
  x: value.x,
  y: value.y,
  width: value.width,
  height: value.height,
});

/** The selection's on-screen union clipped to the canvas, or the canvas; null when the selection is off screen. */
export function copyImageRect(input: {
  canvas: DOMRect;
  selected: readonly DOMRect[];
}): { rect: DOMRect; clipped: boolean } | null {
  const { canvas, selected } = input;
  if (selected.length === 0)
    return { rect: new DOMRect(canvas.x, canvas.y, canvas.width, canvas.height), clipped: false };
  const left = Math.min(...selected.map((box) => box.left));
  const top = Math.min(...selected.map((box) => box.top));
  const right = Math.max(...selected.map((box) => box.right));
  const bottom = Math.max(...selected.map((box) => box.bottom));
  const x0 = Math.max(left, canvas.left);
  const y0 = Math.max(top, canvas.top);
  const x1 = Math.min(right, canvas.right);
  const y1 = Math.min(bottom, canvas.bottom);
  if (x1 <= x0 || y1 <= y0) return null;
  const clipped = x0 !== left || y0 !== top || x1 !== right || y1 !== bottom;
  return { rect: new DOMRect(x0, y0, x1 - x0, y1 - y0), clipped };
}

/** Copies running at once; the attribute stays until the last one finishes. */
let capturing = 0;

const twoFrames = () =>
  new Promise<void>((resolve) =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
  );

/**
 * Copies `canvas` (the `.studio-canvas` region) or the selected nodes on it.
 * "clipped" when only the part on screen was copied, "off-screen" when none of
 * the selection is, "failed" when main couldn't copy.
 */
export async function copyCanvasImage(input: {
  canvas: HTMLElement;
  selectedIds: readonly string[];
  api: Pick<typeof designCanvasApi, "copyDesignImage">;
  nextFrame?: () => Promise<void>;
}): Promise<"copied" | "clipped" | "off-screen" | "failed"> {
  const wanted = new Set(input.selectedIds);
  // By dataset, never by an attribute selector built from the id (S209).
  const nodes = [...input.canvas.querySelectorAll<HTMLElement>(".react-flow__node")].filter(
    (node) => wanted.has(node.dataset.id ?? ""),
  );
  if (wanted.size > 0 && nodes.length === 0) return "off-screen";
  const area = copyImageRect({
    canvas: input.canvas.getBoundingClientRect(),
    selected: nodes.map((node) => node.getBoundingClientRect()),
  });
  if (!area) return "off-screen";
  const root = document.documentElement;
  capturing += 1;
  root.setAttribute("data-design-capturing", "");
  try {
    await (input.nextFrame ?? twoFrames)();
    const answer = await input.api.copyDesignImage(toRect(area.rect));
    if (!("ok" in answer)) return "failed";
    return area.clipped ? "clipped" : "copied";
  } catch {
    return "failed";
  } finally {
    capturing -= 1;
    if (capturing === 0) root.removeAttribute("data-design-capturing");
  }
}
