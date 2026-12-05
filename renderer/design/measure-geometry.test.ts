// The dimension lines Inspect's ⌥ and kept measurements draw (S121, S198).
import assert from "node:assert/strict";
import { test } from "node:test";
import { clipSegment, measureSegments } from "./measure-geometry";

const box = (left: number, top: number, right: number, bottom: number) => ({
  left,
  top,
  right,
  bottom,
});

test("inside gives four segments from the element to the container's edges", () => {
  // A 100 x 50 element at (20, 10) inside a 200 x 100 container at (0, 0).
  const segments = measureSegments(box(20, 10, 120, 60), box(0, 0, 200, 100), {
    kind: "inside",
    top: 10,
    right: 80,
    bottom: 40,
    left: 20,
  });
  assert.deepEqual(segments, [
    { x: 70, y: 0, length: 10, vertical: true, value: 10 },
    { x: 70, y: 60, length: 40, vertical: true, value: 40 },
    { x: 0, y: 35, length: 20, vertical: false, value: 20 },
    { x: 120, y: 35, length: 80, vertical: false, value: 80 },
  ]);
});

test("apart on both axes gives two segments through the shared band", () => {
  // Selected (0,0)-(100,100); target (150,50)-(250,200), so they share y 50..100 and x nothing.
  const both = measureSegments(box(0, 0, 100, 100), box(150, 130, 250, 200), {
    kind: "apart",
    horizontal: 50,
    vertical: 30,
  });
  assert.deepEqual(both, [
    { x: 100, y: 50, length: 50, vertical: false, value: 50 },
    { x: 50, y: 100, length: 30, vertical: true, value: 30 },
  ]);
  // Sharing the band y 50..100: the horizontal line runs through 75.
  const banded = measureSegments(box(0, 0, 100, 100), box(150, 50, 250, 200), {
    kind: "apart",
    horizontal: 50,
    vertical: null,
  });
  assert.deepEqual(banded, [{ x: 100, y: 75, length: 50, vertical: false, value: 50 }]);
});

test("an overlapping axis gives no segment", () => {
  assert.deepEqual(
    measureSegments(box(0, 0, 100, 100), box(50, 50, 150, 150), {
      kind: "apart",
      horizontal: null,
      vertical: null,
    }),
    [],
  );
});

test("a segment outside the region clips to null, and one across its edge is cut", () => {
  const region = box(0, 0, 100, 100);
  assert.equal(clipSegment({ x: 150, y: 0, length: 50, vertical: true, value: 1 }, region), null);
  assert.equal(clipSegment({ x: 0, y: 120, length: 50, vertical: false, value: 1 }, region), null);
  assert.deepEqual(clipSegment({ x: 50, y: 80, length: 50, vertical: true, value: 9 }, region), {
    x: 50,
    y: 80,
    length: 20,
    vertical: true,
    value: 9,
  });
});
