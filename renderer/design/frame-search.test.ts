// Find a frame (⌘F): which frames the find field lists, in what order, and
// what each one matches by.

import assert from "node:assert/strict";
import test from "node:test";
import { FRAME_SEARCH_LIMIT, frameSearchItems, searchFrames } from "./frame-search";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";

function frame(id: string, overrides: Partial<DesignFrame> = {}): DesignFrame {
  return {
    id,
    kind: "note",
    title: id,
    x: 0,
    y: 0,
    w: 200,
    h: 120,
    pageId: "page-1",
    createdBy: "person",
    ...overrides,
  };
}

function canvas(
  frames: DesignFrame[],
  pages = [
    { id: "page-1", name: "Page 1" },
    { id: "page-2", name: "Checkout" },
  ],
): DesignCanvas {
  return { ...emptyDesignCanvas(), revision: 1, pages, frames };
}

test("lists frames of every page, the page on screen first, without connectors, strokes or hidden frames", () => {
  const doc = canvas([
    frame("first page, right", { x: 500 }),
    frame("first page, left", { x: 0 }),
    frame("on screen, lower", { pageId: "page-2", y: 400 }),
    frame("on screen, upper", { pageId: "page-2", y: 0 }),
    frame("arrow", {
      kind: "connector",
      ends: [
        { x: 0, y: 0 },
        { x: 10, y: 10 },
      ],
    }),
    frame("pencil", {
      kind: "stroke",
      points: [
        [0, 0],
        [1, 1],
      ],
    }),
    frame("tucked away", { hidden: true }),
  ]);
  const items = frameSearchItems(doc, "page-2");
  assert.deepEqual(
    items.map((item) => item.title),
    ["on screen, upper", "on screen, lower", "first page, left", "first page, right"],
  );
  assert.deepEqual(
    items.map((item) => item.pageName),
    ["Checkout", "Checkout", "Page 1", "Page 1"],
  );
});

test("an app frame matches by its route and label, a file frame by its path and its file name, a note by its words", () => {
  const doc = canvas([
    frame("app", {
      kind: "app",
      title: "Storefront",
      route: "/pricing",
      label: "Dark",
      appRoot: ".",
      viewport: { width: 1280, height: 800 },
      scale: 0.25,
    }),
    frame("page", { kind: "file", title: "Hero", path: "design/landing/hero.html" }),
    frame("sticky", { kind: "note", title: "Note", text: "Remember the **refund** policy" }),
  ]);
  const items = frameSearchItems(doc, "page-1");
  const found = (query: string) => searchFrames(items, query).map((match) => match.item.frameId);
  assert.deepEqual(found("pricing"), ["app"]);
  assert.deepEqual(found("dark"), ["app"]);
  assert.deepEqual(found("landing"), ["page"]);
  assert.deepEqual(found("hero.html"), ["page"]);
  assert.deepEqual(found("refund"), ["sticky"]);
  // Only the title a row shows is marked; a keyword match marks nothing.
  assert.deepEqual(searchFrames(items, "pricing")[0]!.ranges, []);
  assert.ok(searchFrames(items, "store")[0]!.ranges.length > 0);
  assert.equal(items.find((item) => item.frameId === "app")!.detail, "/pricing");
  assert.equal(items.find((item) => item.frameId === "page")!.detail, "hero.html");
});

test("an untitled shape is named as the side panel names it", () => {
  const doc = canvas([
    frame("oval", { kind: "shape", shape: "oval", title: "" }),
    frame("words", { kind: "text", title: "", text: "Hello there" }),
  ]);
  const items = frameSearchItems(doc, "page-1");
  assert.deepEqual(items.map((item) => item.title).sort(), ["Hello there", "Oval"]);
  assert.equal(items.find((item) => item.frameId === "oval")!.detail, "Oval");
});

test("a row for another page names that page", () => {
  const doc = canvas([
    frame("here"),
    frame("there", { kind: "file", path: "a/b.html", pageId: "page-2" }),
  ]);
  const items = frameSearchItems(doc, "page-1");
  assert.equal(items.find((item) => item.frameId === "here")!.detail, "Note");
  assert.equal(items.find((item) => item.frameId === "there")!.detail, "Checkout · b.html");
});

test("an empty query lists the first 50; a query never lists more than 50", () => {
  const frames = Array.from({ length: 120 }, (_, index) =>
    frame(`card ${index}`, { x: index * 300 }),
  );
  const items = frameSearchItems(canvas(frames), "page-1");
  assert.equal(items.length, 120);
  const all = searchFrames(items, "");
  assert.equal(all.length, FRAME_SEARCH_LIMIT);
  assert.equal(all[0]!.item.title, "card 0");
  assert.equal(searchFrames(items, "card").length, FRAME_SEARCH_LIMIT);
});
