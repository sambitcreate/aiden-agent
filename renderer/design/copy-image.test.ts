// Copy as image (⇧⌘C, S194): which part of the screen is copied, and the
// capture attribute that hides the canvas's chrome while it is taken.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { copyCanvasImage, copyImageRect } from "./copy-image";

const rect = (x: number, y: number, width: number, height: number) =>
  new DOMRect(x, y, width, height);
const plain = (value: DOMRect) => ({
  x: value.x,
  y: value.y,
  width: value.width,
  height: value.height,
});

afterEach(() => {
  document.body.replaceChildren();
  document.documentElement.removeAttribute("data-design-capturing");
});

test("the selection's union inside the canvas is copied unclipped", () => {
  const answer = copyImageRect({
    canvas: rect(0, 0, 1000, 800),
    selected: [rect(100, 100, 200, 100), rect(400, 300, 100, 100)],
  });
  assert.deepEqual(answer && { rect: plain(answer.rect), clipped: answer.clipped }, {
    rect: { x: 100, y: 100, width: 400, height: 300 },
    clipped: false,
  });
});

test("a selection half outside the canvas is clipped and says so", () => {
  const answer = copyImageRect({
    canvas: rect(0, 0, 1000, 800),
    selected: [rect(900, 700, 200, 200)],
  });
  assert.deepEqual(answer && { rect: plain(answer.rect), clipped: answer.clipped }, {
    rect: { x: 900, y: 700, width: 100, height: 100 },
    clipped: true,
  });
});

test("a selection wholly outside answers off-screen and nothing is captured", async () => {
  assert.equal(
    copyImageRect({ canvas: rect(0, 0, 1000, 800), selected: [rect(1200, 0, 100, 100)] }),
    null,
  );
  const { canvas } = board([["far", rect(1200, 0, 100, 100)]]);
  const asked: unknown[] = [];
  const result = await copyCanvasImage({
    canvas,
    selectedIds: ["far"],
    api: fakeApi(asked),
    nextFrame: async () => undefined,
  });
  assert.equal(result, "off-screen");
  assert.deepEqual(asked, []);
});

test("no selection copies the whole canvas", async () => {
  const answer = copyImageRect({ canvas: rect(20, 40, 1000, 800), selected: [] });
  assert.deepEqual(answer && { rect: plain(answer.rect), clipped: answer.clipped }, {
    rect: { x: 20, y: 40, width: 1000, height: 800 },
    clipped: false,
  });
  const { canvas } = board([]);
  const asked: unknown[] = [];
  assert.equal(
    await copyCanvasImage({
      canvas,
      selectedIds: [],
      api: fakeApi(asked),
      nextFrame: async () => undefined,
    }),
    "copied",
  );
  assert.deepEqual(asked, [{ x: 0, y: 0, width: 1000, height: 800 }]);
});

test("a node is found by its dataset id even when the id needs CSS escaping", async () => {
  const id = 'odd"]id\\';
  const { canvas } = board([
    [id, rect(10, 20, 30, 40)],
    ["other", rect(500, 500, 10, 10)],
  ]);
  const asked: unknown[] = [];
  assert.equal(
    await copyCanvasImage({
      canvas,
      selectedIds: [id],
      api: fakeApi(asked),
      nextFrame: async () => undefined,
    }),
    "copied",
  );
  assert.deepEqual(asked, [{ x: 10, y: 20, width: 30, height: 40 }]);
});

test("the capturing attribute is on <html> during the capture and gone after it, even when the capture fails", async () => {
  const { canvas } = board([]);
  const seen: boolean[] = [];
  const failing = {
    copyDesignImage: async () => {
      seen.push(document.documentElement.hasAttribute("data-design-capturing"));
      throw new Error("gone");
    },
  };
  assert.equal(
    await copyCanvasImage({
      canvas,
      selectedIds: [],
      api: failing,
      nextFrame: async () => undefined,
    }),
    "failed",
  );
  assert.deepEqual(seen, [true]);
  assert.equal(document.documentElement.hasAttribute("data-design-capturing"), false);
  const unavailable = { copyDesignImage: async () => ({ error: "unavailable" as const }) };
  assert.equal(
    await copyCanvasImage({
      canvas,
      selectedIds: [],
      api: unavailable,
      nextFrame: async () => undefined,
    }),
    "failed",
  );
});

test("two overlapping copies keep the attribute until the second finishes", async () => {
  const { canvas } = board([]);
  const releases: Array<() => void> = [];
  const api = {
    copyDesignImage: () =>
      new Promise<{ ok: true; width: number; height: number }>((resolve) =>
        releases.push(() => resolve({ ok: true, width: 1, height: 1 })),
      ),
  };
  const first = copyCanvasImage({ canvas, selectedIds: [], api, nextFrame: async () => undefined });
  const second = copyCanvasImage({
    canvas,
    selectedIds: [],
    api,
    nextFrame: async () => undefined,
  });
  while (releases.length < 2) await new Promise((resolve) => setTimeout(resolve, 0));
  releases[0]!();
  await first;
  assert.equal(
    document.documentElement.hasAttribute("data-design-capturing"),
    true,
    "the second is still capturing",
  );
  releases[1]!();
  await second;
  assert.equal(document.documentElement.hasAttribute("data-design-capturing"), false);
});

/** A 1000 x 800 canvas holding nodes at the given screen boxes. */
function board(nodes: Array<[string, DOMRect]>) {
  const canvas = document.createElement("div");
  canvas.getBoundingClientRect = () => rect(0, 0, 1000, 800);
  for (const [id, box] of nodes) {
    const node = document.createElement("div");
    node.className = "react-flow__node";
    node.dataset.id = id;
    node.getBoundingClientRect = () => box;
    canvas.append(node);
  }
  document.body.append(canvas);
  return { canvas };
}

function fakeApi(asked: unknown[]) {
  return {
    copyDesignImage: async (value: { x: number; y: number; width: number; height: number }) => {
      asked.push(value);
      return { ok: true as const, width: value.width, height: value.height };
    },
  };
}
