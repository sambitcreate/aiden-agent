// The token core (design mode v2 Phase 5a, S215–S221, S257–S261). Its
// oracles are independent of the code: Sharma, Wu and Dalal's published
// CIEDE2000 test pairs ("The CIEDE2000 color-difference formula", Color
// Research & Application 30(1), 2005, table 1), the D65 Lab values of the
// sRGB anchors, and scales computed by hand in each case.

import assert from "node:assert/strict";
import test from "node:test";

import type { DesignInspectValues } from "./inspect-values.ts";
import {
  buildTokenSet,
  classifyCssVars,
  deltaE2000,
  deltaE2000Lab,
  designMdTokens,
  frequencyScale,
  hexToLab,
  judgeColor,
  judgeInspectValues,
  judgeLength,
  tokenColorToHex,
  tokenSourcesLine,
  type DesignMdTokenWire,
  type ScanGroup,
  type TokenScale,
} from "./design-tokens.ts";

// [L1, a1, b1, L2, a2, b2, ΔE00] — pairs 1, 4, 7, 9–15, 17, 19, 25, 29, 31, 33, 34 of the paper.
const SHARMA_PAIRS: Array<[number, number, number, number, number, number, number]> = [
  [50.0, 2.6772, -79.7751, 50.0, 0.0, -82.7485, 2.0425],
  [50.0, -1.3802, -84.2814, 50.0, 0.0, -82.7485, 1.0],
  [50.0, 0.0, 0.0, 50.0, -1.0, 2.0, 2.3669],
  [50.0, 2.49, -0.001, 50.0, -2.49, 0.0009, 7.1792],
  [50.0, 2.49, -0.001, 50.0, -2.49, 0.001, 7.1792],
  [50.0, 2.49, -0.001, 50.0, -2.49, 0.0011, 7.2195],
  [50.0, 2.49, -0.001, 50.0, -2.49, 0.0012, 7.2195],
  [50.0, -0.001, 2.49, 50.0, 0.0009, -2.49, 4.8045],
  [50.0, -0.001, 2.49, 50.0, 0.001, -2.49, 4.8045],
  [50.0, -0.001, 2.49, 50.0, 0.0011, -2.49, 4.7461],
  [50.0, 2.5, 0.0, 73.0, 25.0, -18.0, 27.1492],
  [50.0, 2.5, 0.0, 56.0, -27.0, -3.0, 31.903],
  [60.2574, -34.0099, 36.2677, 60.4626, -34.1751, 39.4387, 1.2644],
  [22.7233, 20.0904, -46.694, 23.0331, 14.973, -42.5619, 2.0373],
  [90.8027, -2.0831, 1.441, 91.1528, -1.6435, 0.0447, 1.4441],
  [6.7747, -0.2908, -2.4247, 5.8714, -0.0985, -2.2286, 0.6377],
  [2.0776, 0.0795, -1.135, 0.9033, -0.0636, -0.5514, 0.9082],
];

test("deltaE2000Lab matches Sharma, Wu and Dalal's published pairs", () => {
  for (const [L1, a1, b1, L2, a2, b2, expected] of SHARMA_PAIRS) {
    const actual = deltaE2000Lab({ L: L1, a: a1, b: b1 }, { L: L2, a: a2, b: b2 });
    assert.ok(
      Math.abs(actual - expected) < 0.0001,
      `pair ${[L1, a1, b1, L2, a2, b2].join(",")}: ${actual} ≠ ${expected}`,
    );
  }
});

test("hexToLab gives the D65 Lab of white, black, mid grey and the sRGB primaries within 0.01", () => {
  const anchors: Array<[string, number, number, number]> = [
    ["#ffffff", 100, 0, 0],
    ["#000000", 0, 0, 0],
    ["#808080", 53.585, 0, 0],
    ["#ff0000", 53.2408, 80.0925, 67.2032],
    ["#00ff00", 87.7347, -86.1827, 83.1793],
    ["#0000ff", 32.297, 79.1875, -107.8602],
  ];
  for (const [hex, L, a, b] of anchors) {
    const lab = hexToLab(hex);
    assert.ok(lab, hex);
    assert.ok(
      Math.abs(lab.L - L) < 0.01 && Math.abs(lab.a - a) < 0.01 && Math.abs(lab.b - b) < 0.01,
      `${hex}: ${JSON.stringify(lab)}`,
    );
  }
  assert.equal(hexToLab("red"), null);
  assert.equal(hexToLab("#12345"), null);
});

