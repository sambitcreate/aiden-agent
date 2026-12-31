// Kept measurements (4c, S195–S199): keeping, removing, finding them again
// after a reload, and what `canvas_read` lists.
import assert from "node:assert/strict";
import { test } from "node:test";
import type { DesignLocateResult, DesignPageElement } from "./comments";
import {
  applyMeasureLocate,
  DESIGN_MEASURE_LIMITS,
  keepMeasure,
  measureLabel,
  measureLocateItems,
  measuresOnPage,
  removeMeasure,
  unfoundMeasureEnds,
  type DesignMeasure,
} from "./measures";
import { emptyDesignCanvas, type DesignCanvas, type DesignFrame } from "./schema";

const app = (id: string, extra: Partial<DesignFrame> = {}): DesignFrame => ({
  id,
  kind: "app",
  title: id,
  x: 0,
  y: 0,
  w: 320,
  h: 200,
  appRoot: ".",
  route: "/pricing",
  viewport: { width: 1280, height: 800 },
  scale: 0.25,
  pageId: "page-1",
  createdBy: "person",
  ...extra,
});

const canvas = (...frames: DesignFrame[]): DesignCanvas => ({
  ...emptyDesignCanvas(),
  revision: 1,
  frames,
});

const title = {
  selector: "main > h1",
  tag: "h1",
  text: "Pricing",
  rect: { x: 100, y: 100, w: 400, h: 40 },
};
const card = {
  selector: "main > section:nth-of-type(1)",
  tag: "section",
  text: "Pro",
  rect: { x: 100, y: 164, w: 400, h: 300 },
};

const input = (from = title, to = card) => ({
  from,
  to,
  relation: "apart" as const,
  gaps: { kind: "apart" as const, horizontal: null, vertical: 24 },
});

const measure = (id: string, extra: Partial<DesignMeasure> = {}): DesignMeasure => ({
  id,
  ...input(),
  state: "ok",
  createdAt: "2026-11-29T00:00:00.000Z",
  ...extra,
});

const found = (
  end: { selector: string; tag: string; text: string },
  rect: { x: number; y: number; w: number; h: number },
  selectorMatch = true,
) =>
  ({
    selector: end.selector,
    tag: end.tag,
    text: end.text,
    rect,
    selectorMatch,
  }) satisfies DesignPageElement & { selectorMatch: boolean };

test("keepMeasure adds one, answers already for the same ends and relation, and full at 20 on a frame and 100 on a page", () => {
  const first = keepMeasure(canvas(app("a")), "a", input(), "m1", "2026-11-29T00:00:00.000Z");
  assert.equal(first.result, "kept");
  assert.deepEqual(first.doc.frames[0]!.measures, [measure("m1")]);

  const again = keepMeasure(first.doc, "a", input(), "m2", "2026-11-29T00:00:01.000Z");
  assert.equal(again.result, "already");
  assert.equal(again.doc, first.doc);
  assert.equal(
    keepMeasure(
      first.doc,
      "a",
      {
        ...input(),
        relation: "inside",
        gaps: { kind: "inside", top: 1, right: 1, bottom: 1, left: 1 },
      },
      "m3",
      "t",
    ).result,
    "kept",
  );

  const twenty = Array.from({ length: DESIGN_MEASURE_LIMITS.perFrame }, (_, index) =>
    measure(`m${index}`, { from: { ...title, selector: `p:nth-of-type(${index + 1})` } }),
  );
  assert.equal(
    keepMeasure(canvas(app("a", { measures: twenty })), "a", input(), "new", "t").result,
    "full-frame",
  );

  const pageFull = canvas(
    ...Array.from({ length: 5 }, (_, frame) =>
      app(`f${frame}`, {
        measures: twenty.map((entry) => ({ ...entry, id: `${frame}-${entry.id}` })),
      }),
    ),
    app("last"),
  );
  assert.equal(keepMeasure(pageFull, "last", input(), "new", "t").result, "full-page");
  const otherPage = {
    ...pageFull,
    pages: [...pageFull.pages, { id: "page-2", name: "Page 2" }],
    frames: [...pageFull.frames.slice(0, 5), app("last", { pageId: "page-2" })],
  };
  assert.equal(
    keepMeasure(otherPage, "last", input(), "new", "t").result,
    "kept",
    "the other page has room",
  );
});

