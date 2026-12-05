// Component card frames (design mode v2 Phase 6a, S391, S396): pure rules for
// `*.canvas.{tsx,jsx}` paths, export names, card keys, card URLs, and boxes.

import assert from "node:assert/strict";
import test from "node:test";
import {
  COMPONENT_FRAME_LIMITS,
  COMPONENT_SIZE_PRESETS,
  componentCardKey,
  componentCardPath,
  componentEdgeBounds,
  componentEdgeResize,
  componentFrameBox,
  componentResizeScale,
  isComponentCanvasFile,
  isComponentCardKey,
  isComponentCardPath,
  isComponentExportName,
  withComponentViewport,
} from "./component-frame.js";
import { DESIGN_FRAME_HEADER_PX } from "./app-frame.js";

test("isComponentCanvasFile accepts app-relative *.canvas.{tsx,jsx} and refuses everything else", () => {
  for (const ok of [
    "Button.canvas.tsx",
    "src/Button.canvas.tsx",
    "src/ui/Card.canvas.jsx",
    "a/b/c/Badge_2.canvas.tsx",
  ]) {
    assert.equal(isComponentCanvasFile(ok), true, ok);
  }
  const refused: unknown[] = [
    "",
    "Button.tsx",
    "Button.canvas.ts",
    "Button.canvas.js",
    ".hidden/Button.canvas.tsx",
    ".aiden/Button.canvas.tsx",
    "node_modules/x/Button.canvas.tsx",
    "src/NODE_MODULES/Button.canvas.tsx",
    "../Button.canvas.tsx",
    "src/../Button.canvas.tsx",
    "/abs/Button.canvas.tsx",
    "a\\b.canvas.tsx",
    "a:b.canvas.tsx",
    "a?b.canvas.tsx",
    "a#b.canvas.tsx",
    `${"a".repeat(250)}.canvas.tsx`,
    42,
    null,
  ];
  for (const bad of refused) assert.equal(isComponentCanvasFile(bad), false, JSON.stringify(bad));
});

test("isComponentExportName accepts uppercase JS identifiers up to 64 chars and refuses everything else", () => {
  for (const ok of ["Primary", "Card_2", "A", "Button$1", `A${"b".repeat(63)}`]) {
    assert.equal(isComponentExportName(ok), true, ok);
  }
  const refused: unknown[] = [
    "",
    "default",
    "primary",
    "meta",
    "_Hidden",
    "$Comp",
    "1Bad",
    "A B",
    "A-B",
    `A${"b".repeat(64)}`,
    null,
    7,
  ];
  for (const bad of refused) assert.equal(isComponentExportName(bad), false, JSON.stringify(bad));
});

test("componentCardKey and isComponentCardKey round-trip and enforce NUL parts and length cap", () => {
  const key = componentCardKey("apps/web", "src/Button.canvas.tsx", "Primary");
  assert.equal(key, "apps/web\u0000src/Button.canvas.tsx\u0000Primary");
  assert.equal(isComponentCardKey(key), true);
  assert.equal(isComponentCardKey(componentCardKey(".", "Button.canvas.tsx", "Secondary")), true);
  for (const bad of [
    "",
    "apps/web\u0000src/Button.canvas.tsx",
    "apps/web\u0000src/Button.canvas.tsx\u0000Primary\u0000extra",
    "../web\u0000src/Button.canvas.tsx\u0000Primary",
    "apps/web\u0000src/Button.tsx\u0000Primary",
    "apps/web\u0000src/Button.canvas.tsx\u0000primary",
    `${"a".repeat(590)}\u0000Button.canvas.tsx\u0000Primary`,
    null,
  ]) {
    assert.equal(isComponentCardKey(bad), false, JSON.stringify(bad));
  }
});

test("componentCardPath and isComponentCardPath encode and validate /__aiden/card URLs", () => {
  const cardPath = componentCardPath("src/ui/Button.canvas.tsx", "Primary");
  assert.equal(cardPath, "/__aiden/card?file=src%2Fui%2FButton.canvas.tsx&export=Primary");
  assert.equal(isComponentCardPath(cardPath), true);
  for (const bad of [
    "",
    "/__aiden/card",
    "/__aiden/card?file=src/Button.tsx&export=Primary",
    "/__aiden/card?file=src/Button.canvas.tsx&export=primary",
    "/__aiden/card?file=../Button.canvas.tsx&export=Primary",
    "/__aiden/card?file=src/Button.canvas.tsx&export=Primary&extra=1",
    "/other?file=src/Button.canvas.tsx&export=Primary",
    "/__aiden/card?file=src/Button.canvas.tsx&export=Primary#frag",
    "//evil.com/__aiden/card?file=Button.canvas.tsx&export=Primary",
    null,
  ]) {
    assert.equal(isComponentCardPath(bad), false, JSON.stringify(bad));
  }
});

test("componentFrameBox, presets, edge resize and corner resize clamp to 120x80..4000x4000", () => {
  assert.equal(COMPONENT_SIZE_PRESETS.length, 4);
  assert.deepEqual(componentFrameBox({ width: 400, height: 240 }, 1), {
    w: 400,
    h: 240 + DESIGN_FRAME_HEADER_PX,
  });
  assert.deepEqual(componentFrameBox({ width: 400, height: 240 }, 0.5), {
    w: 200,
    h: 120 + DESIGN_FRAME_HEADER_PX,
  });

  const frame = {
    x: 100,
    y: 50,
    w: 400,
    h: 240 + DESIGN_FRAME_HEADER_PX,
    viewport: { width: 400, height: 240 },
    scale: 1,
  };
  const narrow = componentEdgeResize(frame, "right", { w: 60 }, 8000);
  assert.equal(narrow.viewport.width, COMPONENT_FRAME_LIMITS.minWidth);
  assert.equal(narrow.w, 120);
  assert.equal(narrow.x, 100);

  const short = componentEdgeResize(frame, "top", { h: 20 }, 8000);
  assert.equal(short.viewport.height, COMPONENT_FRAME_LIMITS.minHeight);
  assert.equal(short.h, 80 + DESIGN_FRAME_HEADER_PX);
  assert.equal(short.y + short.h, frame.y + frame.h, "top edge drag keeps bottom fixed");

  const bounds = componentEdgeBounds(1, 4, 8000);
  assert.equal(bounds.minWidth, 120);
  assert.equal(bounds.minHeight, 80 + DESIGN_FRAME_HEADER_PX);

  const resized = withComponentViewport(frame, { width: 280, height: 160 }, 8000);
  assert.deepEqual(resized, {
    viewport: { width: 280, height: 160 },
    scale: 1,
    w: 280,
    h: 160 + DESIGN_FRAME_HEADER_PX,
  });

  assert.equal(componentResizeScale({ width: 400, height: 240 }, 800, undefined, 8000), 2);
});