test("deltaE2000 of a colour with itself is 0, and it is symmetric", () => {
  assert.equal(deltaE2000("#3366cc", "#3366cc"), 0);
  const ab = deltaE2000("#3366cc", "#cc6633");
  const ba = deltaE2000("#cc6633", "#3366cc");
  assert.ok(ab > 10);
  assert.ok(Math.abs(ab - ba) < 1e-9);
});

const wire = (
  path: string,
  kind: string,
  value: string,
  parts?: DesignMdTokenWire["parts"],
): DesignMdTokenWire => (parts ? { path, kind, value, parts } : { path, kind, value });

test("colors, rounded, spacing and typography parts become classes; families and weights are named only", () => {
  const tokens = designMdTokens(
    [
      wire("colors.primary", "color", "#1A1C1E"),
      wire("colors.dark.primary", "color", "#f5f5f5"),
      wire("rounded.md", "dimension", "8px"),
      wire("spacing.md", "dimension", "16px"),
      wire(
        "typography.body",
        "typography",
        "fontFamily: Inter; fontSize: 16px; fontWeight: 400; lineHeight: 24px",
        {
          fontFamily: "Inter",
          fontSize: "16px",
          fontWeight: "400",
          lineHeight: "24px",
        },
      ),
      wire("name", "value", "Acme"),
    ],
    16,
  );
  const by = (name: string) => tokens.find((token) => token.name === name);
  assert.deepEqual(by("colors.primary"), {
    name: "colors.primary",
    class: "color",
    hex: "#1a1c1e",
    text: "#1a1c1e",
  });
  assert.equal(by("colors.dark.primary")?.class, "color");
  assert.deepEqual(by("rounded.md"), { name: "rounded.md", class: "radius", px: 8, text: "8px" });
  assert.deepEqual(by("spacing.md"), {
    name: "spacing.md",
    class: "spacing",
    px: 16,
    text: "16px",
  });
  assert.equal(by("typography.body.fontSize")?.class, "fontSize");
  assert.equal(by("typography.body.fontSize")?.px, 16);
  assert.equal(by("typography.body.lineHeight")?.px, 24);
  assert.equal(by("typography.body.fontFamily")?.class, "fontFamily");
  assert.equal(by("typography.body.fontWeight")?.class, "fontWeight");
  assert.equal(by("name"), undefined);
});

test("1.5rem on a 10px root is 15px; a unitless lineHeight of 1.5 on 16px is 24px; % and calc() give no scale entry", () => {
  const tokens = designMdTokens(
    [
      wire("spacing.lg", "dimension", "1.5rem"),
      wire("spacing.pct", "dimension", "50%"),
      wire("spacing.calc", "value", "calc(1rem + 2px)"),
      wire("typography.body", "typography", "", { fontSize: "16px", lineHeight: "1.5" }),
      wire("typography.caption", "typography", "", { fontSize: "0.75em", lineHeight: "1.5" }),
    ],
    10,
  );
  const px = (name: string) => tokens.find((token) => token.name === name)?.px;
  assert.equal(px("spacing.lg"), 15);
  assert.equal(px("typography.body.lineHeight"), 24);
  // 0.75em on a 10px root is 7.5px, and its 1.5 line height is 11.25px.
  assert.equal(px("typography.caption.fontSize"), 7.5);
  assert.equal(px("typography.caption.lineHeight"), 11.25);
  assert.equal(px("spacing.pct"), undefined);
  assert.equal(px("spacing.calc"), undefined);
});

test("an alpha-0 colour never joins a scale, from DESIGN.md or CSS variables", () => {
  assert.equal(designMdTokens([wire("colors.none", "color", "#00000000")], 16).length, 0);
  const { tokens } = classifyCssVars(
    [
      { name: "--transparent", value: "transparent" },
      { name: "--bg-none", value: "rgba(0, 0, 0, 0)" },
    ],
    16,
  );
  assert.equal(tokens.length, 0);
});

