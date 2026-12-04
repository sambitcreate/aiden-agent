// Tidy up (⇧T): the selection, or the page, laid out the way canvas_arrange
// lays frames out. Every expected box here is worked out by hand.

import assert from "node:assert/strict";
import test from "node:test";
import { tidyUp } from "./arrange.js";
import { syncConnectors } from "./connectors.js";
import { emptyDesignCanvas, type DesignCanvas, type DesignFrame } from "./schema.js";

function card(id: string, x: number, y: number, overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "shape",
    shape: "rect",
    title: id,
    x,
    y,
    w: 100,
    h: 80,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

function group(
  id: string,
  x: number,
  y: number,
  w: number,
  h: number,
  overrides: Partial<DesignFrame> = {},
): DesignFrame {
  return {
    id,
    kind: "group",
    title: id,
    x,
    y,
    w,
    h,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

function canvas(...frames: DesignFrame[]): DesignCanvas {
  return syncConnectors({ ...emptyDesignCanvas(), revision: 1, frames });
}

const at = (doc: DesignCanvas, id: string) => {
  const frame = doc.frames.find((entry) => entry.id === id)!;
  return [frame.x, frame.y];
};
const boxOf = (doc: DesignCanvas, id: string) => {
  const frame = doc.frames.find((entry) => entry.id === id)!;
  return [frame.x, frame.y, frame.w, frame.h];
};

test("three loose frames tidy into a row from their top-left, in reading order, 64 apart", () => {
  // (0,0) and (300,10) read as one band (10 is above the middle of the first, 40);
  // (150,200) is the next band. The row starts at the set's top-left, (0,0).
  const doc = canvas(card("b", 300, 10), card("a", 0, 0), card("c", 150, 200));
  const result = tidyUp(doc, { pageId: "page-1", selection: ["a", "b", "c"] });
  assert.deepEqual(
    [at(result.doc, "a"), at(result.doc, "b"), at(result.doc, "c")],
    [
      [0, 0],
      [164, 0],
      [328, 0],
    ],
  );
  assert.equal(result.moved, 2, "a was already in its place");
  assert.equal(result.locked, 0);
});

test("five frames tidy into a 3-column grid with an 80 row gap", () => {
  const doc = canvas(
    card("1", 20, 0),
    card("2", 600, 5),
    card("3", 1200, 0),
    card("4", 30, 660),
    card("5", 900, 650),
  );
  const { doc: next } = tidyUp(doc, { pageId: "page-1", selection: ["1", "2", "3", "4", "5"] });
  // Bands: 1, 2 and 3 (tops 0 to 5), then 4 and 5 (660 is above 650's middle, 690).
  // ceil(sqrt(5)) = 3 columns of 100 + 64; rows of 80 + 80, from (20, 0).
  assert.deepEqual(
    ["1", "2", "3", "4", "5"].map((id) => at(next, id)),
    [
      [20, 0],
      [184, 0],
      [348, 0],
      [20, 160],
      [184, 160],
    ],
  );
});

test("with nothing selected, the page's top-level frames move and lines and strokes stay", () => {
  const stroke: DesignFrame = {
    id: "pencil",
    kind: "stroke",
    title: "Pencil",
    x: 500,
    y: 500,
    w: 40,
    h: 40,
    points: [
      [0, 0],
      [1, 1],
    ],
    pageId: "page-1",
    createdBy: "person",
  };
  const line: DesignFrame = {
    id: "line",
    kind: "connector",
    title: "Line",
    x: 0,
    y: 0,
    w: 1,
    h: 1,
    pageId: "page-1",
    createdBy: "person",
    ends: [
      { x: 700, y: 700 },
      { x: 800, y: 760 },
    ],
  };
  const other = card("elsewhere", 900, 900, { pageId: "page-2" });
  const doc = canvas(card("a", 0, 0), card("b", 400, 300), stroke, line, other);
  const result = tidyUp(doc, { pageId: "page-1", selection: [] });
  assert.deepEqual(
    [at(result.doc, "a"), at(result.doc, "b")],
    [
      [0, 0],
      [164, 0],
    ],
  );
  assert.deepEqual(boxOf(result.doc, "pencil"), boxOf(doc, "pencil"));
  assert.deepEqual(result.doc.frames.find((frame) => frame.id === "line")!.ends, line.ends);
  assert.deepEqual(at(result.doc, "elsewhere"), [900, 900]);
  assert.equal(result.moved, 1);
});

test("hidden frames are neither moved nor counted, with or without a selection", () => {
  const doc = canvas(
    card("a", 0, 0),
    card("b", 400, 300),
    card("ghost", 50, 900, { hidden: true }),
  );
  for (const selection of [[], ["a", "b", "ghost"]]) {
    const result = tidyUp(doc, { pageId: "page-1", selection });
    assert.deepEqual(at(result.doc, "ghost"), [50, 900]);
    assert.deepEqual(at(result.doc, "b"), [164, 0], "the hidden frame isn't in the row either");
    assert.equal(result.moved, 1);
  }
});

test("unlocked members of a locked group are tidied, and the locked group keeps its box", () => {
  const doc = canvas(
    group("g", 0, 0, 600, 600, { locked: true }),
    card("m1", 100, 100, { groupId: "g" }),
    card("m2", 300, 400, { groupId: "g" }),
  );
  const result = tidyUp(doc, { pageId: "page-1", selection: ["m1", "m2"] });
  assert.deepEqual(
    [at(result.doc, "m1"), at(result.doc, "m2")],
    [
      [100, 100],
      [264, 100],
    ],
  );
  assert.deepEqual(boxOf(result.doc, "g"), [0, 0, 600, 600]);
});

test("a selected group moves with its members, and its selected members aren't moved twice", () => {
  const doc = canvas(
    group("g", 0, 0, 300, 200),
    card("m1", 32, 48, { groupId: "g" }),
    card("m2", 168, 48, { groupId: "g" }),
    card("f", 50, 600),
  );
  const result = tidyUp(doc, { pageId: "page-1", selection: ["g", "m1", "f"] });
  // The set is g and f: g stays at (0,0), f goes 64 right of g's 300 width.
  assert.deepEqual(at(result.doc, "f"), [364, 0]);
  assert.deepEqual(
    [at(result.doc, "g"), at(result.doc, "m1"), at(result.doc, "m2")],
    [
      [0, 0],
      [32, 48],
      [168, 48],
    ],
  );
  assert.equal(result.moved, 1);
});

test("members of two groups are tidied inside each group, and each group refits", () => {
  const doc = canvas(
    group("ga", 0, 0, 500, 500),
    card("a1", 32, 48, { groupId: "ga" }),
    card("a2", 300, 300, { groupId: "ga" }),
    group("gb", 1000, 0, 500, 500),
    card("b1", 1032, 300, { groupId: "gb" }),
    card("b2", 1300, 48, { groupId: "gb" }),
  );
  const result = tidyUp(doc, { pageId: "page-1", selection: ["a1", "a2", "b1", "b2"] });
  assert.deepEqual(
    [at(result.doc, "a1"), at(result.doc, "a2")],
    [
      [32, 48],
      [196, 48],
    ],
  );
  // gb's set starts at its members' top-left, (1032, 48); b2 reads first (it is higher).
  assert.deepEqual(
    [at(result.doc, "b2"), at(result.doc, "b1")],
    [
      [1032, 48],
      [1196, 48],
    ],
  );
  // Each group fits its members: 32 and 48 in, 32 out on the right and bottom.
  assert.deepEqual(boxOf(result.doc, "ga"), [0, 0, 328, 160]);
  assert.deepEqual(boxOf(result.doc, "gb"), [1000, 0, 328, 160]);
});

test("locked frames and a group with a locked member stay, and are counted", () => {
  const doc = canvas(
    card("a", 0, 0),
    card("b", 400, 300),
    card("pinned", 900, 50, { locked: true }),
    group("g", 1200, 0, 300, 200),
    card("held", 1232, 48, { groupId: "g", locked: true }),
  );
  const result = tidyUp(doc, { pageId: "page-1", selection: ["a", "b", "pinned", "g"] });
  assert.deepEqual(
    [at(result.doc, "a"), at(result.doc, "b")],
    [
      [0, 0],
      [164, 0],
    ],
  );
  assert.deepEqual(at(result.doc, "pinned"), [900, 50]);
  assert.deepEqual(boxOf(result.doc, "g"), [1200, 0, 300, 200]);
  assert.equal(result.locked, 2);
});

test("a single frame, or frames already tidy, return the same document object and moved 0", () => {
  const single = canvas(card("a", 40, 40), card("b", 900, 900));
  const one = tidyUp(single, { pageId: "page-1", selection: ["a"] });
  assert.equal(one.doc, single);
  assert.equal(one.moved, 0);
  const tidy = canvas(card("a", 0, 0), card("b", 164, 0), card("c", 328, 0));
  const again = tidyUp(tidy, { pageId: "page-1", selection: [] });
  assert.equal(again.doc, tidy);
  assert.equal(again.moved, 0);
});

test("a connector between two tidied frames follows them", () => {
  const arrow: DesignFrame = {
    id: "ab",
    kind: "connector",
    title: "Arrow",
    x: 0,
    y: 0,
    w: 1,
    h: 1,
    arrow: "end",
    pageId: "page-1",
    createdBy: "person",
    ends: [
      { x: 0, y: 0, frameId: "a" },
      { x: 0, y: 0, frameId: "b" },
    ],
  };
  const doc = canvas(card("a", 0, 0), card("b", 600, 0), arrow);
  const result = tidyUp(doc, { pageId: "page-1", selection: ["a", "b", "ab"] });
  assert.deepEqual(at(result.doc, "b"), [164, 0]);
  // a's right edge (100, 40) to b's left edge (164, 40).
  assert.deepEqual(
    result.doc.frames.find((frame) => frame.id === "ab")!.ends!.map((end) => [end.x, end.y]),
    [
      [100, 40],
      [164, 40],
    ],
  );
});
