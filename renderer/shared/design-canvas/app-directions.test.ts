// Directions of a live app page (design mode v2 Phase 5c, S245 and S335):
// which frames are directions, the set's directions, and what Adopt takes off
// the canvas, on hand-built documents.

import assert from "node:assert/strict";
import test from "node:test";
import {
  adoptCanvasChange,
  adoptLockedFrames,
  directionOf,
  directionPathOf,
  setDirections,
} from "./app-directions.js";
import { addComment } from "./comments.js";
import {
  DESIGN_FIRST_PAGE_ID,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "./schema.js";

const PAGE = DESIGN_FIRST_PAGE_ID;
const OTHER = "page-2";

function app(id: string, route: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "app",
    title: route,
    pageId: PAGE,
    x: 0,
    y: 0,
    w: 320,
    h: 236,
    createdBy: "aiden",
    appRoot: ".",
    route,
    viewport: { width: 1280, height: 800 },
    scale: 0.25,
    ...extra,
  };
}

function group(id: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "group",
    title: id,
    pageId: PAGE,
    x: -100,
    y: -100,
    w: 3000,
    h: 800,
    createdBy: "person",
    ...extra,
  };
}

function arrow(id: string, from: string, to: string, pageId = PAGE): DesignFrame {
  return {
    id,
    kind: "connector",
    title: "Arrow",
    pageId,
    x: 0,
    y: 0,
    w: 1,
    h: 1,
    ends: [
      { x: 0, y: 0, frameId: from },
      { x: 0, y: 0, frameId: to },
    ],
    createdBy: "person",
  };
}

function canvas(...frames: DesignFrame[]): DesignCanvas {
  const base = emptyDesignCanvas();
  return { ...base, revision: 1, pages: [...base.pages, { id: OTHER, name: "Two" }], frames };
}

/** A comment on `frameId`, on that frame's page. */
function comment(doc: DesignCanvas, id: string, frameId: string, note: string): DesignCanvas {
  const pageId = doc.frames.find((frame) => frame.id === frameId)!.pageId;
  const next = addComment(doc, {
    id,
    place: { frameId, x: 5, y: 5 },
    note,
    createdAt: "2026-11-29T00:00:00.000Z",
    pageId,
    chatId: "chat-1",
  });
  assert.ok(next, `comment ${id} was added`);
  return next;
}

const ids = (doc: DesignCanvas) => doc.frames.map((frame) => frame.id);
const frameOf = (doc: DesignCanvas, id: string) => doc.frames.find((frame) => frame.id === id);

test("a /pricing-v2 frame with variantOf naming /pricing on the same page is direction 2 of it", () => {
  const doc = canvas(app("o", "/pricing"), app("d", "/pricing-v2", { variantOf: "o" }));
  const found = directionOf(doc, "d");
  assert.ok(found);
  assert.equal(found.original.id, "o");
  assert.equal(found.direction.id, "d");
  assert.equal(found.n, 2);
  assert.equal(found.base, "/pricing");
  assert.equal(directionOf(doc, "o"), null, "the original isn't its own direction");
});

test("a /pricing-v2 frame without variantOf, or whose variantOf is on another page, isn't a direction", () => {
  assert.equal(directionOf(canvas(app("o", "/pricing"), app("d", "/pricing-v2")), "d"), null);
  assert.equal(
    directionOf(
      canvas(app("o", "/pricing", { pageId: OTHER }), app("d", "/pricing-v2", { variantOf: "o" })),
      "d",
    ),
    null,
  );
  assert.equal(directionOf(canvas(app("d", "/pricing-v2", { variantOf: "gone" })), "d"), null);
  assert.equal(directionOf(canvas(app("o", "/pricing")), "missing"), null);
});

test("an original whose own path is /pricing-v2 has no directions; /pricing-v3 under it isn't one", () => {
  const doc = canvas(
    app("o", "/pricing-v2"),
    app("d", "/pricing-v3", { variantOf: "o" }),
    app("dd", "/pricing-v2-v2", { variantOf: "o" }),
  );
  assert.equal(directionOf(doc, "d"), null);
  assert.equal(directionOf(doc, "dd"), null);
  assert.deepEqual(setDirections(doc, frameOf(doc, "o")!).paths, []);
});