test("tokenColorToHex: oklch, shadcn HSL channels, hsl() in both syntaxes and every hex length become colours; long and out-of-range values don't", () => {
  assert.equal(tokenColorToHex("#ABC"), "#aabbcc");
  assert.equal(tokenColorToHex("#abcd"), "#aabbccdd");
  assert.equal(tokenColorToHex("#1A1C1E"), "#1a1c1e");
  assert.equal(tokenColorToHex("#1a1c1eff"), "#1a1c1e");
  assert.equal(tokenColorToHex("#1a1c1e80"), "#1a1c1e80");
  // hsl(0, 100%, 50%) is pure red; hsl(120 100% 25%) is #008000.
  assert.equal(tokenColorToHex("hsl(0, 100%, 50%)"), "#ff0000");
  assert.equal(tokenColorToHex("hsla(0, 100%, 50%, 0.5)"), "#ff000080");
  assert.equal(tokenColorToHex("hsl(120 100% 25%)"), "#008000");
  assert.equal(tokenColorToHex("hsl(240deg 100% 50% / 1)"), "#0000ff");
  // shadcn's bare channels: 0 0% 100% is white.
  assert.equal(tokenColorToHex("0 0% 100%"), "#ffffff");
  assert.equal(tokenColorToHex("0 0% 0% / 0.5"), "#00000080");
  // oklch(1 0 0) is white, through 4a's parser.
  assert.equal(tokenColorToHex("oklch(1 0 0)"), "#ffffff");
  assert.equal(tokenColorToHex("rgb(26, 28, 30)"), "#1a1c1e");
  assert.equal(tokenColorToHex(`#${"a".repeat(300)}`), null);
  assert.equal(tokenColorToHex(`rgb(${" ".repeat(300)}1, 2, 3)`), null);
  assert.equal(tokenColorToHex("hsl(0, 140%, 50%)"), null);
  assert.equal(tokenColorToHex("0 0% 120%"), null);
  assert.equal(tokenColorToHex("hsl(0, 100%, 50%, 2)"), null);
  assert.equal(tokenColorToHex("wobble(1 2 3)"), null);
  assert.equal(tokenColorToHex("#ggg"), null);
});

test("CSS variables in every colour syntax are colours", () => {
  const { tokens } = classifyCssVars(
    [
      { name: "--color-primary", value: "oklch(1 0 0)" },
      { name: "--primary", value: "222.2 47.4% 11.2%" },
      { name: "--accent", value: "hsl(0, 100%, 50%)" },
      { name: "--muted", value: "hsl(0 100% 50%)" },
      { name: "--a", value: "#abc" },
      { name: "--b", value: "#abcd" },
      { name: "--c", value: "#aabbcc" },
      { name: "--d", value: "#aabbccdd" },
      { name: "--e", value: `#${"a".repeat(300)}` },
      { name: "--f", value: "hsl(0, 200%, 50%)" },
    ],
    16,
  );
  assert.deepEqual(
    tokens.map((token) => [token.name, token.class]),
    ["--color-primary", "--primary", "--accent", "--muted", "--a", "--b", "--c", "--d"].map(
      (name) => [name, "color"],
    ),
  );
});

test("--text-sm--line-height is a line height, --font-size-sm a font size, --radius-lg a radius, --gap-x a spacing", () => {
  const { tokens } = classifyCssVars(
    [
      { name: "--text-sm--line-height", value: "20px" },
      { name: "--font-size-sm", value: "14px" },
      { name: "--radius-lg", value: "0.5rem" },
      { name: "--gap-x", value: "12px" },
      { name: "--text-sm", value: "0.875rem" },
      { name: "--leading-tight", value: "18px" },
      { name: "--rounded-md", value: "6px" },
      { name: "--space-4", value: "16px" },
      { name: "--gutter", value: "24px" },
      { name: "--fs-lg", value: "18px" },
    ],
    16,
  );
  const cls = Object.fromEntries(tokens.map((token) => [token.name, [token.class, token.px]]));
  assert.deepEqual(cls, {
    "--text-sm--line-height": ["lineHeight", 20],
    "--font-size-sm": ["fontSize", 14],
    "--radius-lg": ["radius", 8],
    "--gap-x": ["spacing", 12],
    "--text-sm": ["fontSize", 14],
    "--leading-tight": ["lineHeight", 18],
    "--rounded-md": ["radius", 6],
    "--space-4": ["spacing", 16],
    "--gutter": ["spacing", 24],
    "--fs-lg": ["fontSize", 18],
  });
});

