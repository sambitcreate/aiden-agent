import assert from "node:assert/strict";
import test from "node:test";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import {
  applyNodeChanges,
  duplicateFrames,
  nodesFromCanvas,
  placeFrame,
  presentedFrameIds,
  resolveCanvasFocus,
} from "./canvas-adapter-core";

function frame(id: string, overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "note",
    title: id,
    x: 0,
    y: 0,
    w: 200,
    h: 120,
    text: "",
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

function canvas(...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), revision: 3, frames };
}

const byId = (doc: DesignCanvas, id: string) => doc.frames.find((entry) => entry.id === id);
const box = (entry: DesignFrame | undefined) =>
  entry && { x: entry.x, y: entry.y, w: entry.w, h: entry.h };
let counter = 0;
const newId = () => `new-${++counter}`;

const grouped = canvas(
  frame("a", { groupId: "g", x: 120, y: 140 }),
  frame("g", { kind: "group", x: 100, y: 100, w: 800, h: 400 }),
  frame("b", { groupId: "g", x: 400, y: 140 }),
  frame("loose", { x: 2000, y: 0 }),
);

test("groups come first so their frames draw above them, and selection and box carry over", () => {
  const nodes = nodesFromCanvas(grouped, "page-1", new Set(["b"]));
  assert.deepEqual(
    nodes.map((node) => node.id),
    ["g", "a", "b", "loose"],
  );
  const b = nodes.find((node) => node.id === "b")!;
  assert.equal(b.type, "note");
  assert.deepEqual(b.position, { x: 400, y: 140 });
  assert.equal(b.width, 200);
  assert.equal(b.height, 120);
  assert.equal(b.selected, true);
  assert.equal(nodes.find((node) => node.id === "a")!.selected, false);
  assert.equal(b.data.frame, byId(grouped, "b"));
});

test("moving a frame inside a group moves only that frame", () => {
  const next = applyNodeChanges(grouped, [
    { type: "position", id: "a", position: { x: 150, y: 160 } },
  ]);
  assert.deepEqual(box(byId(next, "a")), { x: 150, y: 160, w: 200, h: 120 });
  assert.deepEqual(box(byId(next, "g")), box(byId(grouped, "g")));
  assert.deepEqual(box(byId(next, "b")), box(byId(grouped, "b")));
  assert.equal(grouped.frames[0]!.x, 120, "the input document is not mutated");
});

test("moving a group carries its frames by the same delta and leaves other frames", () => {
  const next = applyNodeChanges(grouped, [
    { type: "position", id: "g", position: { x: 130, y: 90 } },
  ]);
  assert.deepEqual(box(byId(next, "g")), { x: 130, y: 90, w: 800, h: 400 });
  assert.deepEqual(box(byId(next, "a")), { x: 150, y: 130, w: 200, h: 120 });
  assert.deepEqual(box(byId(next, "b")), { x: 430, y: 130, w: 200, h: 120 });
  assert.deepEqual(box(byId(next, "loose")), box(byId(grouped, "loose")));
});

test("dragging a group together with one of its selected frames moves that frame once", () => {
  const next = applyNodeChanges(grouped, [
    { type: "position", id: "g", position: { x: 130, y: 100 } },
    { type: "position", id: "a", position: { x: 150, y: 140 } },
  ]);
  assert.deepEqual(box(byId(next, "a")), { x: 150, y: 140, w: 200, h: 120 });
  assert.deepEqual(box(byId(next, "b")), { x: 430, y: 140, w: 200, h: 120 });
});

test("a resize is clamped to 40-8000 px on each side", () => {
  const small = applyNodeChanges(grouped, [
    {
      type: "dimensions",
      id: "a",
      dimensions: { width: 5, height: 20_000 },
      resizing: true,
      setAttributes: true,
    },
  ]);
  assert.deepEqual(box(byId(small, "a")), { x: 120, y: 140, w: 40, h: 8000 });
});

// ── 3c (S89): an edge reflows, a corner scales ──

const liveApp = (overrides: Partial<DesignFrame> = {}) =>
  canvas(
    frame("app", {
      kind: "app",
      appRoot: ".",
      route: "/pricing",
      viewport: { width: 1280, height: 800 },
      scale: 0.5,
      x: 1000,
      w: 640,
      h: 436,
      ...overrides,
    }),
  );

test("an app frame's edge resize changes its viewport and keeps its scale", () => {
  const next = applyNodeChanges(
    liveApp(),
    [
      {
        type: "dimensions",
        id: "app",
        dimensions: { width: 590, height: 436 },
        resizing: true,
        setAttributes: true,
      },
    ],
    new Map([["app", "right"]]),
  );
  const resized = byId(next, "app")!;
  assert.deepEqual(resized.viewport, { width: 1180, height: 800 });
  assert.equal(resized.scale, 0.5);
  assert.deepEqual(box(resized), { x: 1000, y: 0, w: 590, h: 436 });
});

