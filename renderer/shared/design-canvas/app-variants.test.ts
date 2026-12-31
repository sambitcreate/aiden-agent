// Variant sets of live app frames (design mode v2 Phase 3c, S93): where a
// variant goes, which set it joins, and what refuses it.

import assert from "node:assert/strict";
import test from "node:test";
import {
  joinAppVariant,
  placeAppVariant,
  variantRootOf,
  type AppVariantInput,
} from "./app-variants.js";
import { DESIGN_FRAME_GAP } from "./placement.js";
import {
  DESIGN_CANVAS_LIMITS,
  DESIGN_FIRST_PAGE_ID,
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "./schema.js";

const PAGE = DESIGN_FIRST_PAGE_ID;

function appFrame(id: string, extra: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "app",
    title: "/pricing",
    pageId: PAGE,
    x: 100,
    y: 200,
    w: 320,
    h: 236,
    createdBy: "aiden",
    appRoot: ".",
    route: "/pricing",
    viewport: { width: 1280, height: 800 },
    scale: 0.25,
    ...extra,
  };
}

function canvas(...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), revision: 1, frames };
}

function input(id: string, extra: Partial<AppVariantInput> = {}): AppVariantInput {
  return {
    id,
    groupId: `group-of-${id}`,
    title: "iPhone",
    route: "/pricing",
    viewport: { width: 390, height: 844 },
    scale: 0.25,
    label: "iPhone",
    createdBy: "person",
    ...extra,
  };
}

function placed(result: ReturnType<typeof placeAppVariant>): {
  doc: DesignCanvas;
  frameId: string;
} {
  assert.ok(!("error" in result), `expected a placement, got ${JSON.stringify(result)}`);
  return result;
}

test("a variant goes right of its set, in a new group titled with the route", () => {
  const original = appFrame("a");
  const { doc, frameId } = placed(placeAppVariant(canvas(original), original, input("v1")));
  const variant = doc.frames.find((frame) => frame.id === frameId)!;
  assert.equal(variant.x, original.x + original.w + DESIGN_FRAME_GAP);
  assert.equal(variant.y, original.y);
  assert.equal(variant.variantOf, "a");
  assert.equal(variant.createdBy, "person");
  assert.equal(variant.label, "iPhone");
  assert.deepEqual(variant.viewport, { width: 390, height: 844 });
  assert.deepEqual({ w: variant.w, h: variant.h }, { w: 98, h: 211 + 36 });
  const group = doc.frames.find((frame) => frame.id === "group-of-v1")!;
  assert.equal(group.kind, "group");
  assert.equal(group.title, "/pricing");
  assert.equal(doc.frames.find((frame) => frame.id === "a")!.groupId, group.id);
  assert.equal(variant.groupId, group.id);
  // The group holds both.
  for (const member of [original, variant]) {
    assert.ok(group.x <= member.x && member.x + member.w <= group.x + group.w);
    assert.ok(group.y <= member.y && member.y + member.h <= group.y + group.h);
  }
});

test("a second variant goes right of the first", () => {
  const original = appFrame("a");
  const first = placed(placeAppVariant(canvas(original), original, input("v1")));
  const root = first.doc.frames.find((frame) => frame.id === "a")!;
  const second = placed(placeAppVariant(first.doc, root, input("v2")));
  const v1 = second.doc.frames.find((frame) => frame.id === "v1")!;
  const v2 = second.doc.frames.find((frame) => frame.id === "v2")!;
  assert.equal(v2.x, v1.x + v1.w + DESIGN_FRAME_GAP);
  assert.equal(v2.groupId, v1.groupId, "it joins the set's group rather than making another");
  assert.equal(second.doc.frames.filter((frame) => frame.kind === "group").length, 1);
});

test("a variant of a variant joins the root's set", () => {
  const original = appFrame("a");
  const first = placed(placeAppVariant(canvas(original), original, input("v1")));
  const v1 = first.doc.frames.find((frame) => frame.id === "v1")!;
  const root = variantRootOf(first.doc, v1);
  assert.equal(root.id, "a");
  const second = placed(placeAppVariant(first.doc, root, input("v2")));
  assert.equal(second.doc.frames.find((frame) => frame.id === "v2")!.variantOf, "a");
});

test("a variant whose original is gone is its own root", () => {
  const orphan = appFrame("v1", { variantOf: "gone" });
  assert.equal(variantRootOf(canvas(orphan), orphan).id, "v1");
  // A variantOf naming a frame that isn't an app frame doesn't count either.
  const note: DesignFrame = {
    id: "n",
    kind: "note",
    title: "Note",
    pageId: PAGE,
    x: 0,
    y: 0,
    w: 240,
    h: 160,
    createdBy: "person",
  };
  const pointing = appFrame("v2", { variantOf: "n" });
  assert.equal(variantRootOf(canvas(note, pointing), pointing).id, "v2");
});