test("letter spacing variables are unclassified, and --size-4 or a calc() is listed on no scale", () => {
  const { tokens, spacingBase } = classifyCssVars(
    [
      { name: "--text-sm--letter-spacing", value: "0.02em" },
      { name: "--letter-spacing-wide", value: "1px" },
      { name: "--tracking-wide", value: "0.5px" },
      { name: "--size-4", value: "16px" },
      { name: "--spacing-lg", value: "calc(1rem + 4px)" },
      { name: "--spacing-list", value: "4px 8px" },
      { name: "--textual", value: "16px" },
    ],
    16,
  );
  assert.deepEqual(tokens, []);
  assert.equal(spacingBase, undefined);
});

test("--spacing: 0.25rem is a base unit: 16px is on as × 4, 14px (3.5×) is off, 0 is on", () => {
  const set = buildTokenSet({
    cssVars: [{ name: "--spacing", value: "0.25rem" }],
    rootFontSize: 16,
  });
  const scale = set.scales.spacing;
  assert.equal(scale.source, "css-vars");
  assert.deepEqual(scale.spacingBase, { name: "--spacing", px: 4 });
  // 16 / 4 = 4 exactly.
  assert.deepEqual(judgeLength(16, scale), {
    on: true,
    token: { name: "--spacing × 4", class: "spacing", px: 16, text: "16px" },
  });
  // 14 is 2px from both 12 (× 3) and 16 (× 4); the tie goes to the smaller.
  assert.deepEqual(judgeLength(14, scale), {
    on: false,
    nearest: { name: "--spacing × 3", class: "spacing", px: 12, text: "12px" },
  });
  // 16.4 is within 0.5px of 16.
  assert.equal(judgeLength(16.4, scale).on, true);
  // 17 is 1px from 16 and 3px from 20.
  assert.deepEqual(judgeLength(17, scale), {
    on: false,
    nearest: { name: "--spacing × 4", class: "spacing", px: 16, text: "16px" },
  });
  assert.deepEqual(judgeLength(0, scale), { on: true });
  // Beyond 96 × 4 = 384px the nearest is clamped to × 96.
  assert.deepEqual(judgeLength(500, scale), {
    on: false,
    nearest: { name: "--spacing × 96", class: "spacing", px: 384, text: "384px" },
  });
});

test("a page with only --spacing has a css-vars spacing scale; 13px names --spacing × 3 as nearest", () => {
  const set = buildTokenSet({
    cssVars: [{ name: "--spacing", value: "4px" }],
    groups: [{ property: "padding", value: "13px", count: 9, examples: [] }],
  });
  assert.equal(set.scales.spacing.source, "css-vars");
  assert.deepEqual(judgeLength(13, set.scales.spacing), {
    on: false,
    nearest: { name: "--spacing × 3", class: "spacing", px: 12, text: "12px" },
  });
});

const group = (property: ScanGroup["property"], value: string, count: number): ScanGroup => ({
  property,
  value,
  count,
  examples: [],
});

test("the frequency scale takes values covering 80% of uses, most used first, ties to the smaller", () => {
  // 16 covers 10/20 = 50 %, and 24 brings it to 16/20 = 80 %.
  const scale = frequencyScale([
    group("padding", "16px", 10),
    group("gap", "24px", 6),
    group("padding", "12px", 3),
    group("padding", "13px", 1),
  ]);
  assert.deepEqual(
    scale.spacing.map((token) => [token.px, token.name]),
    [
      [16, "used 10×"],
      [24, "used 6×"],
    ],
  );
  // A tie: 8 and 4 are used 5 times each; 4 comes first, and together they cover 10/12.
  const tied = frequencyScale([
    group("radius", "8px", 5),
    group("radius", "4px", 5),
    group("radius", "2px", 2),
  ]);
  assert.deepEqual(
    tied.radius.map((token) => token.px),
    [4, 8],
  );
});