test("an app frame's corner resize still scales: the corner mode and no map both match today's call", () => {
  const change = [
    {
      type: "dimensions" as const,
      id: "app",
      dimensions: { width: 800, height: 536 },
      resizing: true,
      setAttributes: true,
    },
  ];
  const today = applyNodeChanges(liveApp(), change);
  assert.equal(byId(today, "app")!.scale, 0.625);
  assert.deepEqual(byId(today, "app")!.viewport, { width: 1280, height: 800 });
  assert.deepEqual(applyNodeChanges(liveApp(), change, new Map([["app", "corner"]])), today);
  assert.deepEqual(applyNodeChanges(liveApp(), change, new Map()), today);
  // A mode for another frame changes nothing here.
  assert.deepEqual(applyNodeChanges(liveApp(), change, new Map([["other", "right"]])), today);
});

test("a left-edge batch of position and dimensions keeps the right edge, even past the clamp", () => {
  const next = applyNodeChanges(
    liveApp(),
    [
      { type: "position", id: "app", position: { x: 1600, y: 0 } },
      {
        type: "dimensions",
        id: "app",
        dimensions: { width: 40, height: 436 },
        resizing: true,
        setAttributes: true,
      },
    ],
    new Map([["app", "left"]]),
  );
  const resized = byId(next, "app")!;
  assert.equal(resized.viewport!.width, 200);
  assert.equal(resized.w, 100);
  assert.equal(resized.x, 1000 + 640 - 100);
  assert.equal(resized.scale, 0.5);
});

test("the final resizing:false change in edge mode keeps the scale", () => {
  const modes = new Map([["app", "left" as const]]);
  const dragged = applyNodeChanges(
    liveApp(),
    [
      { type: "position", id: "app", position: { x: 1600, y: 0 } },
      {
        type: "dimensions",
        id: "app",
        dimensions: { width: 40, height: 436 },
        resizing: true,
        setAttributes: true,
      },
    ],
    modes,
  );
  // xyflow ends with the last size it computed, and no position.
  const ended = applyNodeChanges(
    dragged,
    [{ type: "dimensions", id: "app", dimensions: { width: 40, height: 436 }, resizing: false }],
    modes,
  );
  const final = byId(ended, "app")!;
  assert.equal(final.scale, 0.5);
  assert.deepEqual(final.viewport, { width: 200, height: 800 });
  assert.equal(final.x + final.w, 1640, "the right edge is where it started");
});

test("a viewport change that rounds to the same box is still saved", () => {
  const modes = new Map([["app", "right" as const]]);
  const quarter = liveApp({ scale: 0.25, w: 320, h: 236 });
  // 320.1 / 0.25 rounds back to 1280: nothing changed, so the same document comes back.
  const same = applyNodeChanges(
    quarter,
    [
      {
        type: "dimensions",
        id: "app",
        dimensions: { width: 320.1, height: 236 },
        resizing: true,
        setAttributes: true,
      },
    ],
    modes,
  );
  assert.equal(same, quarter);
  // 320.2 / 0.25 is 1281: the box still rounds to 320, but the viewport moved.
  const moved = applyNodeChanges(
    quarter,
    [
      {
        type: "dimensions",
        id: "app",
        dimensions: { width: 320.2, height: 236 },
        resizing: true,
        setAttributes: true,
      },
    ],
    modes,
  );
  assert.notEqual(moved, quarter);
  assert.equal(byId(moved, "app")!.w, 320);
  assert.equal(byId(moved, "app")!.viewport!.width, 1281);
});

test("a corner resize of a live app frame keeps its aspect: the width sets the scale, the viewport stays", () => {
  const app = canvas(
    frame("app", {
      kind: "app",
      appRoot: ".",
      route: "/pricing",
      viewport: { width: 1280, height: 800 },
      scale: 0.5,
      w: 640,
      h: 436,
    }),
  );
  const wider = applyNodeChanges(app, [
    {
      type: "dimensions",
      id: "app",
      dimensions: { width: 800, height: 450 },
      resizing: true,
      setAttributes: true,
    },
  ]);
  const resized = byId(wider, "app")!;
  assert.equal(resized.scale, 0.625);
  assert.deepEqual(resized.viewport, { width: 1280, height: 800 });
  assert.deepEqual(
    box(resized),
    { x: 0, y: 0, w: 800, h: 500 + 36 },
    "the box is the viewport at the new scale, plus the title row",
  );

  // Dragging only the bottom edge: the height decides.
  const taller = applyNodeChanges(app, [
    {
      type: "dimensions",
      id: "app",
      dimensions: { width: 640, height: 636 },
      resizing: true,
      setAttributes: true,
    },
  ]);
  assert.equal(byId(taller, "app")!.scale, 0.75);
  assert.deepEqual(box(byId(taller, "app")), { x: 0, y: 0, w: 960, h: 636 });
});