test("/ with /index-v2 is direction 2 of /; /index-v10 and /pricing-v1 aren't directions", () => {
  const doc = canvas(
    app("home", "/"),
    app("i2", "/index-v2", { variantOf: "home" }),
    app("i10", "/index-v10", { variantOf: "home" }),
    app("p", "/pricing"),
    app("p1", "/pricing-v1", { variantOf: "p" }),
  );
  assert.equal(directionOf(doc, "i2")?.n, 2);
  assert.equal(directionOf(doc, "i2")?.original.id, "home");
  assert.equal(directionOf(doc, "i10"), null);
  assert.equal(directionOf(doc, "p1"), null);
  assert.equal(directionPathOf("/", 3), "/index-v3");
  assert.equal(directionPathOf("/pricing", 4), "/pricing-v4");
  assert.equal(directionPathOf("/docs/intro", 2), "/docs/intro-v2");
});

test("a /pricing-v2?plan=pro#top route is direction 2; the label v7 doesn't change n", () => {
  const doc = canvas(
    app("o", "/pricing/"),
    app("d", "/pricing-v2?plan=pro#top", { variantOf: "o", label: "v7" }),
  );
  assert.equal(directionOf(doc, "d")?.n, 2);
});

test("a view of /pricing at phone width in the set is a view, not a direction", () => {
  const doc = canvas(
    app("o", "/pricing"),
    app("phone", "/pricing", { variantOf: "o", viewport: { width: 390, height: 844 } }),
    app("d", "/pricing-v2", { variantOf: "o" }),
  );
  assert.equal(directionOf(doc, "phone"), null);
  const set = setDirections(doc, frameOf(doc, "o")!);
  assert.deepEqual(set.views, ["phone"]);
  assert.deepEqual(set.frameIds, ["d"]);
});

test("setDirections lists v2 and v4 once each, sorted by n, with every frame of those routes for that app root on every page, and the original's views", () => {
  const doc = canvas(
    app("o", "/pricing"),
    app("v4", "/pricing-v4", { variantOf: "o" }),
    app("v2", "/pricing-v2", { variantOf: "o" }),
    app("v2-phone", "/pricing-v2", { variantOf: "o", viewport: { width: 390, height: 844 } }),
    app("view", "/pricing", { variantOf: "o", viewport: { width: 768, height: 1024 } }),
    // Not in the set: placed by hand without variantOf, and on another page; Adopt still takes them off.
    app("v2-loose", "/pricing-v2"),
    app("v4-elsewhere", "/pricing-v4", { pageId: OTHER }),
    // A path that isn't in the set never counts.
    app("v3-loose", "/pricing-v3"),
  );
  const set = setDirections(doc, frameOf(doc, "o")!);
  assert.deepEqual(set.paths, ["/pricing-v2", "/pricing-v4"]);
  assert.deepEqual(
    new Set(set.frameIds),
    new Set(["v4", "v2", "v2-phone", "v2-loose", "v4-elsewhere"]),
  );
  assert.deepEqual(set.views, ["view"]);
});

test("another app root's /pricing-v2 on the same page isn't in the set", () => {
  const doc = canvas(
    app("o", "/pricing"),
    app("d", "/pricing-v2", { variantOf: "o" }),
    app("admin-d", "/pricing-v2", { variantOf: "o", appRoot: "apps/admin" }),
    app("admin-loose", "/pricing-v2", { appRoot: "apps/admin" }),
  );
  assert.equal(directionOf(doc, "admin-d"), null);
  const set = setDirections(doc, frameOf(doc, "o")!);
  assert.deepEqual(set.paths, ["/pricing-v2"]);
  assert.deepEqual(set.frameIds, ["d"]);
});

const ADOPT = {
  originalId: "o",
  appRoot: ".",
  directionPaths: ["/pricing-v2", "/pricing-v3"],
} as const;

