// Where pins and marks sit on the design canvas.

import assert from "node:assert/strict";
import test from "node:test";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignComment,
} from "../shared/design-canvas/schema";
import {
  commentNumbers,
  elementPlace,
  marksFromCanvas,
  marksOnCanvas,
  pagePlace,
  pinPlace,
} from "./comment-geometry";

const page = {
  id: "hero",
  kind: "file" as const,
  title: "Hero",
  x: 100,
  y: 200,
  w: 640,
  h: 436,
  designWidth: 1280 as const,
  path: "design/hero.html",
  pageId: "page-1",
  createdBy: "aiden" as const,
};
const note = {
  id: "note",
  kind: "note" as const,
  title: "Note",
  x: 1000,
  y: 0,
  w: 200,
  h: 100,
  text: "",
  pageId: "page-1",
  createdBy: "person" as const,
};
const doc: DesignCanvas = { ...emptyDesignCanvas(), frames: [page, note] };

function comment(extra: Partial<DesignComment>): DesignComment {
  return {
    id: "c",
    pageId: "page-1",
    x: 0,
    y: 0,
    note: "",
    state: "open",
    anchorState: "anchored",
    createdAt: "2026-11-05T10:00:00.000Z",
    ...extra,
  };
}

test("a pin on a page's element is scaled to the frame, below its title bar, and moves with the page's scroll", () => {
  const onElement = comment({
    frameId: "hero",
    anchor: { commentId: "c", selector: "h1", text: "", tag: "h1", point: [400, 300] },
  });
  // 640 / 1280 = half size; the title bar is 36 canvas units.
  assert.deepEqual(pinPlace(doc, onElement), { x: 300, y: 386, hidden: false });
  assert.deepEqual(pinPlace(doc, onElement, new Map([["hero", { x: 0, y: 200 }]])), {
    x: 300,
    y: 286,
    hidden: false,
  });
  assert.equal(
    pinPlace(doc, onElement, new Map([["hero", { x: 0, y: 700 }]])).hidden,
    true,
    "scrolled above the frame",
  );
});

test("a pin on a frame keeps its spot on it, and a free pin stays put", () => {
  assert.deepEqual(pinPlace(doc, comment({ frameId: "note", x: 20, y: 30 })), {
    x: 1020,
    y: 30,
    hidden: false,
  });
  assert.deepEqual(
    pinPlace(doc, comment({ frameId: "note", x: 900, y: 30 })),
    { x: 1200, y: 30, hidden: false },
    "kept on the frame after it shrank",
  );
  assert.deepEqual(pinPlace(doc, comment({ x: -50, y: 70 })), { x: -50, y: 70, hidden: false });
});

test("marks on a frame are stored as fractions of it and follow it when it moves", () => {
  const strokes: [number, number][][] = [
    [
      [1000, 0],
      [1100, 50],
      [1200, 100],
    ],
    [[5, 5]],
  ];
  const stored = marksFromCanvas(note, strokes);
  assert.deepEqual(
    stored,
    [
      {
        points: [
          [0, 0],
          [0.5, 0.5],
          [1, 1],
        ],
      },
    ],
    "a dot with one point is not a mark",
  );
  const moved = { ...note, x: 0, y: 0, w: 400, h: 200 };
  assert.deepEqual(marksOnCanvas(moved, stored), [
    [
      [0, 0],
      [200, 100],
      [400, 200],
    ],
  ]);
  assert.deepEqual(
    marksFromCanvas(undefined, [
      [
        [1, 2],
        [3, 4],
      ],
    ]),
    [
      {
        points: [
          [1, 2],
          [3, 4],
        ],
      },
    ],
    "free marks stay in canvas units",
  );
  assert.equal(marksFromCanvas(note, []), undefined);
});

test("pins are numbered per page, oldest first", () => {
  const numbered = commentNumbers({
    ...doc,
    comments: [
      comment({ id: "late", createdAt: "2026-11-05T12:00:00.000Z" }),
      comment({ id: "other-page", pageId: "p2", createdAt: "2026-11-05T09:00:00.000Z" }),
      comment({ id: "early", createdAt: "2026-11-05T08:00:00.000Z" }),
    ],
  });
  assert.deepEqual([...numbered.entries()].sort(), [
    ["early", 1],
    ["late", 2],
    ["other-page", 1],
  ]);
});

// 4a (S125, S142): one mapping from a page's document point to the canvas, for both frame kinds.
const phone = {
  id: "phone",
  kind: "app" as const,
  title: "Pricing",
  x: 100,
  y: 200,
  w: 195,
  h: 458,
  appRoot: ".",
  route: "/pricing",
  viewport: { width: 390, height: 844 },
  scale: 0.5,
  pageId: "page-1",
  createdBy: "aiden" as const,
};
const withPhone: DesignCanvas = { ...emptyDesignCanvas(), frames: [page, phone] };

