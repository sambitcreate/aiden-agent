// 5b (S235, S241): placing a Styles frame, the one placer behind Add ▸ Styles
// frame (`designCanvas:placeStyles`), `canvas_place_frame {kind: "styles"}` and
// the frame Aiden places after a draft. Pure: each caller runs it inside
// `store.update`, so the person and Aiden placing at once can't make two.

import type { CanvasView } from "../../../renderer/shared/design-canvas/canvas-summary.js";
import { placeFrame } from "../../../renderer/shared/design-canvas/placement.js";
import { STYLES_FRAME_BOX, stylesFrameOn, type DesignCanvas } from "../../../renderer/shared/design-canvas/schema.js";

export type PlaceStylesResult =
  | { placed: string; pageId: string }
  | { already: string; pageId: string }
  | { error: "full" | "unavailable" };

/**
 * A 960 × 720 Styles frame for `appRoot` on `pageId`, where any new frame goes
 * (`placeFrame`: right of the last frame in `view`, or centred in it). A page
 * that already has one for the app root answers `already` with its id and
 * changes nothing; a full page or canvas answers `full`. `doc` comes back
 * unchanged unless a frame was placed. `box` is canvas_place_frame's own
 * x, y, w and h, each clamped as any frame's are (480 × 360 at least).
 */
export function placeStylesFrame(
  doc: DesignCanvas,
  input: {
    appRoot: string;
    title: string;
    pageId: string;
    createdBy: "person" | "aiden";
    view: CanvasView;
    newId(): string;
    box?: { x?: number; y?: number; w?: number; h?: number };
  },
): { doc: DesignCanvas; result: PlaceStylesResult } {
  const pageId = doc.pages.some((page) => page.id === input.pageId) ? input.pageId : doc.pages[0]!.id;
  const existing = stylesFrameOn(doc, pageId, input.appRoot);
  if (existing) return { doc, result: { already: existing.id, pageId } };
  const placed = placeFrame(
    doc,
    {
      kind: "styles",
      title: input.title,
      appRoot: input.appRoot,
      pageId,
      w: input.box?.w ?? STYLES_FRAME_BOX.w,
      h: input.box?.h ?? STYLES_FRAME_BOX.h,
      ...(input.box?.x !== undefined && input.box.y !== undefined ? { x: input.box.x, y: input.box.y } : {}),
      createdBy: input.createdBy,
    },
    input.view,
    input.newId,
  );
  if ("error" in placed) return { doc, result: { error: "full" } };
  return { doc: placed.doc, result: { placed: placed.id, pageId } };
}