test("adoptCanvasChange takes off every /pricing-v2 and /pricing-v3 frame of that app root on every page, keeps the original and its views with their ids", () => {
  const doc = canvas(
    app("o", "/pricing"),
    app("view", "/pricing", { variantOf: "o", x: 400 }),
    app("v2", "/pricing-v2", { variantOf: "o", x: 800 }),
    app("v3", "/pricing-v3", { variantOf: "o", x: 1200 }),
    app("v2-other", "/pricing-v2?x=1", { pageId: OTHER }),
    app("admin-v2", "/pricing-v2", { appRoot: "apps/admin" }),
    app("home", "/"),
  );
  const result = adoptCanvasChange(doc, ADOPT);
  assert.deepEqual(new Set(result.removed), new Set(["v2", "v3", "v2-other"]));
  assert.deepEqual(result.groups, []);
  assert.deepEqual(ids(result.doc), ["o", "view", "admin-v2", "home"]);
  for (const id of ["o", "view", "home"])
    assert.deepEqual(frameOf(result.doc, id), frameOf(doc, id), id);
});

test("adoptCanvasChange drops comments on the removed frames and connectors to them", () => {
  let doc = canvas(
    app("o", "/pricing"),
    app("v2", "/pricing-v2", { variantOf: "o", x: 800 }),
    arrow("a", "o", "v2"),
  );
  doc = comment(doc, "c-1", "v2", "on the direction");
  doc = comment(doc, "c-2", "o", "on the original");
  const result = adoptCanvasChange(doc, ADOPT);
  assert.deepEqual(
    result.doc.comments.map((comment) => comment.id),
    ["c-2"],
  );
  const ends = frameOf(result.doc, "a")!.ends!;
  assert.equal(ends[0].frameId, "o", "the end on the original stays");
  assert.equal(ends[1].frameId, undefined, "the end on the removed frame is a free end");
});

test("adoptCanvasChange shrinks the set's person-made group to the original and a view; dissolves a group left with only the original, keeping its place", () => {
  const doc = canvas(
    group("set", { w: 4000 }),
    app("o", "/pricing", { groupId: "set" }),
    app("view", "/pricing", { variantOf: "o", groupId: "set", x: 400 }),
    app("v2", "/pricing-v2", { variantOf: "o", groupId: "set", x: 800 }),
    app("v3", "/pricing-v3", { variantOf: "o", groupId: "set", x: 1200 }),
  );
  const shrunk = adoptCanvasChange(doc, ADOPT);
  const fitted = frameOf(shrunk.doc, "set")!;
  assert.deepEqual(shrunk.groups, []);
  // Fitted to the original (x 0) and the view (x 400, w 320), 32 in from each side: the person's 4000 is gone.
  assert.equal(fitted.x, -32);
  assert.equal(fitted.w, 400 + 320 + 64);

  const alone = canvas(
    group("set"),
    app("o", "/pricing", { groupId: "set", x: 50, y: 60 }),
    app("v2", "/pricing-v2", { variantOf: "o", groupId: "set", x: 800 }),
  );
  const dissolved = adoptCanvasChange(alone, ADOPT);
  assert.deepEqual(dissolved.groups, ["set"]);
  assert.deepEqual(dissolved.removed, ["v2"]);
  assert.equal(frameOf(dissolved.doc, "set"), undefined);
  const original = frameOf(dissolved.doc, "o")!;
  assert.equal(original.groupId, undefined);
  assert.deepEqual({ x: original.x, y: original.y }, { x: 50, y: 60 });
});

