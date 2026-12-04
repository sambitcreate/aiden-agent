// Laying frames out in a row, column or grid: canvas_arrange's helpers, and
// Tidy up (⇧T), which lays out the selection or the page the same way (S193).

import { syncConnectors, translateConnector } from "./connectors.js";
import { clampCoord, DESIGN_FRAME_GAP, fitGroupToMembers } from "./placement.js";
import { isDesignContainer, isDesignLine, type DesignCanvas, type DesignFrame } from "./schema.js";

export type ArrangeLayout = "row" | "column" | "grid";
export type ArrangeAlign = "start" | "center" | "end";

/** canvas_arrange's defaults: 64 between columns, 80 between rows, a grid above 4 frames. */
export const ARRANGE_DEFAULTS = { gap: DESIGN_FRAME_GAP, rowGap: 80, gridAbove: 4 } as const;

/** A grid above 4 frames, else a row. */
export function defaultArrangeLayout(count: number): ArrangeLayout {
  return count > ARRANGE_DEFAULTS.gridAbove ? "grid" : "row";
}

/** Moves a frame by (dx, dy); a group or artboard takes its members along, except those in `skip`. */
export function translateFrames(
  frames: DesignFrame[],
  id: string,
  dx: number,
  dy: number,
  skip: ReadonlySet<string>,
): DesignFrame[] {
  if (dx === 0 && dy === 0) return frames;
  const moved = frames.find((entry) => entry.id === id);
  const container = moved ? isDesignContainer(moved.kind) : false;
  return frames.map((entry) => {
    if (entry.id === id || (container && entry.groupId === id && !skip.has(entry.id))) {
      return entry.kind === "connector"
        ? translateConnector(entry, dx, dy)
        : { ...entry, x: clampCoord(entry.x + dx), y: clampCoord(entry.y + dy) };
    }
    return entry;
  });
}

/** Where each box goes in a row, column or grid laid from `anchor`. */
export function layoutBoxes(
  boxes: readonly { w: number; h: number }[],
  options: {
    layout: ArrangeLayout;
    columns: number;
    gap: number;
    rowGap: number;
    align: ArrangeAlign;
    anchor: { x: number; y: number };
  },
): { x: number; y: number }[] {
  const { layout, gap, rowGap, align, anchor } = options;
  const offset = (space: number, size: number) =>
    align === "center" ? (space - size) / 2 : align === "end" ? space - size : 0;
  if (layout === "column") {
    const widest = Math.max(...boxes.map((box) => box.w));
    let y = anchor.y;
    return boxes.map((box) => {
      const at = { x: anchor.x + offset(widest, box.w), y };
      y += box.h + rowGap;
      return at;
    });
  }
  const columns =
    layout === "row" ? boxes.length : Math.max(1, Math.min(options.columns, boxes.length));
  const columnWidths: number[] = [];
  const rowHeights: number[] = [];
  boxes.forEach((box, index) => {
    const column = index % columns;
    const row = Math.floor(index / columns);
    columnWidths[column] = Math.max(columnWidths[column] ?? 0, box.w);
    rowHeights[row] = Math.max(rowHeights[row] ?? 0, box.h);
  });
  return boxes.map((box, index) => {
    const column = index % columns;
    const row = Math.floor(index / columns);
    const x = anchor.x + columnWidths.slice(0, column).reduce((sum, width) => sum + width + gap, 0);
    const y = anchor.y + rowHeights.slice(0, row).reduce((sum, height) => sum + height + rowGap, 0);
    return { x, y: y + offset(rowHeights[row]!, box.h) };
  });
}

/**
 * The order a person reads frames in where they sit now, for an arrange that names no frames. A row or
 * grid reads bands top to bottom, each left to right: a frame joins a band while its top lies above
 * the middle of the band's shortest frame, so a heading above a row stays its own band, ahead of what
 * it heads. A column reads columns left to right, each top to bottom, so frames stacked in a column stay together.
 */
