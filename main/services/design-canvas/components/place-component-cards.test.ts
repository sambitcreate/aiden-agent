// Shared multi-card component grid placement tests (Main m5: framesPerPage & frames caps + truncation).

import assert from "node:assert/strict";
import test from "node:test";
import { DESIGN_CANVAS_LIMITS, emptyDesignCanvas } from "../../../../renderer/shared/design-canvas/schema.js";
import { placeComponentCardGrid, type ComponentGridCardSpec } from "./place-component-cards.js";

function makeSpec(i: number): ComponentGridCardSpec {
  return {
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: `Card${i}`,
    title: `Card${i}`,
    viewport: { width: 400, height: 240 },
    scale: 1,
  };
}

test("enforces framesPerPage cap and reports truncated: true without exceeding the page limit (Main m5)", () => {
  const base = emptyDesignCanvas();
  const pageId = base.pages[0]!.id;
  // Fill page to framesPerPage - 4 (4 slots left: room for 1 group + 3 cards out of 6 requested)
  const existing = Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage - 4 }, (_, i) => ({
    id: `existing-${i}`,
    kind: "note" as const,
    title: `N${i}`,
    text: "x",
    x: i * 10,
    y: 0,
    w: 200,
    h: 100,
    pageId,
    createdBy: "person" as const,
  }));
  const doc = { ...base, frames: existing };
  let seq = 0;
  const res = placeComponentCardGrid(doc, {
    cards: Array.from({ length: 6 }, (_, i) => makeSpec(i)),
    pageId,
    view: { pageId, viewport: { x: 0, y: 0, w: 1200, h: 800 } },
    createdBy: "person",
    groupTitle: "Button",
    newId: () => `new-${++seq}`,
  });

  assert.equal("error" in res, false);
  if ("error" in res) return;
  assert.equal(res.truncated, true, "must report truncated when framesPerPage stops placement");
  assert.equal(res.placedIds.length, 3, "places 1 group + 3 cards = 4 slots");
  assert.ok(res.groupId, "creates group when room >= 3");
  assert.equal(
    res.doc.frames.filter((f) => f.pageId === pageId).length,
    DESIGN_CANVAS_LIMITS.framesPerPage,
    "never exceeds framesPerPage",
  );
});

test("skips group when only 2 slots remain and returns full when 0 slots remain", () => {
  const base = emptyDesignCanvas();
  const pageId = base.pages[0]!.id;
  const existing = Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage - 2 }, (_, i) => ({
    id: `existing-${i}`,
    kind: "note" as const,
    title: `N${i}`,
    text: "x",
    x: i * 10,
    y: 0,
    w: 200,
    h: 100,
    pageId,
    createdBy: "person" as const,
  }));
  let seq = 0;
  const twoLeft = placeComponentCardGrid(
    { ...base, frames: existing },
    {
      cards: [makeSpec(1), makeSpec(2), makeSpec(3)],
      pageId,
      view: { pageId, viewport: { x: 0, y: 0, w: 1200, h: 800 } },
      createdBy: "aiden",
      groupTitle: "Button",
      newId: () => `new-${++seq}`,
    },
  );
  assert.equal("error" in twoLeft, false);
  if ("error" in twoLeft) return;
  assert.equal(twoLeft.groupId, undefined);
  assert.equal(twoLeft.placedIds.length, 2);
  assert.equal(twoLeft.truncated, true);
  assert.equal(twoLeft.doc.frames.length, DESIGN_CANVAS_LIMITS.framesPerPage);

  // Now 0 slots remain on this page -> returns error: "full"
  const zeroLeft = placeComponentCardGrid(twoLeft.doc, {
    cards: [makeSpec(4)],
    pageId,
    view: { pageId, viewport: { x: 0, y: 0, w: 1200, h: 800 } },
    createdBy: "aiden",
    newId: () => `new-${++seq}`,
  });
  assert.deepEqual(zeroLeft, { error: "full" });
});
