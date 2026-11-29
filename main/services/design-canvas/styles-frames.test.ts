// 5b (S235): placing a Styles frame, which every caller (Add ▸ Styles frame,
// canvas_place_frame and the frame after a draft) runs inside store.update.

import assert from "node:assert/strict";
import test from "node:test";
import { DESIGN_CANVAS_LIMITS, emptyDesignCanvas, type DesignCanvas, type DesignFrame } from "../../../renderer/shared/design-canvas/schema.js";
import { placeStylesFrame } from "./styles-frames.js";

const view = { x: 0, y: 0, w: 2000, h: 1600 };
let next = 0;
const newId = () => `s${++next}`;

function twoPages(...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), pages: [{ id: "page-1", name: "One" }, { id: "page-2", name: "Two" }], frames };
}

const place = (doc: DesignCanvas, appRoot: string, pageId = "page-1", createdBy: "person" | "aiden" = "person") =>
  placeStylesFrame(doc, { appRoot, title: `Styles of ${appRoot}`, pageId, createdBy, view, newId });

test("places a 960 × 720 frame on the page beside the view", () => {
  const note: DesignFrame = { id: "n", kind: "note", title: "n", text: "", x: 100, y: 100, w: 240, h: 160, pageId: "page-1", createdBy: "person" };
  const { doc, result } = place(twoPages(note), "apps/web", "page-1", "aiden");
  assert.ok("placed" in result);
  assert.equal(result.pageId, "page-1");
  const frame = doc.frames.find((entry) => entry.id === result.placed)!;
  assert.deepEqual(
    [frame.kind, frame.title, frame.appRoot, frame.w, frame.h, frame.createdBy, frame.pageId],
    ["styles", "Styles of apps/web", "apps/web", 960, 720, "aiden", "page-1"],
  );
  assert.deepEqual([frame.x, frame.y], [note.x + note.w + 64, note.y], "right of the last frame in view, as every placement goes");
});

test("a second for the same app root on that page is already", () => {
  const first = place(twoPages(), "apps/web");
  assert.ok("placed" in first.result);
  const second = place(first.doc, "apps/web");
  assert.deepEqual(second.result, { already: first.result.placed, pageId: "page-1" });
  assert.equal(second.doc, first.doc, "nothing changes");
});

test("another app root, or another page, places a new one", () => {
  const first = place(twoPages(), "apps/web");
  const admin = place(first.doc, "apps/admin");
  const elsewhere = place(admin.doc, "apps/web", "page-2");
  assert.ok("placed" in admin.result && "placed" in elsewhere.result);
  assert.equal(elsewhere.result.pageId, "page-2");
  assert.equal(elsewhere.doc.frames.filter((entry) => entry.kind === "styles").length, 3);
});

test("a full canvas answers full", () => {
  const full = twoPages(
    ...Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage }, (_, index): DesignFrame => ({
      id: `n${index}`, kind: "note", title: "n", text: "", x: index * 10, y: 0, w: 40, h: 40, pageId: "page-1", createdBy: "person",
    })),
  );
  const { doc, result } = place(full, "apps/web");
  assert.deepEqual(result, { error: "full" });
  assert.equal(doc, full);
});
