import assert from "node:assert/strict";
import { test } from "node:test";
import {
  computePrependedHeight,
  computeVirtualLayout,
  computeVirtualRange,
  estimateMessageRowHeight,
} from "./virtual-message-list";

function makeMessages(count: number) {
  return Array.from({ length: count }, (_, index) => ({
    id: `m-${index}`,
    role: index % 2 === 0 ? ("user" as const) : ("assistant" as const),
    content: `Row ${index}`,
  }));
}

test("computeVirtualLayout uses measured heights and accumulates exact flex-gap offsets", () => {
  const messages = makeMessages(4);
  const measured = new Map<string, number>([
    ["m-0", 100],
    ["m-2", 250],
  ]);
  const layout = computeVirtualLayout(messages, measured, 16);

  const est1 = estimateMessageRowHeight(messages[1]!);
  const est3 = estimateMessageRowHeight(messages[3]!);

  assert.deepEqual(layout.heights, [100, est1, 250, est3]);
  assert.deepEqual(layout.offsets, [
    0,
    100 + 16,
    100 + 16 + est1 + 16,
    100 + 16 + est1 + 16 + 250 + 16,
  ]);
  assert.equal(layout.totalHeight, 100 + est1 + 250 + est3 + 3 * 16);
});

test("computeVirtualRange mounts only visible rows plus overscan and preserves exact total height", () => {
  const messages = makeMessages(100);
  const measured = new Map(messages.map((m) => [m.id, 100]));
  const gapPx = 20;
  const layout = computeVirtualLayout(messages, measured, gapPx);

  // Anchored to bottom: mounts newest slice only.
  const bottomRange = computeVirtualRange(layout, {
    scrollTop: 0,
    viewportHeight: 600,
    overscanRows: 4,
    anchorToBottom: true,
  });
  assert.equal(bottomRange.endIndex, 99);
  assert.ok(bottomRange.startIndex > 80, "only tail rows are mounted when anchored to bottom");
  assert.ok(bottomRange.topSpacerHeight > 0);
  assert.equal(bottomRange.bottomSpacerHeight, 0);

  // Scrolled into the middle: both spacers exist and total height matches layout.totalHeight.
  const midRange = computeVirtualRange(layout, {
    scrollTop: 5000,
    viewportHeight: 600,
    overscanRows: 3,
    anchorToBottom: false,
  });
  assert.ok(midRange.startIndex > 30 && midRange.endIndex < 60);
  assert.ok(midRange.topSpacerHeight > 0);
  assert.ok(midRange.bottomSpacerHeight > 0);

  const visibleCount = midRange.endIndex - midRange.startIndex + 1;
  const visibleHeight = visibleCount * 100 + Math.max(0, visibleCount - 1) * gapPx;
  const reconstructedTotal =
    midRange.topSpacerHeight + gapPx + visibleHeight + gapPx + midRange.bottomSpacerHeight;
  assert.equal(reconstructedTotal, layout.totalHeight);
});

test("computePrependedHeight returns the exact height added before the previous oldest message", () => {
  const older = makeMessages(30);
  const existing = makeMessages(20).map((m, i) => ({
    ...m,
    id: `existing-${i}`,
  }));
  const combined = [...older, ...existing];
  const measured = new Map(combined.map((m) => [m.id, 80]));
  const gapPx = 10;

  assert.equal(computePrependedHeight("existing-0", combined, measured, gapPx), 30 * (80 + 10));
  assert.equal(computePrependedHeight("m-0", combined, measured, gapPx), 0);
  assert.equal(computePrependedHeight(null, combined, measured, gapPx), 0);
});