test("React Flow measuring a node is not an edit", () => {
  const next = applyNodeChanges(grouped, [
    { type: "dimensions", id: "a", dimensions: { width: 333, height: 222 } },
    { type: "select", id: "a", selected: true },
  ]);
  assert.equal(next, grouped, "the same document comes back, so nothing is saved");
});

test("removing a group keeps its frames and clears their group", () => {
  const next = applyNodeChanges(grouped, [{ type: "remove", id: "g" }]);
  assert.deepEqual(
    next.frames.map((entry) => entry.id),
    ["a", "b", "loose"],
  );
  assert.equal(byId(next, "a")!.groupId, undefined);
  assert.equal(byId(next, "b")!.groupId, undefined);
  assert.deepEqual(box(byId(next, "a")), box(byId(grouped, "a")));
});

test("removing a frame drops only that frame, with its comments", () => {
  const comment = (id: string, frameId?: string) => ({
    id,
    pageId: "page-1",
    ...(frameId ? { frameId } : {}),
    x: 0,
    y: 0,
    note: id,
    state: "open" as const,
    anchorState: "anchored" as const,
    createdAt: "2026-11-05T10:00:00.000Z",
  });
  const withComments = {
    ...grouped,
    comments: [comment("on-b", "b"), comment("on-a", "a"), comment("free")],
  };
  const next = applyNodeChanges(withComments, [{ type: "remove", id: "b" }]);
  assert.deepEqual(
    next.frames.map((entry) => entry.id),
    ["a", "g", "loose"],
  );
  assert.deepEqual(
    next.comments.map((entry) => entry.id),
    ["on-a", "free"],
  );
});

test("a new frame on an empty canvas is centred in the view", () => {
  const placed = placeFrame(
    emptyDesignCanvas(),
    {
      kind: "note",
      title: "Note",
      w: 200,
      h: 100,
      text: "",
      pageId: "page-1",
      createdBy: "person",
    },
    { x: -500, y: 200, w: 1000, h: 600 },
    () => "n1",
  );
  if ("error" in placed) return assert.fail(placed.error);
  assert.equal(placed.id, "n1");
  assert.deepEqual(box(byId(placed.doc, "n1")), { x: -100, y: 450, w: 200, h: 100 });
});

test("a new frame beside others in view goes 64 px right of the last one, on the same top, not on top of it", () => {
  const view = { x: 0, y: 0, w: 1000, h: 800 };
  const note = {
    kind: "note",
    title: "Note",
    w: 200,
    h: 100,
    text: "",
    pageId: "page-1",
    createdBy: "person",
  } as const;
  const first = placeFrame(emptyDesignCanvas(), note, view, () => "n1");
  if ("error" in first) return assert.fail(first.error);
  const second = placeFrame(first.doc, note, view, () => "n2");
  if ("error" in second) return assert.fail(second.error);
  assert.deepEqual(box(byId(second.doc, "n2")), { x: 400 + 200 + 64, y: 350, w: 200, h: 100 });

  // Only frames the person can see count: "loose" is off to the right, and a
  // group member follows its group, so the group is the last frame in view.
  const placed = placeFrame(grouped, note, view, () => "n3");
  if ("error" in placed) return assert.fail(placed.error);
  assert.deepEqual(box(byId(placed.doc, "n3")), { x: 900 + 64, y: 100, w: 200, h: 100 });
});

test("frames added one after another never land on each other, even once the row runs past the view", () => {
  const view = { x: 0, y: 0, w: 800, h: 800 };
  let doc = emptyDesignCanvas();
  const sizes = [
    { w: 200, h: 100 },
    { w: 640, h: 400 },
    { w: 1280, h: 800 },
    { w: 1280, h: 800 },
    { w: 320, h: 240 },
  ];
  sizes.forEach((size, index) => {
    const placed = placeFrame(
      doc,
      {
        kind: "note",
        title: `F${index}`,
        ...size,
        text: "",
        pageId: "page-1",
        createdBy: "person",
      },
      view,
      () => `f${index}`,
    );
    if ("error" in placed) return assert.fail(placed.error);
    doc = placed.doc;
  });
  for (const a of doc.frames) {
    for (const b of doc.frames) {
      if (a === b) continue;
      const overlap = a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
      assert.equal(overlap, false, `${a.id} overlaps ${b.id}`);
    }
  }
});