test("an anchored pin on a 390 px app frame at scale 0.5 sits at frame.x + point.x × 0.5, below the header, and moves with scroll", () => {
  const onCard = comment({
    frameId: "phone",
    anchor: { commentId: "c", selector: "section", text: "", tag: "section", point: [200, 300] },
  });
  assert.deepEqual(pinPlace(withPhone, onCard), { x: 200, y: 386, hidden: false });
  assert.deepEqual(pinPlace(withPhone, onCard, new Map([["phone", { x: 0, y: 200 }]])), {
    x: 200,
    y: 286,
    hidden: false,
  });
  assert.deepEqual(
    pagePlace(phone, [200, 300], { x: 0, y: 200 }),
    { x: 200, y: 286 },
    "the pins' own mapping",
  );
  // A frame that names no scale draws at the default half size.
  const { scale: _scale, ...unscaled } = phone;
  assert.deepEqual(pagePlace(unscaled, [200, 300]), { x: 200, y: 386 });
});

test("a pin scrolled out of an app frame is hidden", () => {
  const onCard = comment({
    frameId: "phone",
    anchor: { commentId: "c", selector: "section", text: "", tag: "section", point: [200, 300] },
  });
  assert.equal(
    pinPlace(withPhone, onCard, new Map([["phone", { x: 0, y: 700 }]])).hidden,
    true,
    "above the frame",
  );
  assert.equal(
    pinPlace(
      withPhone,
      comment({
        frameId: "phone",
        anchor: { commentId: "c", selector: "footer", text: "", tag: "footer", point: [200, 1200] },
      }),
    ).hidden,
    true,
    "below it",
  );
});

test("a comment on an element of a phone-width app frame is placed on the element, inside the frame", () => {
  const card = {
    selector: "#main > section",
    text: "Pro plan",
    tag: "section",
    rect: { x: 20, y: 600, w: 350, h: 40 },
  };
  const place = elementPlace(phone, card);
  // The element's top centre, (195, 600), at half size below the 36-unit header, from the frame's top left.
  assert.deepEqual([place.x, place.y], [97.5, 336]);
  assert.ok(place.x >= 0 && place.x <= phone.w && place.y >= 0 && place.y <= phone.h);
  assert.deepEqual(place.anchor?.point, [195, 600]);
  // Scrolled down 400, the element is 400 page px higher on screen.
  assert.equal(elementPlace(phone, card, { x: 0, y: 400 }).y, 136);
  // A page frame scales by its design width, as before.
  const onPage = elementPlace(page, {
    selector: "h1",
    text: "",
    tag: "h1",
    rect: { x: 300, y: 100, w: 200, h: 40 },
  });
  assert.deepEqual([onPage.x, onPage.y], [200, 36 + 50]);
  // Far below the frame, the place is kept on it.
  assert.equal(
    elementPlace(phone, { ...card, rect: { x: 20, y: 5000, w: 350, h: 40 } }).y,
    phone.h,
  );
});

test("UI M3: component card pagePlace and pinPlace scale by frame.scale (default 1), not w/1280", () => {
  const card = {
    id: "comp-1",
    kind: "component" as const,
    title: "Primary",
    x: 100,
    y: 200,
    w: 400,
    h: 276,
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
    viewport: { width: 400, height: 240 },
    scale: 1,
    pageId: "page-1",
    createdBy: "person" as const,
  };
  const withCard: DesignCanvas = { ...emptyDesignCanvas(), frames: [card] };
  // At scale 1: (100, 50) maps to (100 + 100*1, 200 + 36 + 50*1) = (200, 286)
  assert.deepEqual(pagePlace(card, [100, 50]), { x: 200, y: 286 });
  const anchored = comment({
    frameId: "comp-1",
    anchor: { commentId: "c", selector: "button", text: "Save", tag: "button", point: [100, 50] },
  });
  assert.deepEqual(pinPlace(withCard, anchored), { x: 200, y: 286, hidden: false });
  assert.equal(pinPlace(withCard, anchored, new Map([["comp-1", { x: 0, y: 400 }]])).hidden, true);
  // Without explicit scale, defaults to COMPONENT_FRAME_LIMITS.defaultScale (1)
  const { scale: _s, ...unscaled } = card;
  assert.deepEqual(pagePlace(unscaled, [100, 50]), { x: 200, y: 286 });
  // Half-scale card maps accurately too
  const half = { ...card, w: 200, h: 156, scale: 0.5 };
  assert.deepEqual(pagePlace(half, [100, 50]), { x: 150, y: 261 });
});