test("an end whose tag changed is another end: keeping it again after the old one went stale is kept, not already (S301)", () => {
  // An id selector survives a tag change; finding again needs the tag too (S205), so the old one is stale.
  const heading = { selector: "#hero", tag: "h1", text: "Pricing", rect: title.rect };
  const kept = keepMeasure(canvas(app("a")), "a", input(heading), "m1", "t");
  assert.equal(kept.result, "kept");
  const stale = applyMeasureLocate(kept.doc.frames[0]!, {
    "m1:from": { candidates: [found({ ...heading, tag: "h2" }, heading.rect)] },
    "m1:to": { candidates: [found(card, card.rect)] },
  });
  assert.equal(stale?.[0]?.state, "stale", "the h2 isn't the kept h1");
  const withStale = { ...kept.doc, frames: [{ ...kept.doc.frames[0]!, measures: stale! }] };
  const again = keepMeasure(withStale, "a", input({ ...heading, tag: "h2" }), "m2", "t");
  assert.equal(again.result, "kept");
  assert.deepEqual(
    again.doc.frames[0]!.measures!.map((entry) => [entry.id, entry.from.tag, entry.state]),
    [
      ["m1", "h1", "stale"],
      ["m2", "h2", "ok"],
    ],
  );
  assert.equal(
    keepMeasure(again.doc, "a", input({ ...heading, tag: "h2" }), "m3", "t").result,
    "already",
    "the same ends and tags are still already kept",
  );
});

test("only app and file frames keep measurements", () => {
  const note: DesignFrame = {
    id: "n",
    kind: "note",
    title: "n",
    x: 0,
    y: 0,
    w: 10,
    h: 10,
    pageId: "page-1",
    createdBy: "person",
  };
  const kept = keepMeasure(canvas(note), "n", input(), "m1", "t");
  assert.notEqual(kept.result, "kept");
  assert.equal(kept.doc.frames[0]!.measures, undefined);
});

test("removeMeasure takes out only that one", () => {
  const doc = canvas(
    app("a", { measures: [measure("m1"), measure("m2", { relation: "inside" })] }),
    app("b", { measures: [measure("m1")] }),
  );
  const next = removeMeasure(doc, "a", "m1");
  assert.deepEqual(
    next.frames[0]!.measures?.map((entry) => entry.id),
    ["m2"],
  );
  assert.deepEqual(
    next.frames[1]!.measures?.map((entry) => entry.id),
    ["m1"],
  );
  assert.equal(
    removeMeasure(next, "a", "m2").frames[0]!.measures,
    undefined,
    "the last one takes the field with it",
  );
  assert.equal(removeMeasure(doc, "a", "nope"), doc);
});

test("applyMeasureLocate with both ends found by selector and tag updates rects and recomputes the gaps", () => {
  const frame = app("a", { measures: [measure("m1")] });
  assert.deepEqual(measureLocateItems(frame), [
    { commentId: "m1:from", selector: title.selector, text: title.text, tag: "h1" },
    { commentId: "m1:to", selector: card.selector, text: card.text, tag: "section" },
  ]);
  // The title moved down 10 px and the card 40 px: 40 + 300 → the gap is 30 + 24 = 54.
  const results: Record<string, DesignLocateResult> = {
    "m1:from": { candidates: [found(title, { x: 100, y: 110, w: 400, h: 40 })] },
    "m1:to": { candidates: [found(card, { x: 120, y: 204, w: 380, h: 300 })] },
  };
  const next = applyMeasureLocate(frame, results);
  assert.ok(next);
  assert.deepEqual(next[0]!.from.rect, { x: 100, y: 110, w: 400, h: 40 });
  assert.deepEqual(next[0]!.to.rect, { x: 120, y: 204, w: 380, h: 300 });
  assert.deepEqual(next[0]!.gaps, { kind: "apart", horizontal: null, vertical: 54 });
  assert.equal(next[0]!.state, "ok");
});

test("a fuzzy or missing end marks it stale and keeps the last rects and gaps", () => {
  const frame = app("a", {
    measures: [
      measure("m1"),
      measure("m2", { relation: "apart", from: { ...title, selector: "h2" } }),
    ],
  });
  const fuzzy = { ...found(card, { x: 0, y: 0, w: 10, h: 10 }, false), selector: "div > section" };
  const next = applyMeasureLocate(frame, {
    "m1:from": { candidates: [found(title, { x: 1, y: 1, w: 1, h: 1 })] },
    "m1:to": { candidates: [fuzzy] },
    "m2:to": { candidates: [found(card, card.rect)] },
  });
  assert.ok(next);
  for (const entry of next) {
    assert.equal(entry.state, "stale");
    assert.deepEqual(entry.from.rect, entry.id === "m1" ? title.rect : title.rect);
    assert.deepEqual(entry.gaps, { kind: "apart", horizontal: null, vertical: 24 });
  }
  assert.equal(
    unfoundMeasureEnds(frame, { "m1:from": { candidates: [found(title, title.rect)] } }),
    3,
  );
});

