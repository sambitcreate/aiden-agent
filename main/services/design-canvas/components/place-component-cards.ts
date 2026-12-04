// Shared multi-card component grid placement (design mode v2 Phase 6a, Main m5).
// Enforces BOTH `DESIGN_CANVAS_LIMITS.frames` and `DESIGN_CANVAS_LIMITS.framesPerPage`
// and reports `truncated: true` whenever either cap stops placement.

import {
  DESIGN_CANVAS_LIMITS,
  type DesignCanvas,
} from "../../../../renderer/shared/design-canvas/schema.js";
import { componentFrameBox } from "../../../../renderer/shared/design-canvas/component-frame.js";
import { placeFrame, refitGroups } from "../../../../renderer/shared/design-canvas/placement.js";

export type ComponentGridCardSpec = {
  appRoot: string;
  componentFile: string;
  exportName: string;
  title: string;
  viewport: { width: number; height: number };
  scale: number;
};

export type PlaceComponentCardGridResult =
  | { doc: DesignCanvas; placedIds: string[]; groupId?: string; truncated: boolean }
  | { error: "full" };

const GRID_GAP = 32;
const MAX_COLS = 4;

function countFramesOnPage(doc: DesignCanvas, pageId: string): number {
  const defaultPageId = doc.pages[0]?.id;
  let count = 0;
  for (const frame of doc.frames) {
    if ((frame.pageId ?? defaultPageId) === pageId) count += 1;
  }
  return count;
}

/**
 * Places one or more component cards in a 4-column grid (wrapped in a group
 * when `groupTitle` is given and at least 2 cards fit alongside the group).
 * Strictly enforces both `frames` and `framesPerPage` limits and reports
 * `truncated: true` if any requested card could not fit.
 */
export function placeComponentCardGrid(
  doc: DesignCanvas,
  input: {
    cards: readonly ComponentGridCardSpec[];
    pageId: string;
    view: Parameters<typeof placeFrame>[2];
    createdBy: "person" | "aiden";
    groupTitle?: string;
    newId: () => string;
  },
): PlaceComponentCardGridResult {
  if (input.cards.length === 0) {
    return { doc, placedIds: [], truncated: false };
  }

  const totalRoom = DESIGN_CANVAS_LIMITS.frames - doc.frames.length;
  const pageRoom = DESIGN_CANVAS_LIMITS.framesPerPage - countFramesOnPage(doc, input.pageId);
  const room = Math.min(totalRoom, pageRoom);
  if (room <= 0) return { error: "full" };

  const wantsGroup = input.groupTitle !== undefined && input.cards.length > 1 && room >= 3;
  const cardBudget = wantsGroup ? room - 1 : room;
  const cardsToPlace = input.cards.slice(0, cardBudget);
  let truncated = cardsToPlace.length < input.cards.length;

  let maxW = 0;
  let maxH = 0;
  for (const card of cardsToPlace) {
    const bx = componentFrameBox(card.viewport, card.scale);
    if (bx.w > maxW) maxW = bx.w;
    if (bx.h > maxH) maxH = bx.h;
  }

  const cols = cardsToPlace.length > MAX_COLS ? MAX_COLS : Math.max(1, cardsToPlace.length);
  let nextDoc = doc;
  let groupId: string | undefined;
  let anchorX = 0;
  let anchorY = 0;

  if (wantsGroup) {
    const rows = Math.ceil(cardsToPlace.length / cols);
    const groupW = cols * maxW + Math.max(0, cols - 1) * GRID_GAP + 64;
    const groupH = rows * maxH + Math.max(0, rows - 1) * GRID_GAP + 80;
    const groupRes = placeFrame(
      nextDoc,
      {
        kind: "group",
        title: input.groupTitle!.slice(0, DESIGN_CANVAS_LIMITS.titleChars),
        w: groupW,
        h: groupH,
        pageId: input.pageId,
        createdBy: input.createdBy,
      },
      input.view,
      input.newId,
    );
    if ("error" in groupRes) return { error: "full" };
    nextDoc = groupRes.doc;
    groupId = groupRes.id;
    const groupFrame = nextDoc.frames.find((f) => f.id === groupId)!;
    anchorX = groupFrame.x + 32;
    anchorY = groupFrame.y + 48;
  }

  const placedIds: string[] = [];
  for (let idx = 0; idx < cardsToPlace.length; idx += 1) {
    const card = cardsToPlace[idx]!;
    const box = componentFrameBox(card.viewport, card.scale);
    const title = card.title.slice(0, DESIGN_CANVAS_LIMITS.titleChars);

    if (idx === 0 && !groupId) {
      const res = placeFrame(
        nextDoc,
        {
          kind: "component",
          title,
          appRoot: card.appRoot,
          componentFile: card.componentFile,
          exportName: card.exportName,
          viewport: card.viewport,
          scale: card.scale,
          pageId: input.pageId,
          createdBy: input.createdBy,
          ...box,
        },
        input.view,
        input.newId,
      );
      if ("error" in res) {
        if (placedIds.length === 0) return { error: "full" };
        truncated = true;
        break;
      }
      nextDoc = res.doc;
      placedIds.push(res.id);
      const firstFrame = nextDoc.frames.find((f) => f.id === res.id)!;
      anchorX = firstFrame.x;
      anchorY = firstFrame.y;
      continue;
    }

    if (
      nextDoc.frames.length >= DESIGN_CANVAS_LIMITS.frames ||
      countFramesOnPage(nextDoc, input.pageId) >= DESIGN_CANVAS_LIMITS.framesPerPage
    ) {
      truncated = true;
      break;
    }

    const col = idx % cols;
    const row = Math.floor(idx / cols);
    const id = input.newId();
    nextDoc = {
      ...nextDoc,
      frames: [
        ...nextDoc.frames,
        {
          id,
          kind: "component",
          title,
          appRoot: card.appRoot,
          componentFile: card.componentFile,
          exportName: card.exportName,
          viewport: card.viewport,
          scale: card.scale,
          pageId: input.pageId,
          ...(groupId ? { groupId } : {}),
          createdBy: input.createdBy,
          x: anchorX + col * (maxW + GRID_GAP),
          y: anchorY + row * (maxH + GRID_GAP),
          ...box,
        },
      ],
    };
    placedIds.push(id);
  }

  if (placedIds.length === 0) return { error: "full" };
  if (groupId) nextDoc = refitGroups(nextDoc, [groupId]);
  return {
    doc: nextDoc,
    placedIds,
    ...(groupId ? { groupId } : {}),
    truncated,
  };
}
