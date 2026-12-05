import assert from "node:assert/strict";
import test from "node:test";
import type { DesignTokenSnapshot } from "./draft.js";
import { liveTokenSnapshot, mergeDraftSnapshots } from "./live-tokens.js";

const vars = (entries: Record<string, string>) =>
  Object.entries(entries).map(([name, value]) => ({ name, value }));

test("--color-primary in oklch and shadcn --primary in HSL channels become hex colours named primary", () => {
  // oklch(0.627 0.265 303.9) is #ad46ff, and shadcn's 222.2 47.4% 11.2% is #0f172a.
  assert.deepEqual(
    liveTokenSnapshot(vars({ "--color-primary": "oklch(0.627 0.265 303.9)" }), 16).colors,
    [{ name: "primary", value: "#ad46ff" }],
  );
  assert.deepEqual(liveTokenSnapshot(vars({ "--primary": "222.2 47.4% 11.2%" }), 16).colors, [
    { name: "primary", value: "#0f172a" },
  ]);
  // With both, the first one named primary wins.
  const both = liveTokenSnapshot(
    vars({ "--color-primary": "#112233", "--primary": "#445566", "--color-accent": "#abcdef" }),
    16,
  );
  assert.deepEqual(both.colors, [
    { name: "primary", value: "#112233" },
    { name: "accent", value: "#abcdef" },
  ]);
});

test("--radius-md 0.5rem on a 16px root is rounded md 8px; a bare --radius is rounded base", () => {
  const snapshot = liveTokenSnapshot(
    vars({ "--radius": "0.25rem", "--radius-md": "0.5rem", "--rounded-lg": "12px" }),
    16,
  );
  assert.deepEqual(snapshot.rounded, [
    { name: "base", value: "4px" },
    { name: "md", value: "8px" },
    { name: "lg", value: "12px" },
  ]);
  // The probe's root font size converts rem.
  assert.deepEqual(liveTokenSnapshot(vars({ "--radius-md": "0.5rem" }), 20).rounded, [
    { name: "md", value: "10px" },
  ]);
  const many = liveTokenSnapshot(
    vars(
      Object.fromEntries(
        Array.from({ length: 12 }, (_, index) => [`--radius-r${index}`, `${index}px`]),
      ),
    ),
    16,
  );
  assert.equal(many.rounded?.length, 8);
});

test("--spacing 0.25rem is spacing unit 4px; --spacing-lg 24px is spacing lg", () => {
  const snapshot = liveTokenSnapshot(vars({ "--spacing": "0.25rem", "--spacing-lg": "24px" }), 16);
  assert.deepEqual(snapshot.spacing, [
    { name: "unit", value: "4px" },
    { name: "lg", value: "24px" },
  ]);
  const many = liveTokenSnapshot(
    vars(
      Object.fromEntries(
        Array.from({ length: 12 }, (_, index) => [`--spacing-s${index}`, `${index + 1}px`]),
      ),
    ),
    16,
  );
  assert.equal(many.spacing?.length, 8);
});

test("calc() values, alpha-0 colours, unclassified lengths and a 121-character font family are skipped", () => {
  const snapshot = liveTokenSnapshot(
    vars({
      "--radius-sm": "calc(var(--radius) - 4px)",
      "--spacing-x": "1px 2px",
      "--color-clear": "rgb(0 0 0 / 0)",
      "--content-width": "960px",
      "--font-long": "A".repeat(121),
      "--font-hostile": "x; color: red",
      "--font-system": "ui-sans-serif, system-ui, sans-serif",
      "--font-sans": '"Inter Variable", Inter, sans-serif',
      "--font-weight-bold": "700",
    }),
    16,
  );
  assert.deepEqual(snapshot, {
    colors: [],
    fonts: [{ name: "font-sans", family: "Inter Variable" }],
    rounded: [],
    spacing: [],
  });
  // A 120-character family is still taken.
  const long = "A".repeat(120);
  assert.deepEqual(liveTokenSnapshot(vars({ "--font-display": long }), 16).fonts, [
    { name: "font-display", family: long },
  ]);
});

test("mergeDraftSnapshots: a live colour replaces the file's of the same name, others follow, capped at 16 colours and 4 fonts", () => {
  const files: DesignTokenSnapshot = {
    colors: [
      { name: "--primary", value: "#000000", dark: "#ffffff" },
      { name: "--surface", value: "#fafafa" },
    ],
    fonts: [{ name: "--font-sans", family: "Helvetica" }],
  };
  const merged = mergeDraftSnapshots(files, {
    colors: [
      { name: "primary", value: "#112233" },
      { name: "accent", value: "#abcdef" },
    ],
    fonts: [
      { name: "font-sans", family: "Inter" },
      { name: "font-mono", family: "JetBrains Mono" },
    ],
    rounded: [{ name: "md", value: "8px" }],
    spacing: [{ name: "unit", value: "4px" }],
  });
  assert.deepEqual(merged, {
    // The live (light) value replaces the file's in place; the file's dark value stays beside it.
    colors: [
      { name: "--primary", value: "#112233", dark: "#ffffff" },
      { name: "--surface", value: "#fafafa" },
      { name: "accent", value: "#abcdef" },
    ],
    fonts: [
      { name: "--font-sans", family: "Inter" },
      { name: "font-mono", family: "JetBrains Mono" },
    ],
    rounded: [{ name: "md", value: "8px" }],
    spacing: [{ name: "unit", value: "4px" }],
  });

  const capped = mergeDraftSnapshots(
    {
      colors: Array.from({ length: 14 }, (_, index) => ({ name: `f${index}`, value: "#000000" })),
      fonts: [
        { name: "a", family: "A" },
        { name: "b", family: "B" },
        { name: "c", family: "C" },
      ],
    },
    {
      colors: Array.from({ length: 6 }, (_, index) => ({ name: `l${index}`, value: "#ffffff" })),
      fonts: [
        { name: "d", family: "D" },
        { name: "e", family: "E" },
      ],
    },
  );
  assert.equal(capped.colors.length, 16);
  assert.deepEqual(
    capped.colors.slice(14).map((color) => color.name),
    ["l0", "l1"],
  );
  assert.deepEqual(
    capped.fonts.map((font) => font.family),
    ["A", "B", "C", "D"],
  );
  // No live source: the files' snapshot as it was.
  assert.deepEqual(mergeDraftSnapshots(files, null), files);
});