test("a locked original, a locked group and a full page are refused", () => {
  const locked = appFrame("a", { locked: true });
  const lockedDoc = canvas(locked);
  assert.deepEqual(placeAppVariant(lockedDoc, locked, input("v1")), { error: "locked" });

  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "G",
    pageId: PAGE,
    x: 0,
    y: 0,
    w: 1000,
    h: 600,
    createdBy: "person",
    locked: true,
  };
  const grouped = appFrame("a", { groupId: "g" });
  assert.deepEqual(placeAppVariant(canvas(group, grouped), grouped, input("v1")), {
    error: "locked-group",
  });

  const original = appFrame("a");
  const filler = Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage - 1 }, (_, index) => ({
    ...appFrame(`f${index}`),
    x: index * 400,
    y: 2000,
  }));
  // One more frame fits on the page, but a variant and its new group need two.
  const full = canvas(original, ...filler);
  const before = structuredClone(full);
  assert.deepEqual(placeAppVariant(full, original, input("v1")), { error: "page-full" });
  assert.deepEqual(full, before, "the document is unchanged");
});

test("4c: a variant has no measures", () => {
  const measure = {
    id: "m1",
    from: { selector: "h1", tag: "h1", text: "", rect: { x: 0, y: 0, w: 10, h: 10 } },
    to: { selector: "main", tag: "main", text: "", rect: { x: 0, y: 0, w: 100, h: 100 } },
    relation: "inside" as const,
    gaps: { kind: "inside" as const, top: 0, right: 90, bottom: 90, left: 0 },
    state: "ok" as const,
    createdAt: "2026-11-29T00:00:00.000Z",
  };
  const original = appFrame("a", { measures: [measure] });
  const { doc, frameId } = placed(placeAppVariant(canvas(original), original, input("v1")));
  assert.equal(doc.frames.find((frame) => frame.id === frameId)?.measures, undefined);
});

// ── 5c (S332): an existing frame joins a set ──

const JOIN = { groupId: "set-group", createdBy: "aiden" } as const;

function joined(result: ReturnType<typeof joinAppVariant>): { doc: DesignCanvas; joined: boolean } {
  assert.ok(!("error" in result), `expected a join, got ${JSON.stringify(result)}`);
  return result;
}

const inside = (outer: DesignFrame, inner: DesignFrame) =>
  outer.x <= inner.x &&
  inner.x + inner.w <= outer.x + outer.w &&
  outer.y <= inner.y &&
  inner.y + inner.h <= outer.y + outer.h;

test("5c: joinAppVariant moves an outside /pricing-v2 frame right of the set into its group and sets variantOf", () => {
  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "/pricing",
    pageId: PAGE,
    x: 60,
    y: 140,
    w: 900,
    h: 400,
    createdBy: "person",
  };
  const original = appFrame("a", { groupId: "g" });
  const view = appFrame("phone", {
    groupId: "g",
    variantOf: "a",
    route: "/pricing",
    x: 484,
    w: 98,
    h: 247,
  });
  const outside = appFrame("d", { route: "/pricing-v2", x: 3000, y: 3000 });
  const { doc, joined: didJoin } = joined(
    joinAppVariant(canvas(group, original, view, outside), original, "d", JOIN),
  );
  assert.equal(didJoin, true);
  const moved = doc.frames.find((frame) => frame.id === "d")!;
  assert.equal(moved.variantOf, "a");
  assert.equal(moved.groupId, "g");
  assert.equal(moved.x, view.x + view.w + DESIGN_FRAME_GAP, "right of the set's rightmost frame");
  assert.equal(moved.y, original.y);
  assert.equal(doc.frames.filter((frame) => frame.kind === "group").length, 1, "no new group");
  assert.ok(inside(doc.frames.find((frame) => frame.id === "g")!, moved), "the group holds it");
});

test("5c (S370): joinAppVariant never moves a frame the person placed", () => {
  const original = appFrame("a");
  const theirs = appFrame("d", { route: "/pricing-v2", x: 3000, y: 3000, createdBy: "person" });
  const before = canvas(original, theirs);
  assert.deepEqual(joinAppVariant(before, original, "d", JOIN), { error: "person" });
  assert.deepEqual(
    before.frames.find((frame) => frame.id === "d"),
    theirs,
  );
});

