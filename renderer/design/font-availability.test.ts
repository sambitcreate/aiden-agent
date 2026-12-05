// Local font availability (design mode v2 Phase 5b, S236), with an injected
// measurer standing in for the 2D canvas. The fake knows a few installed
// families: a font string whose first family is one of them measures with
// that family's width, and anything else measures as its fallback generic.
// Real-browser behaviour is Task 0's probe and E2E case G.

import assert from "node:assert/strict";
import test from "node:test";

import { fontAvailable } from "./font-availability.ts";

const GENERIC_WIDTH: Record<string, number> = { monospace: 600, serif: 520 };

/** A measurer over `installed` (family name to width), recording every font string it was handed. */
function fakeMeasurer(installed: Record<string, number> = {}) {
  const fonts: string[] = [];
  const measure = (font: string, text: string): number => {
    fonts.push(font);
    assert.ok(text.length > 0, "a probe string is measured");
    // `<size> "<family>", <generic>` or `<size> <generic>`.
    const families = font
      .replace(/^\S+\s+/u, "")
      .split(",")
      .map((family) => family.trim());
    const first = families[0]!.replace(/^"(.*)"$/u, "$1");
    if (first in installed) return installed[first]!;
    const fallback = families[families.length - 1]!;
    return GENERIC_WIDTH[fallback] ?? 0;
  };
  return { measure, fonts };
}

test("a family whose widths equal monospace and serif alone isn't available", () => {
  const { measure, fonts } = fakeMeasurer({});
  assert.equal(fontAvailable("Aiden Missing Font Zz", measure), false);
  assert.ok(fonts.length > 0);
});

test("a family that changes either width is available", () => {
  const { measure } = fakeMeasurer({ Inter: 540 });
  assert.equal(fontAvailable("Inter", measure), true);

  // Same width as serif alone, but not as monospace: still installed.
  const { measure: sameAsSerif } = fakeMeasurer({ Georgia: GENERIC_WIDTH.serif! });
  assert.equal(fontAvailable("Georgia", sameAsSerif), true);

  const { measure: sameAsMono } = fakeMeasurer({ Menlo: GENERIC_WIDTH.monospace! });
  assert.equal(fontAvailable("Menlo", sameAsMono), true);
});

test("generic families are available without measuring", () => {
  const { measure, fonts } = fakeMeasurer({});
  for (const generic of [
    "serif",
    "sans-serif",
    "monospace",
    "system-ui",
    "ui-monospace",
    "ui-sans-serif",
    "cursive",
    "fantasy",
    "math",
    "emoji",
    "Sans-Serif",
  ]) {
    assert.equal(fontAvailable(generic, measure), true, generic);
  }
  assert.equal(fontAvailable("sans-serif, Aiden Missing Font Zz", measure), true);
  assert.deepEqual(fonts, []);
});

test("only the first family of a list is probed, and results are cached per family", () => {
  const { measure, fonts } = fakeMeasurer({ Inter: 540 });
  assert.equal(fontAvailable("Aiden Missing Font Zz, Inter, sans-serif", measure), false);
  assert.ok(fonts.length > 0);
  assert.ok(
    fonts.every((font) => !font.includes("Inter")),
    "the second family is never probed",
  );

  const afterFirst = fonts.length;
  assert.equal(fontAvailable("'Aiden Missing Font Zz'", measure), false);
  assert.equal(fontAvailable("Aiden Missing Font Zz, serif", measure), false);
  assert.equal(fonts.length, afterFirst, "the same family isn't measured again");

  assert.equal(fontAvailable("Inter", measure), true);
  assert.ok(fonts.length > afterFirst, "a new family is measured");
});

test("a family safeStylesFontFamily refuses isn't available and the measurer is never called", () => {
  const { measure, fonts } = fakeMeasurer({ x: 999 });
  for (const hostile of ["x; color: red", "'x'; color: red; 'y'", 'x"), url(y', "a{}", ""]) {
    assert.equal(fontAvailable(hostile, measure), false, JSON.stringify(hostile));
  }
  assert.deepEqual(fonts, []);
});

test("the font string handed to the measurer is built from safeStylesFontFamily's quoted family", () => {
  const { measure, fonts } = fakeMeasurer({});
  fontAvailable("  'Helvetica Neue'  , Arial", measure);
  const withFamily = fonts.filter((font) => font.includes("Helvetica"));
  assert.ok(withFamily.length >= 2);
  for (const font of withFamily) assert.match(font, /^\S+ "Helvetica Neue", (monospace|serif)$/u);
  assert.ok(withFamily.some((font) => font.endsWith(", monospace")));
  assert.ok(withFamily.some((font) => font.endsWith(", serif")));
  assert.ok(
    fonts.every((font) => !font.includes("'")),
    "no single quotes reach the font string",
  );
});

test("a measurer that throws counts as available", () => {
  const measure = () => {
    throw new Error("no 2D context");
  };
  assert.equal(fontAvailable("Aiden Missing Font Zz", measure), true);
});

test("the default measurer, with no 2D canvas to measure on, counts a family as available", () => {
  // Node has no document (and a test DOM has no 2D context), so the default measurer can't measure.
  assert.equal(fontAvailable("Aiden Missing Font Zz"), true);
});