test("a new frame is centred when every other frame is out of view", () => {
  const placed = placeFrame(
    grouped,
    {
      kind: "note",
      title: "Note",
      w: 200,
      h: 100,
      text: "",
      pageId: "page-1",
      createdBy: "person",
    },
    { x: 5000, y: 5000, w: 1000, h: 800 },
    () => "n4",
  );
  if ("error" in placed) return assert.fail(placed.error);
  assert.deepEqual(box(byId(placed.doc, "n4")), { x: 5400, y: 5350, w: 200, h: 100 });
});

test("a new frame in a group goes 64 px right of the group's last frame, on the same top", () => {
  const placed = placeFrame(
    grouped,
    {
      kind: "file",
      title: "Pricing",
      w: 390,
      h: 844,
      groupId: "g",
      path: "design/pricing.html",
      pageId: "page-1",
      createdBy: "aiden",
    },
    { x: 0, y: 0, w: 1000, h: 800 },
    () => "f1",
  );
  if ("error" in placed) return assert.fail(placed.error);
  assert.deepEqual(box(byId(placed.doc, "f1")), { x: 664, y: 140, w: 390, h: 844 });
  assert.equal(byId(placed.doc, "f1")!.groupId, "g");
  assert.equal(placed.doc.frames.length, grouped.frames.length + 1);
});

test("an explicit position is kept, and a size outside the limits is clamped", () => {
  const placed = placeFrame(
    grouped,
    {
      kind: "note",
      title: "Here",
      x: 10,
      y: 20,
      w: 1,
      h: 99_999,
      text: "",
      pageId: "page-1",
      createdBy: "person",
    },
    { x: 0, y: 0, w: 1000, h: 800 },
    () => "p1",
  );
  if ("error" in placed) return assert.fail(placed.error);
  assert.deepEqual(box(byId(placed.doc, "p1")), { x: 10, y: 20, w: 40, h: 8000 });
});

test("a page holds at most 400 frames, and the canvas 4 000", () => {
  const note = {
    kind: "note" as const,
    title: "One more",
    w: 200,
    h: 100,
    text: "",
    createdBy: "person" as const,
  };
  const view = { x: 0, y: 0, w: 1000, h: 800 };
  const full = canvas(...Array.from({ length: 400 }, (_, index) => frame(`f${index}`)));
  assert.deepEqual(
    placeFrame(full, { ...note, pageId: "page-1" }, view, () => "extra"),
    { error: "limit" },
  );
  const almost = canvas(...Array.from({ length: 399 }, (_, index) => frame(`f${index}`)));
  assert.equal(
    "doc" in placeFrame(almost, { ...note, pageId: "page-1" }, view, () => "last"),
    true,
  );

  // Another page still has room until the canvas as a whole is full.
  const pages = Array.from({ length: 10 }, (_, index) => ({
    id: index === 0 ? "page-1" : `page-${index + 1}`,
    name: `Page ${index + 1}`,
  }));
  const second = { ...full, pages };
  assert.equal(
    "doc" in placeFrame(second, { ...note, pageId: "page-2" }, view, () => "other"),
    true,
  );
  const everywhere = {
    ...second,
    frames: [
      ...second.frames,
      ...pages
        .slice(1, 9)
        .flatMap((page) =>
          Array.from({ length: 400 }, (_, index) =>
            frame(`${page.id}-${index}`, { pageId: page.id }),
          ),
        ),
      ...Array.from({ length: 400 }, (_, index) => frame(`last-${index}`, { pageId: "page-10" })),
    ],
  };
  assert.equal(everywhere.frames.length, 4000);
  assert.deepEqual(
    placeFrame(
      { ...everywhere, pages: [...pages, { id: "page-11", name: "Page 11" }] },
      { ...note, pageId: "page-11" },
      view,
      () => "over",
    ),
    { error: "limit" },
  );
});

test("placeFrame puts the frame on the given page, and on the first page when that page is gone", () => {
  const note = {
    kind: "note" as const,
    title: "N",
    w: 200,
    h: 100,
    text: "",
    createdBy: "person" as const,
  };
  const view = { x: 0, y: 0, w: 1000, h: 800 };
  const doc = {
    ...canvas(frame("a")),
    pages: [
      { id: "page-1", name: "Page 1" },
      { id: "p2", name: "Page 2" },
    ],
  };
  const placed = placeFrame(doc, { ...note, pageId: "p2" }, view, () => "n");
  if ("error" in placed) return assert.fail(placed.error);
  assert.equal(byId(placed.doc, "n")!.pageId, "p2");
  // Page 1's frame at the centre does not push it aside: only frames on its own page count.
  assert.deepEqual(box(byId(placed.doc, "n")), { x: 400, y: 350, w: 200, h: 100 });
  const gone = placeFrame(doc, { ...note, pageId: "deleted" }, view, () => "m");
  if ("error" in gone) return assert.fail(gone.error);
  assert.equal(byId(gone.doc, "m")!.pageId, "page-1");
});