test("adoptCanvasChange leaves a person's group on another page that lost a member at its size, not dissolved, while it holds two", () => {
  const doc = canvas(
    app("o", "/pricing"),
    app("v2", "/pricing-v2", { variantOf: "o", x: 800 }),
    group("there", { pageId: OTHER, x: 0, y: 0, w: 2500, h: 900 }),
    app("there-v2", "/pricing-v2", { pageId: OTHER, groupId: "there", x: 1800, y: 100 }),
    app("there-a", "/a", { pageId: OTHER, groupId: "there", x: 40, y: 100 }),
    app("there-b", "/b", { pageId: OTHER, groupId: "there", x: 400, y: 100 }),
  );
  const result = adoptCanvasChange(doc, ADOPT);
  assert.deepEqual(new Set(result.removed), new Set(["v2", "there-v2"]));
  assert.deepEqual(result.groups, []);
  const kept = frameOf(result.doc, "there")!;
  assert.deepEqual({ x: kept.x, y: kept.y, w: kept.w, h: kept.h }, { x: 0, y: 0, w: 2500, h: 900 });
  assert.equal(frameOf(result.doc, "there-a")!.groupId, "there");
});

test("adoptCanvasChange dissolves a group left empty, and drops comments and connectors on the dissolved group", () => {
  let doc = canvas(
    app("o", "/pricing"),
    group("only", { pageId: OTHER }),
    app("v2", "/pricing-v2", { pageId: OTHER, groupId: "only", x: 100, y: 100 }),
    app("note-target", "/elsewhere", { pageId: OTHER, x: 5000, y: 5000 }),
    arrow("a", "only", "note-target", OTHER),
  );
  doc = comment(doc, "c-1", "only", "on the group");
  const result = adoptCanvasChange(doc, ADOPT);
  assert.deepEqual(result.removed, ["v2"]);
  assert.deepEqual(result.groups, ["only"]);
  assert.equal(frameOf(result.doc, "only"), undefined);
  assert.deepEqual(result.doc.comments, []);
  const ends = frameOf(result.doc, "a")!.ends!;
  assert.equal(ends[0].frameId, undefined, "the end on the dissolved group is free");
  assert.equal(ends[1].frameId, "note-target");
});

test("adoptCanvasChange never dissolves or refits an artboard holding a direction frame", () => {
  const board: DesignFrame = {
    id: "board",
    kind: "frame",
    title: "Board",
    pageId: PAGE,
    x: -50,
    y: -50,
    w: 5000,
    h: 2000,
    createdBy: "person",
  };
  const doc = canvas(
    board,
    app("o", "/pricing", { groupId: "board" }),
    app("v2", "/pricing-v2", { variantOf: "o", groupId: "board", x: 800 }),
  );
  const result = adoptCanvasChange(doc, ADOPT);
  assert.deepEqual(result.groups, []);
  assert.deepEqual(frameOf(result.doc, "board"), board);
  assert.equal(frameOf(result.doc, "o")!.groupId, "board");
});

test("adoptLockedFrames names a locked direction frame on another page, a locked original, and a locked group that would be refitted", () => {
  const open = canvas(
    group("set"),
    app("o", "/pricing", { groupId: "set" }),
    app("view", "/pricing", { variantOf: "o", groupId: "set", x: 400 }),
    app("v2", "/pricing-v2", { variantOf: "o", groupId: "set", x: 800 }),
    app("v2-other", "/pricing-v2", { pageId: OTHER }),
  );
  assert.deepEqual(adoptLockedFrames(open, ADOPT), []);
  const lock = (doc: DesignCanvas, id: string): DesignCanvas => ({
    ...doc,
    frames: doc.frames.map((frame) => (frame.id === id ? { ...frame, locked: true } : frame)),
  });
  assert.deepEqual(adoptLockedFrames(lock(open, "v2-other"), ADOPT), ["v2-other"]);
  assert.deepEqual(adoptLockedFrames(lock(open, "o"), ADOPT), ["o"]);
  assert.deepEqual(adoptLockedFrames(lock(open, "set"), ADOPT), ["set"]);
  // A locked view changes nothing Adopt does, so it doesn't count.
  assert.deepEqual(adoptLockedFrames(lock(open, "view"), ADOPT), []);
  // A locked group stays as it is through the change itself; the mutator refuses before.
  const kept = adoptCanvasChange(lock(open, "set"), ADOPT);
  assert.deepEqual(frameOf(kept.doc, "set"), { ...frameOf(open, "set")!, locked: true });
});