test("the frequency scale merges colour and background, and a value used once is never on it unless the class has fewer than 5 uses", () => {
  // colour: #111111 × 3 (text) + 3 (background) = 6, #222222 × 2, #333333 × 1 → 6/9 = 67 %, then 8/9 = 89 %.
  const scale = frequencyScale([
    group("color", "rgb(17, 17, 17)", 3),
    group("backgroundColor", "rgb(17, 17, 17)", 3),
    group("color", "rgb(34, 34, 34)", 2),
    group("color", "rgb(51, 51, 51)", 1),
  ]);
  assert.deepEqual(
    scale.color.map((token) => token.hex),
    ["#111111", "#222222"],
  );
  // 7 uses: 16px covers 3/7 = 43 %, and the four values used once would be needed for 80 %, but singles never join.
  const singles = frequencyScale([
    group("fontSize", "16px", 3),
    group("fontSize", "12px", 1),
    group("fontSize", "13px", 1),
    group("fontSize", "14px", 1),
    group("fontSize", "15px", 1),
  ]);
  assert.deepEqual(
    singles.fontSize.map((token) => token.px),
    [16],
  );
  // Fewer than 5 uses: every used value is on.
  const few = frequencyScale([
    group("lineHeight", "20px", 2),
    group("lineHeight", "24px", 1),
    group("lineHeight", "28px", 1),
  ]);
  assert.deepEqual(
    few.lineHeight.map((token) => token.px),
    [20, 24, 28],
  );
});

test("0px, normal, 9999px and transparent are left out of the counts, so a page of mostly 0px padding still gets a 16px scale", () => {
  const scale = frequencyScale([
    group("padding", "0px", 500),
    group("padding", "16px", 8),
    group("padding", "13px", 1),
    group("gap", "normal", 40),
    group("radius", "9999px", 30),
    group("radius", "6px", 3),
    group("lineHeight", "normal", 20),
    group("backgroundColor", "rgba(0, 0, 0, 0)", 300),
    group("backgroundColor", "rgb(255, 255, 255)", 4),
  ]);
  assert.deepEqual(
    scale.spacing.map((token) => token.px),
    [16],
  );
  assert.deepEqual(
    scale.radius.map((token) => token.px),
    [6],
  );
  assert.deepEqual(scale.lineHeight, []);
  assert.deepEqual(
    scale.color.map((token) => token.hex),
    ["#ffffff"],
  );
});

test("the frequency scale keeps to each class's cap", () => {
  // Twenty spacing values used 3 times each: 80 % would need 16, the cap is 10.
  const groups = Array.from({ length: 20 }, (_, index) => group("padding", `${index + 1}px`, 3));
  assert.equal(frequencyScale(groups).spacing.length, 10);
  const radii = Array.from({ length: 20 }, (_, index) => group("radius", `${index + 1}px`, 3));
  assert.equal(frequencyScale(radii).radius.length, 6);
  const colours = Array.from({ length: 20 }, (_, index) =>
    group("color", `rgb(${index}, 0, 0)`, 3),
  );
  assert.equal(frequencyScale(colours).color.length, 12);
  const sizes = Array.from({ length: 20 }, (_, index) => group("fontSize", `${index + 10}px`, 3));
  assert.equal(frequencyScale(sizes).fontSize.length, 8);
});

test("each class takes its first source with tokens: DESIGN.md colours with CSS-variable spacing and frequency radii", () => {
  const set = buildTokenSet({
    designMd: [wire("colors.primary", "color", "#1a1c1e")],
    cssVars: [
      { name: "--color-primary", value: "#ff0000" },
      { name: "--spacing-md", value: "16px" },
    ],
    groups: [group("radius", "8px", 4), group("padding", "13px", 9)],
  });
  assert.equal(set.scales.color.source, "design-md");
  assert.deepEqual(
    set.scales.color.tokens.map((token) => token.name),
    ["colors.primary"],
  );
  assert.equal(set.scales.spacing.source, "css-vars");
  assert.deepEqual(
    set.scales.spacing.tokens.map((token) => token.name),
    ["--spacing-md"],
  );
  assert.equal(set.scales.radius.source, "frequency");
  assert.equal(set.scales.fontSize.source, "none");
  assert.equal(set.rootFontSize, 16);
  assert.equal(buildTokenSet({ rootFontSize: 1e9 }).rootFontSize, 16);
});