test("duplicating frames copies them 32 px down and right with new ids", () => {
  counter = 0;
  const next = duplicateFrames(grouped, ["a", "loose"], newId).doc;
  assert.equal(next.frames.length, grouped.frames.length + 2);
  assert.deepEqual(box(byId(next, "new-1")), { x: 152, y: 172, w: 200, h: 120 });
  assert.equal(byId(next, "new-1")!.groupId, "g", "a copy stays in its group");
  assert.deepEqual(box(byId(next, "new-2")), { x: 2032, y: 32, w: 200, h: 120 });
  assert.deepEqual(box(byId(next, "a")), box(byId(grouped, "a")));
});

test("duplicating a group copies its frames into the new group", () => {
  counter = 0;
  const next = duplicateFrames(grouped, ["g"], newId).doc;
  const copy = next.frames.find((entry) => entry.kind === "group" && entry.id !== "g")!;
  const members = next.frames.filter((entry) => entry.groupId === copy.id);
  assert.deepEqual(box(copy), { x: 132, y: 132, w: 800, h: 400 });
  assert.deepEqual(
    members.map((entry) => [entry.x, entry.y]),
    [
      [152, 172],
      [432, 172],
    ],
  );
  assert.equal(
    next.frames.filter((entry) => entry.groupId === "g").length,
    2,
    "the originals stay put",
  );
});

test("a copy never joins a locked group it was not copied with, and a copied locked group stays locked", () => {
  const locked = {
    ...grouped,
    frames: grouped.frames.map((entry) =>
      entry.id === "g" ? { ...entry, locked: true as const } : entry,
    ),
  };
  counter = 0;
  const member = duplicateFrames(locked, ["a"], newId).doc;
  assert.equal(
    byId(member, "new-1")!.groupId,
    undefined,
    "a member's copy leaves the locked group",
  );
  assert.equal(
    member.frames.filter((entry) => entry.groupId === "g").length,
    2,
    "the locked group keeps exactly its members",
  );
  assert.deepEqual(box(byId(member, "g")), box(byId(locked, "g")));

  counter = 0;
  const whole = duplicateFrames(locked, ["g"], newId).doc;
  const copy = whole.frames.find((entry) => entry.kind === "group" && entry.id !== "g")!;
  assert.equal(copy.locked, true);
  assert.equal(
    whole.frames.filter((entry) => entry.groupId === copy.id).length,
    2,
    "its members are in the copy",
  );
  assert.equal(whole.frames.filter((entry) => entry.groupId === "g").length, 2);
});

test("a duplicate that would pass 400 frames on a page changes nothing", () => {
  const full = canvas(...Array.from({ length: 399 }, (_, index) => frame(`f${index}`)));
  assert.equal(duplicateFrames(full, ["f0", "f1"], newId).doc, full);
  assert.equal(duplicateFrames(full, ["f0"], newId).doc.frames.length, 400);
});

test("an arrow is drawn where its ends are, and only its line takes the pointer", () => {
  const doc = canvas(
    frame("a", { kind: "shape", shape: "rect", x: 0, y: 0, w: 100, h: 60 }),
    frame("b", { kind: "shape", shape: "rect", x: 400, y: 0, w: 100, h: 60 }),
    // Stored box out of date on purpose: the node follows the ends, not the stored box.
    frame("ab", {
      kind: "connector",
      x: 9999,
      y: 9999,
      w: 1,
      h: 1,
      ends: [
        { x: 0, y: 0, frameId: "a" },
        { x: 0, y: 0, frameId: "b" },
      ],
    }),
  );
  const node = nodesFromCanvas(doc, "page-1", new Set()).find((entry) => entry.id === "ab")!;
  assert.deepEqual(node.data.ends, [
    { x: 100, y: 30 },
    { x: 400, y: 30 },
  ]);
  assert.deepEqual({ ...node.position, w: node.width }, { x: 88, y: 18, w: 324 });
  assert.equal(node.style?.pointerEvents, "none");
  assert.equal(
    nodesFromCanvas(doc, "page-1", new Set()).find((entry) => entry.id === "a")!.style,
    undefined,
  );
});

test("an artboard draws under what is in it and carries it when moved", () => {
  const doc = canvas(
    frame("card", { kind: "shape", shape: "rect", x: 50, y: 50, groupId: "board" }),
    frame("board", { kind: "frame", x: 0, y: 0, w: 800, h: 600 }),
  );
  assert.deepEqual(
    nodesFromCanvas(doc, "page-1", new Set()).map((node) => node.id),
    ["board", "card"],
  );
  const moved = applyNodeChanges(doc, [
    { type: "position", id: "board", position: { x: 100, y: 0 }, dragging: true },
  ]);
  assert.deepEqual(box(byId(moved, "card")), { x: 150, y: 50, w: 200, h: 120 });
});