test("5c: joinAppVariant makes a new group of the given id and createdBy around the original and the joined frame when there is none", () => {
  const original = appFrame("a");
  const outside = appFrame("d", { route: "/pricing-v2", x: -2000, y: 900 });
  const { doc } = joined(
    joinAppVariant(canvas(original, outside), original, "d", {
      groupId: "new-group",
      createdBy: "person",
    }),
  );
  const group = doc.frames.find((frame) => frame.id === "new-group")!;
  assert.equal(group.kind, "group");
  assert.equal(group.createdBy, "person");
  assert.equal(group.title, "/pricing");
  for (const id of ["a", "d"]) {
    const member = doc.frames.find((frame) => frame.id === id)!;
    assert.equal(member.groupId, "new-group", id);
    assert.ok(inside(group, member), `the group holds ${id}`);
  }
  assert.equal(
    doc.frames.find((frame) => frame.id === "d")!.x,
    original.x + original.w + DESIGN_FRAME_GAP,
  );
});

test("5c: joining the original to itself, or a frame already in the set, answers joined: false and changes nothing", () => {
  const original = appFrame("a");
  const member = appFrame("d", { route: "/pricing-v2", variantOf: "a", x: 5000, y: 5000 });
  const doc = canvas(original, member);
  const self = joined(joinAppVariant(doc, original, "a", JOIN));
  assert.equal(self.joined, false);
  assert.equal(self.doc, doc);
  const already = joined(joinAppVariant(doc, original, "d", JOIN));
  assert.equal(already.joined, false);
  assert.equal(already.doc, doc, "a member keeps its place");
  assert.deepEqual(joinAppVariant(doc, original, "missing", JOIN), { error: "not-found" });
});

test("5c: a frame leaving another unlocked group refits that group; leaving a locked group refuses locked-group", () => {
  const original = appFrame("a");
  const old: DesignFrame = {
    id: "old",
    kind: "group",
    title: "Old",
    pageId: PAGE,
    x: 2968,
    y: 2952,
    w: 800,
    h: 400,
    createdBy: "aiden",
  };
  const stays = appFrame("stay", { route: "/about", groupId: "old", x: 3000, y: 3000 });
  const leaving = appFrame("d", { route: "/pricing-v2", groupId: "old", x: 3400, y: 3000 });
  const { doc } = joined(
    joinAppVariant(canvas(original, old, stays, leaving), original, "d", JOIN),
  );
  const refit = doc.frames.find((frame) => frame.id === "old")!;
  // Aiden's group is fitted to the one member left: 32 in from its sides.
  assert.equal(refit.w, stays.w + 64);
  assert.ok(inside(refit, stays));
  assert.equal(doc.frames.find((frame) => frame.id === "d")!.groupId, "set-group");

  const lockedOld: DesignFrame = { ...old, locked: true };
  const before = canvas(original, lockedOld, stays, leaving);
  const snapshot = structuredClone(before);
  assert.deepEqual(joinAppVariant(before, original, "d", JOIN), { error: "locked-group" });
  assert.deepEqual(before, snapshot);
});

test("5c: a locked original or set group refuses, and the document is unchanged", () => {
  const outside = appFrame("d", { route: "/pricing-v2", x: 3000 });
  const locked = appFrame("a", { locked: true });
  const lockedDoc = canvas(locked, outside);
  const lockedBefore = structuredClone(lockedDoc);
  assert.deepEqual(joinAppVariant(lockedDoc, locked, "d", JOIN), { error: "locked" });
  assert.deepEqual(lockedDoc, lockedBefore);

  const group: DesignFrame = {
    id: "g",
    kind: "group",
    title: "G",
    pageId: PAGE,
    x: 0,
    y: 0,
    w: 1000,
    h: 600,
    createdBy: "person",
    locked: true,
  };
  const grouped = appFrame("a", { groupId: "g" });
  const groupDoc = canvas(group, grouped, outside);
  const groupBefore = structuredClone(groupDoc);
  assert.deepEqual(joinAppVariant(groupDoc, grouped, "d", JOIN), { error: "locked-group" });
  assert.deepEqual(groupDoc, groupBefore);
});

test("5c: on a page one frame below the cap with no set group, the join still fits (the frame already exists)", () => {
  const original = appFrame("a");
  const outside = appFrame("d", { route: "/pricing-v2", x: 3000 });
  const filler = Array.from({ length: DESIGN_CANVAS_LIMITS.framesPerPage - 3 }, (_, index) => ({
    ...appFrame(`f${index}`),
    x: index * 400,
    y: 2000,
  }));
  const doc = canvas(original, outside, ...filler);
  assert.equal(doc.frames.length, DESIGN_CANVAS_LIMITS.framesPerPage - 1);
  const { doc: next } = joined(joinAppVariant(doc, original, "d", JOIN));
  assert.equal(
    next.frames.length,
    DESIGN_CANVAS_LIMITS.framesPerPage,
    "only the new group was added",
  );
  // A full page has no room for the new group.
  const full = canvas(original, outside, ...filler, { ...appFrame("one-more"), x: 0, y: 4000 });
  assert.deepEqual(joinAppVariant(full, original, "d", JOIN), { error: "page-full" });
});