test("with keepUnfound, a measurement with an end not found yet is left as it was", () => {
  const frame = app("a", { measures: [measure("m1")] });
  assert.equal(
    applyMeasureLocate(
      frame,
      { "m1:from": { candidates: [found(title, title.rect)] } },
      { keepUnfound: true },
    ),
    null,
  );
});

test("a byId match from the page, with no matching selector candidate, still marks it stale", () => {
  const frame = app("a", { measures: [measure("m1")] });
  const planted = { ...found(title, { x: 0, y: 0, w: 1, h: 1 }), selectorMatch: undefined };
  const next = applyMeasureLocate(frame, {
    "m1:from": { byId: planted, candidates: [] },
    "m1:to": { byId: { ...card, rect: card.rect }, candidates: [] },
  });
  assert.equal(next?.[0]?.state, "stale");
  assert.deepEqual(next?.[0]?.from.rect, title.rect);
});

test("a stale one found again is ok", () => {
  const frame = app("a", { measures: [measure("m1", { state: "stale" })] });
  const next = applyMeasureLocate(frame, {
    "m1:from": { candidates: [found(title, title.rect)] },
    "m1:to": { candidates: [found(card, card.rect)] },
  });
  assert.equal(next?.[0]?.state, "ok");
});

test("nothing changed returns null", () => {
  const frame = app("a", { measures: [measure("m1")] });
  assert.equal(
    applyMeasureLocate(frame, {
      "m1:from": { candidates: [found(title, title.rect)] },
      "m1:to": { candidates: [found(card, card.rect)] },
    }),
    null,
  );
  const stale = app("a", { measures: [measure("m1", { state: "stale" })] });
  assert.equal(applyMeasureLocate(stale, {}), null, "already stale");
  assert.equal(applyMeasureLocate(app("b"), {}), null, "no measurements");
});

test("measuresOnPage lists the page's measures as JSON-safe values, at most 100, with stale: true only when stale", () => {
  const twenty = (frame: string) =>
    Array.from({ length: 20 }, (_, index) =>
      measure(`${frame}-${index}`, { state: index === 0 ? "stale" : "ok" }),
    );
  const doc = canvas(
    ...Array.from({ length: 6 }, (_, frame) => app(`f${frame}`, { measures: twenty(`f${frame}`) })),
    app("elsewhere", { pageId: "page-2", measures: [measure("x")] }),
  );
  const listed = measuresOnPage(doc, "page-1");
  assert.equal(listed.length, 100);
  assert.deepEqual(JSON.parse(JSON.stringify(listed)), listed);
  assert.deepEqual(listed[0], {
    id: "f0-0",
    frameId: "f0",
    from: { selector: title.selector, tag: "h1", text: "Pricing" },
    to: { selector: card.selector, tag: "section", text: "Pro" },
    relation: "apart",
    gaps: { horizontal: null, vertical: 24 },
    stale: true,
  });
  assert.equal("stale" in listed[1]!, false);
  assert.equal(
    listed.some((entry) => entry.frameId === "elsewhere"),
    false,
  );
});

test("measureLabel says the distances and both ends", () => {
  assert.equal(
    measureLabel(measure("m1")),
    'Measurement: 24 px apart vertically, from h1 "Pricing" to section "Pro"',
  );
  assert.equal(
    measureLabel(
      measure("m2", {
        relation: "inside",
        gaps: { kind: "inside", top: 16, right: 8, bottom: -4, left: 8 },
        state: "stale",
      }),
    ),
    'Measurement: inside, 16 px top, 8 px right, −4 px bottom, 8 px left, from h1 "Pricing" to section "Pro", not found',
  );
  assert.equal(
    measureLabel(measure("m3", { gaps: { kind: "apart", horizontal: 12, vertical: 24 } })),
    'Measurement: 24 px apart vertically and 12 px horizontally, from h1 "Pricing" to section "Pro"',
  );
});