test("a shape can be resized small, but an arrow's box is not resized at all", () => {
  const doc = canvas(
    frame("s", { kind: "shape", shape: "oval" }),
    frame("c", {
      kind: "connector",
      ends: [
        { x: 0, y: 0 },
        { x: 100, y: 0 },
      ],
    }),
  );
  const next = applyNodeChanges(doc, [
    { type: "dimensions", id: "s", dimensions: { width: 10, height: 2 }, resizing: true },
    { type: "dimensions", id: "c", dimensions: { width: 500, height: 500 }, resizing: true },
  ]);
  assert.deepEqual([byId(next, "s")!.w, byId(next, "s")!.h], [10, 8]);
  assert.deepEqual(byId(next, "c")!.ends, byId(doc, "c")!.ends);
});

test("duplicating boxes with the arrow between them joins the copied arrow to the copies", () => {
  counter = 0;
  const doc = canvas(
    frame("a", { kind: "shape", shape: "rect", x: 0, y: 0, w: 100, h: 60 }),
    frame("b", { kind: "shape", shape: "rect", x: 400, y: 0, w: 100, h: 60 }),
    frame("ab", {
      kind: "connector",
      ends: [
        { x: 100, y: 30, frameId: "a" },
        { x: 400, y: 30, frameId: "b" },
      ],
    }),
  );
  const all = duplicateFrames(doc, ["a", "b", "ab"], newId).doc;
  const copied = all.frames.find((entry) => entry.kind === "connector" && entry.id !== "ab")!;
  assert.deepEqual(
    copied.ends!.map((end) => end.frameId),
    ["new-1", "new-2"],
  );
  // Copied alone, the arrow's ends become free ends beside the original's.
  counter = 0;
  const alone = duplicateFrames(doc, ["ab"], newId).doc;
  assert.deepEqual(alone.frames.find((entry) => entry.id === "new-1")!.ends, [
    { x: 132, y: 62 },
    { x: 432, y: 62 },
  ]);
});

test("a hidden frame is not drawn, and an artboard's items hide with it", () => {
  const doc = canvas(
    frame("board", { kind: "frame", hidden: true }),
    frame("inside", { groupId: "board" }),
    frame("shown"),
  );
  const hidden = new Map(
    nodesFromCanvas(doc, "page-1", new Set()).map((node) => [node.id, node.hidden === true]),
  );
  assert.deepEqual(Object.fromEntries(hidden), { board: true, inside: true, shown: false });
});

test("a locked frame does not move, resize or go away, and its copy is unlocked", () => {
  const doc = canvas(frame("pinned", { locked: true, x: 10, y: 20 }), frame("free"));
  const after = applyNodeChanges(doc, [
    { type: "position", id: "pinned", position: { x: 500, y: 500 } },
    { type: "dimensions", id: "pinned", dimensions: { width: 900, height: 900 }, resizing: true },
    { type: "remove", id: "pinned" },
  ]);
  assert.equal(after, doc);
  assert.deepEqual(box(byId(applyNodeChanges(doc, [{ type: "remove", id: "free" }]), "pinned")), {
    x: 10,
    y: 20,
    w: 200,
    h: 120,
  });
  const node = nodesFromCanvas(doc, "page-1", new Set(["pinned"])).find(
    (entry) => entry.id === "pinned",
  )!;
  assert.equal(node.draggable, false);
  assert.equal(node.deletable, false);
  const copied = duplicateFrames(doc, ["pinned"], newId).doc;
  assert.equal(copied.frames[copied.frames.length - 1]!.locked, undefined);
});

test("presenting a frame shows it with what is in it and its own arrows, never a neighbour on top of it", () => {
  const doc = canvas(
    frame("board", { kind: "frame", x: 0, y: 0, w: 1000, h: 800 }),
    frame("inner", { kind: "group", groupId: "board", x: 50, y: 50, w: 400, h: 300 }),
    frame("deep", { groupId: "inner", x: 60, y: 60 }),
    frame("title", { groupId: "board", x: 500, y: 50 }),
    // Lies over the artboard without being part of it.
    frame("overlap", { x: 100, y: 100 }),
    frame("beside", { x: 1010, y: 0 }),
    frame("inside-arrow", {
      kind: "connector",
      ends: [
        { x: 0, y: 0, frameId: "deep", side: "right" },
        { x: 0, y: 0, frameId: "title", side: "left" },
      ],
    }),
    frame("outward-arrow", {
      kind: "connector",
      ends: [
        { x: 0, y: 0, frameId: "title", side: "right" },
        { x: 0, y: 0, frameId: "beside", side: "left" },
      ],
    }),
    frame("loose-arrow", {
      kind: "connector",
      ends: [
        { x: 10, y: 10 },
        { x: 90, y: 90 },
      ],
    }),
  );
  assert.deepEqual([...presentedFrameIds(doc, "board")].sort(), [
    "board",
    "deep",
    "inner",
    "inside-arrow",
    "title",
  ]);
  assert.deepEqual([...presentedFrameIds(doc, "beside")], ["beside"]);
  assert.equal(presentedFrameIds(doc, "gone").size, 0);
});