const lengthScale = (pxs: number[], cls: TokenScale["class"] = "spacing"): TokenScale => ({
  class: cls,
  source: "design-md",
  tokens: pxs.map((px, index) => ({ name: `t${index}`, class: cls, px, text: `${px}px` })),
});

test("lengths within 0.5px match; 0, normal and ≥ 999px radii are always on", () => {
  const scale = lengthScale([8, 16]);
  assert.deepEqual(judgeLength(16.5, scale), { on: true, token: scale.tokens[1] });
  assert.deepEqual(judgeLength(15.5, scale), { on: true, token: scale.tokens[1] });
  assert.deepEqual(judgeLength(16.6, scale), { on: false, nearest: scale.tokens[1] });
  // 12 is 4 from both; the tie goes to the earlier token.
  assert.deepEqual(judgeLength(12, scale), { on: false, nearest: scale.tokens[0] });
  assert.deepEqual(judgeLength(0, scale), { on: true });
  const radii = lengthScale([4], "radius");
  assert.deepEqual(judgeLength(9999, radii), { on: true });
  assert.deepEqual(judgeLength(999, radii), { on: true });
  assert.equal(judgeLength(998, radii).on, false);
  // A class with nothing to judge against says nothing is off.
  assert.deepEqual(judgeLength(13, { class: "spacing", source: "none", tokens: [] }), { on: true });
});

const colourScale = (hexes: string[]): TokenScale => ({
  class: "color",
  source: "design-md",
  tokens: hexes.map((hex, index) => ({ name: `c${index}`, class: "color", hex, text: hex })),
});

const greyHex = (level: number) => `#${level.toString(16).padStart(2, "0").repeat(3)}`;

test("a colour within ΔE00 2 of a token matches it, one just over 2 away is off scale and names the nearest", () => {
  const scale = colourScale(["#808080", "#ff0000"]);
  // Walk up the grey ramp from the token: the last level within 2 and the first beyond it.
  let level = 0x80;
  while (deltaE2000("#808080", greyHex(level + 1)) <= 2) level += 1;
  const near = greyHex(level);
  const far = greyHex(level + 1);
  const nearDelta = deltaE2000("#808080", near);
  const farDelta = deltaE2000("#808080", far);
  assert.ok(nearDelta > 1 && nearDelta <= 2, `near ${nearDelta}`);
  assert.ok(farDelta > 2 && farDelta < 3, `far ${farDelta}`);
  assert.deepEqual(judgeColor(near, scale), { on: true, token: scale.tokens[0] });
  assert.deepEqual(judgeColor(far, scale), { on: false, nearest: scale.tokens[0] });
});

test("a translucent colour is judged on RGB and marked transparent; a transparent background is on", () => {
  const scale = colourScale(["#1a1c1e"]);
  assert.deepEqual(judgeColor("#1a1c1e80", scale), { on: true, token: scale.tokens[0] });
  assert.deepEqual(judgeColor("#ff000080", scale), {
    on: false,
    nearest: scale.tokens[0],
    transparent: true,
  });
  assert.deepEqual(judgeColor("#00000000", scale), { on: true });
});

const inspectValues = (
  over: Partial<{
    padding: DesignInspectValues["box"]["padding"];
    gap: DesignInspectValues["box"]["gap"];
    color: string | null;
    background: string | null;
    size: number | null;
    lineHeight: number | "normal" | null;
    family: string | null;
    weight: number | null;
  }> = {},
): DesignInspectValues => ({
  size: { width: 100, height: 40 },
  font: {
    family: over.family ?? "Inter",
    size: over.size === undefined ? 17 : over.size,
    weight: over.weight ?? 400,
    lineHeight: over.lineHeight === undefined ? 24 : over.lineHeight,
    tracking: "normal",
  },
  box: {
    padding: over.padding ?? [16, 13, 16, 13],
    display: "block",
    gap: over.gap ?? { row: 13, column: "normal" },
    align: null,
    justify: null,
  },
  radius: [8, 8, 0, 9999],
  color: over.color === undefined ? "#1a1c1e" : over.color,
  background: over.background === undefined ? "#00000000" : over.background,
});

