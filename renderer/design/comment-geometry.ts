// Where comment pins sit on the design canvas, in canvas units. Pure, so the
// pins layer and tests share it.

import { APP_DEFAULT_SCALE } from "../shared/design-canvas/app-frame";
import { COMPONENT_FRAME_LIMITS } from "../shared/design-canvas/component-frame";
import type { DesignCommentPlace, DesignPageElement } from "../shared/design-canvas/comments";
import type { DesignCanvas, DesignComment, DesignFrame } from "../shared/design-canvas/schema";
import { DESIGN_DEFAULT_WIDTH, DESIGN_FRAME_HEADER_PX } from "./nodes/design-node-context";

export type FrameScroll = { x: number; y: number };

export type PinPlace = {
  x: number;
  y: number;
  /** The pin's element is scrolled out of its frame. */
  hidden: boolean;
};

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));
const TOP: FrameScroll = { x: 0, y: 0 };

/** Canvas units per page CSS px: a page frame fits its design width; an app or component frame draws at its scale. */
function pageScale(frame: DesignFrame): number {
  if (frame.kind === "app") return frame.scale ?? APP_DEFAULT_SCALE;
  if (frame.kind === "component") return frame.scale ?? COMPONENT_FRAME_LIMITS.defaultScale;
  return frame.w / (frame.designWidth ?? DESIGN_DEFAULT_WIDTH);
}

/**
 * A point of a page's document (its CSS px, scroll included) on the canvas
 * (4a, S125, S142): below the frame's header, moved by how far the page is
 * scrolled. The one mapping pins, element comments and the inspector share.
 */
export function pagePlace(
  frame: DesignFrame,
  point: readonly [number, number],
  scroll: FrameScroll = TOP,
): { x: number; y: number } {
  const scale = pageScale(frame);
  return {
    x: frame.x + (point[0] - scroll.x) * scale,
    y: frame.y + DESIGN_FRAME_HEADER_PX + (point[1] - scroll.y) * scale,
  };
}

/** A comment's place on an element a page reported: at its top centre, from the frame's top left, kept on the frame. */
export function elementPlace(
  frame: DesignFrame,
  element: DesignPageElement,
  scroll: FrameScroll = TOP,
): Extract<DesignCommentPlace, { frameId: string }> {
  const point: [number, number] = [
    Math.round(element.rect.x + element.rect.w / 2),
    Math.round(element.rect.y),
  ];
  const at = pagePlace(frame, point, scroll);
  const { selector, text, tag, rect, sourcePath, html } = element;
  return {
    frameId: frame.id,
    x: clamp(at.x - frame.x, 0, frame.w),
    y: clamp(at.y - frame.y, 0, frame.h),
    anchor: {
      selector,
      text,
      tag,
      rect,
      point,
      ...(sourcePath ? { sourcePath } : {}),
      ...(html ? { html } : {}),
    },
  };
}

/**
 * A pin's place on the canvas. A pin on an element of a page or a live app
 * follows the element inside its frame, scaled to the frame and moved by how
 * far the page is scrolled; a pin on a frame stays at its spot on the frame; a free pin stays
 * where it was dropped.
 */
export function pinPlace(
  doc: DesignCanvas,
  comment: DesignComment,
  scroll: ReadonlyMap<string, FrameScroll> = new Map(),
): PinPlace {
  const frame = comment.frameId
    ? doc.frames.find((entry) => entry.id === comment.frameId)
    : undefined;
  if (!frame) return { x: comment.x, y: comment.y, hidden: false };
  if (
    (frame.kind === "file" || frame.kind === "app" || frame.kind === "component") &&
    comment.anchor?.point
  ) {
    const { x, y } = pagePlace(frame, comment.anchor.point, scroll.get(frame.id));
    const hidden =
      x < frame.x ||
      x > frame.x + frame.w ||
      y < frame.y + DESIGN_FRAME_HEADER_PX ||
      y > frame.y + frame.h;
    return { x, y, hidden };
  }
  return {
    x: frame.x + clamp(comment.x, 0, frame.w),
    y: frame.y + clamp(comment.y, 0, frame.h),
    hidden: false,
  };
}

/** Each comment's number on its page, oldest first, as its pin shows it. */
export function commentNumbers(doc: DesignCanvas): ReadonlyMap<string, number> {
  const numbers = new Map<string, number>();
  const counts = new Map<string, number>();
  const ordered = [...doc.comments].sort((a, b) =>
    a.createdAt < b.createdAt ? -1 : a.createdAt > b.createdAt ? 1 : 0,
  );
  for (const comment of ordered) {
    const next = (counts.get(comment.pageId) ?? 0) + 1;
    counts.set(comment.pageId, next);
    numbers.set(comment.id, next);
  }
  return numbers;
}

type Stroke = [number, number][];

/** Marks as stored: fractions of the frame's box for a comment on a frame, canvas units otherwise. */
export function marksFromCanvas(
  frame: DesignFrame | undefined,
  strokes: readonly Stroke[],
): DesignComment["marks"] {
  const kept = strokes.filter((stroke) => stroke.length > 1);
  if (kept.length === 0) return undefined;
  if (!frame || frame.w <= 0 || frame.h <= 0)
    return kept.map((points) => ({ points: points.map(([x, y]) => [x, y]) }));
  return kept.map((points) => ({
    points: points.map(
      ([x, y]) => [(x - frame.x) / frame.w, (y - frame.y) / frame.h] as [number, number],
    ),
  }));
}

/** Stored marks back in canvas units, following the frame where it is now. */
export function marksOnCanvas(
  frame: DesignFrame | undefined,
  marks: DesignComment["marks"],
): Stroke[] {
  if (!marks) return [];
  if (!frame) return marks.map((mark) => mark.points.map(([x, y]) => [x, y]));
  return marks.map((mark) =>
    mark.points.map(([x, y]) => [frame.x + x * frame.w, frame.y + y * frame.h]),
  );
}