test("canvas focus waits until every target frame is present and measured before fitting", () => {
  const measured = new Set(["f1"]);
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: ["f1", "f2"],
      nodeIds: ["f1", "f2"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 200,
      maxWaitMs: 3_000,
    }),
    { action: "wait" },
    "having only the first frame measured is not enough when fitting two",
  );
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: [],
      nodeIds: ["f1", "f2"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 200,
      maxWaitMs: 3_000,
    }),
    { action: "wait" },
    "whole-page focus waits for every page frame to be measured too",
  );

  measured.add("f2");
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: ["f1", "f2"],
      nodeIds: ["f1", "f2", "other"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 200,
      maxWaitMs: 3_000,
    }),
    { action: "fit", ids: ["f1", "f2"] },
  );
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: [],
      nodeIds: ["f1", "f2"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 200,
      maxWaitMs: 3_000,
    }),
    { action: "fit", ids: [] },
  );
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: ["gone"],
      nodeIds: ["f1"],
      isMeasured: () => true,
      waitedMs: 3_000,
      maxWaitMs: 3_000,
    }),
    { action: "drop" },
  );
});

test("hidden frames never stall canvas focus or enter fitView targets", () => {
  const measured = new Set(["f1"]);
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: [],
      nodeIds: ["f1", "hidden-1"],
      hiddenIds: ["hidden-1"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 0,
      maxWaitMs: 3_000,
    }),
    { action: "fit", ids: [] },
    "whole-page focus fits immediately once visible frames are measured, ignoring unmeasured hidden frames",
  );
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: ["f1", "hidden-1"],
      nodeIds: ["f1", "hidden-1"],
      hiddenIds: ["hidden-1"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 0,
      maxWaitMs: 3_000,
    }),
    { action: "fit", ids: ["f1"] },
    "targeted focus fits only visible requested frames without waiting on hidden ones",
  );
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: ["hidden-1"],
      nodeIds: ["f1", "hidden-1"],
      hiddenIds: ["hidden-1"],
      isMeasured: (id) => measured.has(id),
      waitedMs: 0,
      maxWaitMs: 3_000,
    }),
    { action: "drop" },
    "focusing only hidden frames drops immediately instead of stalling 3 s",
  );
  assert.deepEqual(
    resolveCanvasFocus({
      requestedIds: [],
      nodeIds: ["hidden-1"],
      hiddenIds: ["hidden-1"],
      isMeasured: () => false,
      waitedMs: 0,
      maxWaitMs: 3_000,
    }),
    { action: "drop" },
    "whole-page focus drops immediately when every frame on the page is hidden",
  );
});

test("4c: ⌘D's copy of a frame has no measures", () => {
  const measure = {
    id: "m1",
    from: { selector: "h1", tag: "h1", text: "", rect: { x: 0, y: 0, w: 10, h: 10 } },
    to: { selector: "main", tag: "main", text: "", rect: { x: 0, y: 0, w: 100, h: 100 } },
    relation: "inside" as const,
    gaps: { kind: "inside" as const, top: 0, right: 90, bottom: 90, left: 0 },
    state: "ok" as const,
    createdAt: "2026-11-29T00:00:00.000Z",
  };
  const doc = canvas(frame("p", { kind: "file", path: "design/home.html", measures: [measure] }));
  const next = duplicateFrames(doc, ["p"], () => "copy").doc;
  assert.deepEqual(byId(next, "p")?.measures, [measure], "the original keeps them");
  assert.equal(byId(next, "copy")?.measures, undefined);
});

// ── 5b (S235): the styles frame ──

const stylesAt = (id: string, overrides: Partial<DesignFrame> = {}): DesignFrame => ({
  id,
  kind: "styles",
  title: "Web",
  appRoot: "apps/web",
  x: 0,
  y: 0,
  w: 960,
  h: 720,
  pageId: "page-1",
  createdBy: "person",
  ...overrides,
});