export function readingOrder<T extends { x: number; y: number; w: number; h: number }>(
  frames: readonly T[],
  layout: ArrangeLayout,
): T[] {
  const across = layout === "column";
  const start = (frame: T) => (across ? frame.x : frame.y);
  const size = (frame: T) => (across ? frame.w : frame.h);
  const along = (frame: T) => (across ? frame.y : frame.x);
  const bands: { reach: number; members: T[] }[] = [];
  for (const frame of [...frames].sort((a, b) => start(a) - start(b) || along(a) - along(b))) {
    const band = bands[bands.length - 1];
    if (band && start(frame) < band.reach) {
      band.members.push(frame);
      band.reach = Math.min(band.reach, start(frame) + size(frame) / 2);
    } else {
      bands.push({ reach: start(frame) + size(frame) / 2, members: [frame] });
    }
  }
  return bands.flatMap((band) => band.members.sort((a, b) => along(a) - along(b)));
}

/**
 * Tidy up: the selected frames on `pageId` (or, with none selected, the
 * page's top-level frames) laid out as canvas_arrange lays them out, each
 * parent's set (top level, or one group or artboard) in place from its own
 * top-left. Lines, strokes and hidden frames never move; locked frames, and
 * containers holding a locked member, stay and are counted. A frame whose
 * group or artboard is also selected moves with it. When nothing moves, the
 * same document comes back.
 */
export function tidyUp(
  doc: DesignCanvas,
  input: { pageId: string; selection: readonly string[] },
): { doc: DesignCanvas; moved: number; locked: number } {
  const onPage = doc.frames.filter(
    (frame) => frame.pageId === input.pageId && !frame.hidden && !isDesignLine(frame.kind),
  );
  const selected = new Set(input.selection);
  const candidates =
    selected.size > 0
      ? onPage.filter(
          (frame) =>
            selected.has(frame.id) && !(frame.groupId !== undefined && selected.has(frame.groupId)),
        )
      : onPage.filter((frame) => frame.groupId === undefined);
  const holdsLocked = (container: DesignFrame) =>
    isDesignContainer(container.kind) &&
    doc.frames.some(
      (entry) =>
        entry.groupId === container.id && entry.pageId === container.pageId && entry.locked,
    );
  const stays = (frame: DesignFrame) => frame.locked === true || holdsLocked(frame);
  const locked = candidates.filter(stays).length;

  const sets = new Map<string, DesignFrame[]>();
  for (const frame of candidates) {
    if (stays(frame)) continue;
    const key = frame.groupId ?? "";
    sets.set(key, [...(sets.get(key) ?? []), frame]);
  }

  const skip = new Set(candidates.map((frame) => frame.id));
  let frames = doc.frames;
  let moved = 0;
  const refit: string[] = [];
  for (const [parent, members] of sets) {
    if (members.length < 2) continue;
    const layout = defaultArrangeLayout(members.length);
    const ordered = readingOrder(members, layout);
    const anchor = {
      x: Math.min(...ordered.map((frame) => frame.x)),
      y: Math.min(...ordered.map((frame) => frame.y)),
    };
    const columns = Math.ceil(Math.sqrt(ordered.length));
    const spots = layoutBoxes(ordered, {
      layout,
      columns,
      gap: ARRANGE_DEFAULTS.gap,
      rowGap: ARRANGE_DEFAULTS.rowGap,
      align: "start",
      anchor,
    });
    let setMoved = 0;
    ordered.forEach((frame, index) => {
      const spot = spots[index]!;
      const dx = clampCoord(spot.x) - frame.x;
      const dy = clampCoord(spot.y) - frame.y;
      if (dx === 0 && dy === 0) return;
      setMoved += 1;
      frames = translateFrames(frames, frame.id, dx, dy, skip);
    });
    moved += setMoved;
    if (setMoved > 0 && parent) refit.push(parent);
  }
  if (moved === 0) return { doc, moved: 0, locked };

  let next = syncConnectors({ ...doc, frames });
  for (const id of refit) {
    const container = next.frames.find((entry) => entry.id === id);
    // Groups fit their members again; artboards and locked groups keep their box.
    if (container?.kind === "group" && !container.locked) next = fitGroupToMembers(next, id);
  }
  return { doc: next, moved, locked };
}
