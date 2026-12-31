import assert from "node:assert/strict";
import test from "node:test";
import { GhosttyTerminalCore, type GhosttyTheme } from "./core";
import { renderGhosttySnapshot } from "./renderer";

const testTheme: GhosttyTheme = {
  foreground: { r: 238, g: 238, b: 238 },
  background: { r: 17, g: 17, b: 17 },
  cursor: { r: 10, g: 132, b: 255 },
  palette: Array.from({ length: 256 }, (_, value) => ({ r: value, g: value, b: value })),
};

const metrics = { width: 8, height: 16, baseline: 12 };
const padding = 4;

/** A canvas stand-in that keeps the text and the filled paths a frame drew. */
function recordingContext() {
  const text: string[] = [];
  const paths: Array<Array<[number, number]>> = [];
  let path: Array<[number, number]> = [];
  const target: Record<string, unknown> = {
    fillText: (value: string) => text.push(value),
    beginPath: () => {
      path = [];
    },
    moveTo: (x: number, y: number) => path.push([x, y]),
    lineTo: (x: number, y: number) => path.push([x, y]),
    fill: () => paths.push(path),
  };
  const context = new Proxy(target, {
    get: (object, property) => object[property as string] ?? (() => undefined),
    set: (object, property, value) => {
      object[property as string] = value;
      return true;
    },
  }) as unknown as CanvasRenderingContext2D;
  return { context, text, paths };
}

async function drawn(output: string) {
  const core = await GhosttyTerminalCore.create(
    20,
    2,
    metrics.width,
    metrics.height,
    testTheme,
    () => undefined,
  );
  try {
    core.write(output);
    const recording = recordingContext();
    renderGhosttySnapshot({
      context: recording.context,
      snapshot: core.snapshot(),
      metrics,
      fontSize: 12,
      fontFamily: "monospace",
      padding,
      forceFull: true,
      cursorOn: false,
    });
    return recording;
  } finally {
    core.dispose();
  }
}

test("solid powerline separators fill their whole cell instead of drawing a font glyph", async () => {
  const { text, paths } = await drawn("abcd");
  assert.equal(text.join("").includes(""), false);
  assert.equal(text.join("").includes(""), false);
  assert.deepEqual(text, ["ab", "cd"]);
  const cellLeft = (column: number) => padding + column * metrics.width;
  assert.deepEqual(paths, [
    [
      [cellLeft(2), padding],
      [cellLeft(3), padding + metrics.height / 2],
      [cellLeft(2), padding + metrics.height],
    ],
    [
      [cellLeft(6), padding],
      [cellLeft(5), padding + metrics.height / 2],
      [cellLeft(6), padding + metrics.height],
    ],
  ]);
});

test("other private-use prompt glyphs still draw from the font", async () => {
  const { text, paths } = await drawn(" main");
  assert.equal(paths.length, 0);
  assert.ok(text.join("").includes(""));
});

function instrumentedContext() {
  const text: string[] = [];
  const clips: Array<[number, number, number, number]> = [];
  const fontAssignments: string[] = [];
  const fillStyleAssignments: string[] = [];
  let pendingRect: [number, number, number, number] | null = null;
  const target: Record<string, unknown> = {
    font: "",
    fillStyle: "",
    fillText: (value: string) => text.push(value),
    rect: (x: number, y: number, w: number, h: number) => {
      pendingRect = [x, y, w, h];
    },
    clip: () => {
      if (pendingRect) clips.push(pendingRect);
    },
  };
  const context = new Proxy(target, {
    get: (object, property) => object[property as string] ?? (() => undefined),
    set: (object, property, value) => {
      if (property === "font") fontAssignments.push(String(value));
      if (property === "fillStyle") fillStyleAssignments.push(String(value));
      object[property as string] = value;
      return true;
    },
  }) as unknown as CanvasRenderingContext2D;
  return { context, text, clips, fontAssignments, fillStyleAssignments };
}

test("ASCII text runs clip once per row and skip redundant font and fillStyle assignments", async () => {
  const core = await GhosttyTerminalCore.create(
    20,
    3,
    metrics.width,
    metrics.height,
    testTheme,
    () => undefined,
  );
  try {
    core.write(
      "\x1b[31mred\x1b[32mgreen\x1b[0m\r\nplainrow\r\n\x1b[33mwide\x1b[0m🦀\x1b[34mok\x1b[0m",
    );
    const rec = instrumentedContext();
    renderGhosttySnapshot({
      context: rec.context,
      snapshot: core.snapshot(),
      metrics,
      fontSize: 12,
      fontFamily: "monospace",
      padding,
      forceFull: true,
      cursorOn: false,
    });
    // Row 0 has two colored ASCII runs (row clip only = 1 clip)
    // Row 1 has one plain ASCII run (row clip only = 1 clip)
    // Row 2 has styled ASCII "wide" (no run clip), emoji "🦀" (per-run clip), styled ASCII "ok" (no run clip) -> 1 row clip + 1 run clip = 2 clips
    assert.equal(rec.clips.length, 4);
    assert.deepEqual(rec.clips[0], [padding, padding, 20 * metrics.width, metrics.height]);
    assert.deepEqual(rec.clips[1], [
      padding,
      padding + metrics.height,
      20 * metrics.width,
      metrics.height,
    ]);
    assert.deepEqual(rec.clips[2], [
      padding,
      padding + 2 * metrics.height,
      20 * metrics.width,
      metrics.height,
    ]);
    assert.deepEqual(rec.clips[3], [
      padding + 4 * metrics.width,
      padding + 2 * metrics.height,
      2 * metrics.width,
      metrics.height,
    ]);
    // Regular font assigned only once for all 3 regular rows
    assert.deepEqual(rec.fontAssignments, ["normal 400 12px monospace"]);
    // fillRect background clear on row 1 skipped redundant fillStyle when already background
    assert.ok(rec.fillStyleAssignments.length <= 8);
  } finally {
    core.dispose();
  }
});

test("extraDirtyRows redraws only targeted rows without forceFull", async () => {
  const core = await GhosttyTerminalCore.create(
    10,
    4,
    metrics.width,
    metrics.height,
    testTheme,
    () => undefined,
  );
  try {
    core.write("row0\r\nrow1\r\nrow2\r\nrow3");
    // Consume initial snapshot so dirtyRows starts empty on the next incremental call.
    core.snapshot();
    const cleanSnapshot = core.snapshot();
    assert.equal(cleanSnapshot.dirtyRows.size, 0);

    const rec = instrumentedContext();
    renderGhosttySnapshot({
      context: rec.context,
      snapshot: cleanSnapshot,
      metrics,
      fontSize: 12,
      fontFamily: "monospace",
      padding,
      forceFull: false,
      cursorOn: false,
      extraDirtyRows: new Set([1, 3]),
    });
    assert.deepEqual(rec.text, ["row1", "row3"]);
  } finally {
    core.dispose();
  }
});