test("judgeInspectValues judges colour and type only with ownText, gaps only for flex and grid", () => {
  const set = buildTokenSet({
    designMd: [
      wire("colors.primary", "color", "#1a1c1e"),
      wire("spacing.md", "dimension", "16px"),
      wire("rounded.md", "dimension", "8px"),
      wire("typography.body", "typography", "", {
        fontFamily: "Inter",
        fontSize: "16px",
        fontWeight: "400",
        lineHeight: "24px",
      }),
    ],
  });
  const values = inspectValues();
  const noText = judgeInspectValues(values, set, { ownText: false, display: "block" });
  assert.deepEqual(
    noText.map((row) => [row.row, row.token ?? null, row.offScale?.nearest?.name ?? null]),
    [
      ["fontFamily", "typography.body.fontFamily", null],
      ["fontWeight", "typography.body.fontWeight", null],
      ["padding.0", "spacing.md", null],
      ["padding.1", null, "spacing.md"],
      ["padding.2", "spacing.md", null],
      ["padding.3", null, "spacing.md"],
      ["radius.0", "rounded.md", null],
      ["radius.1", "rounded.md", null],
    ],
  );
  const withText = judgeInspectValues(values, set, { ownText: true, display: "flex" });
  const rows = Object.fromEntries(withText.map((row) => [row.row, row]));
  assert.equal(rows.fontSize?.offScale?.nearest?.name, "typography.body.fontSize");
  assert.equal(rows.fontSize?.offScale?.source, "design-md");
  assert.equal(rows.fontSize?.offScale?.scale, "fontSize");
  assert.equal(rows.lineHeight?.token, "typography.body.lineHeight");
  assert.equal(rows.color?.token, "colors.primary");
  assert.equal(rows["gap.row"]?.offScale?.nearest?.name, "spacing.md");
  assert.equal(rows["gap.column"], undefined, "a normal gap is always on");
  assert.equal(rows.background, undefined, "a transparent background is always on");
});

test("tokenSourcesLine names each source once with its classes", () => {
  const set = buildTokenSet({
    designMd: [
      wire("colors.primary", "color", "#1a1c1e"),
      wire("typography.body", "typography", "", { fontSize: "16px", lineHeight: "24px" }),
    ],
    cssVars: [{ name: "--spacing-md", value: "16px" }],
    groups: [group("radius", "6px", 2)],
  });
  assert.equal(
    tokenSourcesLine(set),
    "Tokens: DESIGN.md (colours, type), CSS variables (spacing), most-used values (radii)",
  );
  const split = buildTokenSet({
    designMd: [wire("typography.body", "typography", "", { fontSize: "16px" })],
    groups: [group("lineHeight", "20px", 2)],
  });
  assert.equal(
    tokenSourcesLine(split),
    "Tokens: DESIGN.md (font sizes), most-used values (line heights)",
  );
  assert.equal(tokenSourcesLine(buildTokenSet({})), "Tokens: none found");
});

test("DESIGN.md token names and values come out single-line: newlines, line separators and bidi overrides are stripped (S11, S216)", () => {
  const hostile: DesignMdTokenWire[] = [
    { path: "spacing.m\nd", kind: "dimension", value: "16px" },
    { path: "colors.pri\u202Emary", kind: "color", value: "#1a1c1e\u2028" },
    {
      path: "typography.bo\u2028dy",
      kind: "typography",
      value: "",
      parts: { fontFamily: "Inter\u202E, sans-serif", fontSize: "16px" },
    },
    { path: "\u202E\n", kind: "color", value: "#000000" },
  ];
  const tokens = designMdTokens(hostile, 16);
  for (const token of tokens) {
    assert.doesNotMatch(token.name, /[\n\r\u2028\u2029\u202E]/u, token.name);
    assert.doesNotMatch(token.text, /[\n\r\u2028\u2029\u202E]/u, token.text);
  }
  assert.deepEqual(
    tokens.map((token) => [token.name, token.text]),
    [
      ["spacing.m d", "16px"],
      ["colors.primary", "#1a1c1e"],
      ["typography.bo dy.fontSize", "16px"],
      ["typography.bo dy.fontFamily", "Inter"],
    ],
    "a path that cleans to nothing is dropped",
  );
});