test("5b: a resize below 480 × 360 stops at it, per axis", () => {
  const doc = canvas(stylesAt("s"));
  const resized = applyNodeChanges(doc, [
    {
      type: "dimensions",
      id: "s",
      dimensions: { width: 100, height: 900 },
      resizing: true,
      setAttributes: true,
    },
  ]);
  assert.deepEqual([byId(resized, "s")!.w, byId(resized, "s")!.h], [480, 900]);
  const short = applyNodeChanges(doc, [
    {
      type: "dimensions",
      id: "s",
      dimensions: { width: 700, height: 50 },
      resizing: true,
      setAttributes: true,
    },
  ]);
  assert.deepEqual([byId(short, "s")!.w, byId(short, "s")!.h], [700, 360]);
});

test("5b: ⌘D of a lone styles frame copies nothing and reports it as existing", () => {
  const doc = canvas(stylesAt("s"));
  const copied = duplicateFrames(doc, ["s"], newId);
  assert.equal(copied.doc, doc);
  assert.deepEqual(copied.existing, ["s"]);
});

test("5b: ⌘D of a styles frame and a note copies the note only", () => {
  counter = 0;
  const doc = canvas(stylesAt("s"), frame("n", { x: 2000 }));
  const copied = duplicateFrames(doc, ["s", "n"], newId);
  assert.deepEqual(copied.existing, ["s"]);
  assert.deepEqual(
    copied.doc.frames.map((entry) => [entry.id, entry.kind]),
    [
      ["s", "styles"],
      ["n", "note"],
      ["new-1", "note"],
    ],
  );
});

test("5b: ⌘D of a group holding a styles frame copies the group and its other members", () => {
  counter = 0;
  const doc = canvas(
    frame("g", { kind: "group", w: 3000, h: 1000 }),
    stylesAt("s", { groupId: "g" }),
    frame("n", { groupId: "g", x: 1200 }),
  );
  const copied = duplicateFrames(doc, ["g"], newId);
  assert.deepEqual(copied.existing, ["s"]);
  const group = copied.doc.frames.find((entry) => entry.kind === "group" && entry.id !== "g")!;
  assert.deepEqual(
    copied.doc.frames.filter((entry) => entry.groupId === group.id).map((entry) => entry.kind),
    ["note"],
  );
  assert.equal(copied.doc.frames.filter((entry) => entry.kind === "styles").length, 1);
});

test("6a: edge resize on a component card clamps viewport to 120×80 min while keeping scale", () => {
  const card: DesignFrame = {
    id: "c1",
    kind: "component",
    title: "Primary",
    x: 100,
    y: 100,
    w: 200,
    h: 176,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 280 },
    scale: 0.5,
    pageId: "page-1",
    createdBy: "person",
  };
  const doc = canvas(card);
  const resized = applyNodeChanges(
    doc,
    [
      {
        type: "dimensions",
        id: "c1",
        dimensions: { width: 20, height: 176 },
        resizing: true,
        setAttributes: true,
      },
    ],
    new Map([["c1", "right"]]),
  );
  const after = byId(resized, "c1")!;
  assert.equal(after.viewport?.width, 120);
  assert.equal(after.scale, 0.5);
});

test("nodesFromCanvas preserves object identity for untouched nodes and updates attached connectors", () => {
  const f1 = frame("f1", { x: 100, y: 100, w: 120, h: 80 });
  const f2 = frame("f2", { x: 300, y: 100, w: 120, h: 80 });
  const connAttached = frame("c1", {
    kind: "connector",
    x: 220,
    y: 140,
    w: 80,
    h: 1,
    ends: [
      { x: 220, y: 140, frameId: "f1" },
      { x: 300, y: 140, frameId: "f2" },
    ],
  });
  const doc1 = canvas(f1, f2, connAttached);
  const nodes1 = nodesFromCanvas(doc1, "page-1", new Set());

  // Changing selection preserves exact object identity for untouched nodes.
  const nodesSelectedF1 = nodesFromCanvas(doc1, "page-1", new Set(["f1"]));
  assert.notEqual(nodesSelectedF1[0], nodes1[0]);
  assert.equal(nodesSelectedF1[1], nodes1[1]);
  assert.equal(nodesSelectedF1[2], nodes1[2]);

  // Moving f1 creates a new node for f1 and attached connector c1, but keeps f2 identical.
  const f1Moved = { ...f1, x: 150 };
  const doc2 = canvas(f1Moved, f2, connAttached);
  const nodesAfterMove = nodesFromCanvas(doc2, "page-1", new Set());
  assert.notEqual(nodesAfterMove[0], nodes1[0]);
  assert.equal(nodesAfterMove[1], nodes1[1]);
  assert.notEqual(nodesAfterMove[2], nodes1[2]);
});
