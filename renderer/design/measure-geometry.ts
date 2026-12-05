// Where a measurement's dimension lines go (4a's ⌥ measure, S121, and 4c's
// kept measurements, S198). Pure and unit-free: Inspect passes screen boxes,
// the kept layer passes canvas boxes, and the labels carry the page's px.

import type { DesignGaps } from "../shared/design-canvas/inspect-values";

export type Box = { left: number; top: number; right: number; bottom: number };
export type MeasureSegment = {
  x: number;
  y: number;
  length: number;
  vertical: boolean;
  value: number;
};

/** The lines between the selected box and the target, labelled with the gaps' values. */
export function measureSegments(selected: Box, target: Box, gaps: DesignGaps): MeasureSegment[] {
  const midX = (selected.left + selected.right) / 2;
  const midY = (selected.top + selected.bottom) / 2;
  const across = (from: number, to: number) => ({
    start: Math.min(from, to),
    length: Math.abs(to - from),
  });
  if (gaps.kind === "inside") {
    const top = across(target.top, selected.top);
    const bottom = across(selected.bottom, target.bottom);
    const left = across(target.left, selected.left);
    const right = across(selected.right, target.right);
    return [
      { x: midX, y: top.start, length: top.length, vertical: true, value: gaps.top },
      { x: midX, y: bottom.start, length: bottom.length, vertical: true, value: gaps.bottom },
      { x: left.start, y: midY, length: left.length, vertical: false, value: gaps.left },
      { x: right.start, y: midY, length: right.length, vertical: false, value: gaps.right },
    ];
  }
  const segments: MeasureSegment[] = [];
  // Where the boxes share a band, the line runs through its middle; otherwise through the selected box's.
  const band = (startA: number, endA: number, startB: number, endB: number, fallback: number) => {
    const start = Math.max(startA, startB);
    const end = Math.min(endA, endB);
    return end > start ? (start + end) / 2 : fallback;
  };
  if (gaps.horizontal !== null) {
    const span =
      target.left >= selected.right
        ? across(selected.right, target.left)
        : across(target.right, selected.left);
    segments.push({
      x: span.start,
      y: band(selected.top, selected.bottom, target.top, target.bottom, midY),
      length: span.length,
      vertical: false,
      value: gaps.horizontal,
    });
  }
  if (gaps.vertical !== null) {
    const span =
      target.top >= selected.bottom
        ? across(selected.bottom, target.top)
        : across(target.bottom, selected.top);
    segments.push({
      x: band(selected.left, selected.right, target.left, target.right, midX),
      y: span.start,
      length: span.length,
      vertical: true,
      value: gaps.vertical,
    });
  }
  return segments;
}

/** A segment cut to `region`, or null when none of it is inside. */
export function clipSegment(segment: MeasureSegment, region: Box): MeasureSegment | null {
  if (segment.vertical) {
    if (segment.x < region.left || segment.x > region.right) return null;
    const start = Math.max(segment.y, region.top);
    const end = Math.min(segment.y + segment.length, region.bottom);
    return end > start ? { ...segment, y: start, length: end - start } : null;
  }
  if (segment.y < region.top || segment.y > region.bottom) return null;
  const start = Math.max(segment.x, region.left);
  const end = Math.min(segment.x + segment.length, region.right);
  return end > start ? { ...segment, x: start, length: end - start } : null;
}
