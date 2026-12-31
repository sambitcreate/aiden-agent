// Code drift (design mode v2 Phase 5a, S222, S254): a DESIGN.md token
// against the CSS variable the running app gives the same name. The
// expected values are worked out by hand in each case; the names come from
// @google/design.md 0.4.0's emitters, which drift-names.test.ts checks
// against the real worker.

import assert from "node:assert/strict";
import test from "node:test";

import { codeDrifts, cssNamesFor, mergeDrifts, type CodeDrift } from "./code-drift.ts";
import type { AppCssVar, DesignMdTokenWire } from "./design-tokens.ts";

const color = (path: string, value: string): DesignMdTokenWire => ({ path, kind: "color", value });
const dimension = (path: string, value: string): DesignMdTokenWire => ({
  path,
  kind: "dimension",
  value,
});
const typography = (
  path: string,
  parts: NonNullable<DesignMdTokenWire["parts"]>,
): DesignMdTokenWire => ({ path, kind: "typography", value: "", parts });
const v = (name: string, value: string): AppCssVar => ({ name, value });

const run = (
  tokens: DesignMdTokenWire[],
  vars: AppCssVar[],
  options: { scheme?: "light" | "dark"; rootFontSize?: number } = {},
) =>
  codeDrifts({
    tokens,
    vars,
    scheme: options.scheme ?? "light",
    rootFontSize: options.rootFontSize ?? 16,
    frameId: "f1",
  });

test("cssNamesFor mirrors 0.4.0's css-vars and Tailwind v4 names", () => {
  assert.deepEqual(cssNamesFor("colors.primary"), ["--color-primary", "--primary"]);
  assert.deepEqual(cssNamesFor("colors.dark.primary"), ["--color-dark-primary"]);
  assert.deepEqual(cssNamesFor("rounded.md"), ["--rounded-md", "--radius-md"]);
  assert.deepEqual(cssNamesFor("spacing.md"), ["--spacing-md"]);
  assert.deepEqual(cssNamesFor("typography.body", "fontSize"), ["--text-body"]);
  assert.deepEqual(cssNamesFor("typography.body", "lineHeight"), ["--leading-body"]);
  assert.deepEqual(cssNamesFor("typography.body", "letterSpacing"), ["--tracking-body"]);
  assert.deepEqual(cssNamesFor("typography.body", "fontWeight"), ["--font-weight-body"]);
  assert.deepEqual(cssNamesFor("typography.body", "fontFamily"), ["--font-body"]);
  assert.deepEqual(cssNamesFor("typography.body"), []);
  assert.deepEqual(cssNamesFor("components.button"), []);
});

test("colors.primary #1a1c1e against --color-primary #1b1c1e is a drift; the same in oklch is not", () => {
  const drift = run([color("colors.primary", "#1a1c1e")], [v("--color-primary", "#1B1C1E")]);
  assert.deepEqual(drift, {
    drifts: [
      {
        token: "colors.primary",
        designValue: "#1a1c1e",
        cssVar: "--color-primary",
        liveValue: "#1B1C1E",
        frames: ["f1"],
      },
    ],
    unused: [],
  });
  // oklch(1 0 0) is #ffffff exactly.
  assert.deepEqual(
    run([color("colors.surface", "#ffffff")], [v("--color-surface", "oklch(1 0 0)")]),
    { drifts: [], unused: [] },
  );
});

test("shadcn --primary in HSL channels matches colors.primary", () => {
  // 0 0% 100% is white; 0 100% 50% is red.
  assert.deepEqual(
    run([color("colors.primary", "#ffffff")], [v("--primary", "0 0% 100%")]).drifts,
    [],
  );
  assert.equal(
    run([color("colors.primary", "#ffffff")], [v("--primary", "0 100% 50%")]).drifts[0]?.cssVar,
    "--primary",
  );
});

test('--font-body "Inter", sans-serif matches fontFamily Inter; --font-weight-body bold against 600 is a drift; --tracking-body 0.32px against 0.02em on 16px is none', () => {
  const body = typography("typography.body", {
    fontFamily: "Inter",
    fontSize: "16px",
    fontWeight: "600",
    letterSpacing: "0.02em",
  });
  const { drifts } = run(
    [body],
    [
      v("--font-body", '"Inter", sans-serif'),
      v("--font-weight-body", "bold"),
      v("--tracking-body", "0.32px"),
      v("--text-body", "1rem"),
    ],
  );
  assert.deepEqual(drifts, [
    {
      token: "typography.body.fontWeight",
      designValue: "600",
      cssVar: "--font-weight-body",
      liveValue: "bold",
      frames: ["f1"],
    },
  ]);
  // `bolder` isn't a number, so it's never reported; `normal` letter spacing is 0.
  const other = run(
    [typography("typography.body", { fontWeight: "400", letterSpacing: "0px" })],
    [v("--font-weight-body", "bolder"), v("--tracking-body", "normal")],
  );
  assert.deepEqual(other.drifts, []);
});

test("a unitless line height on either side is multiplied by the level's font size", () => {
  const level = typography("typography.body", { fontSize: "16px", lineHeight: "1.5" });
  assert.deepEqual(run([level], [v("--leading-body", "24px")]).drifts, []);
  assert.equal(
    run([level], [v("--leading-body", "1.25")]).drifts[0]?.token,
    "typography.body.lineHeight",
  );
  assert.deepEqual(
    run(
      [typography("typography.body", { fontSize: "16px", lineHeight: "24px" })],
      [v("--leading-body", "1.5")],
    ).drifts,
    [],
  );
});

test("a dark frame matches colors.dark.primary to --color-primary ahead of colors.primary; a light frame doesn't", () => {
  const tokens = [color("colors.primary", "#1a1c1e"), color("colors.dark.primary", "#f5f5f5")];
  const vars = [v("--color-primary", "#f5f5f5")];
  assert.deepEqual(run(tokens, vars, { scheme: "dark" }).drifts, []);
  const light = run(tokens, vars, { scheme: "light" });
  assert.deepEqual(
    light.drifts.map((drift) => [drift.token, drift.cssVar]),
    [["colors.primary", "--color-primary"]],
  );
  // In light, colors.dark.primary has only its exported name, which the page doesn't define.
  assert.deepEqual(light.unused, ["colors.dark.primary"]);
  // The exported group name is always matched directly.
  const direct = run(tokens, [v("--color-dark-primary", "#000000")], { scheme: "light" });
  assert.deepEqual(
    direct.drifts.map((drift) => drift.cssVar),
    ["--color-dark-primary"],
  );
});

test("rounded.md 8px against --radius-md 0.5rem on a 16px root is no drift; on a 10px root it is", () => {
  const tokens = [dimension("rounded.md", "8px")];
  assert.deepEqual(run(tokens, [v("--radius-md", "0.5rem")]).drifts, []);
  assert.equal(run(tokens, [v("--radius-md", "0.5rem")], { rootFontSize: 10 }).drifts.length, 1);
  // A rem token on the design side is taken against the same root.
  assert.deepEqual(
    run([dimension("spacing.md", "1rem")], [v("--spacing-md", "10px")], { rootFontSize: 10 })
      .drifts,
    [],
  );
});

test("--radius alone matches no token; a calc() variable is never a drift", () => {
  assert.deepEqual(run([dimension("rounded.md", "8px")], [v("--radius", "0.25rem")]), {
    drifts: [],
    unused: ["rounded.md"],
  });
  assert.deepEqual(
    run([dimension("spacing.md", "16px")], [v("--spacing-md", "calc(1rem + 4px)")]),
    { drifts: [], unused: [] },
  );
  assert.deepEqual(
    run([color("colors.primary", "#1a1c1e")], [v("--color-primary", "var(--brand)")]),
    { drifts: [], unused: [] },
  );
});

test("a token with none of its names on the page is listed as unused, by its path", () => {
  const result = run(
    [
      color("colors.primary", "#1a1c1e"),
      color("colors.secondary", "#6c7278"),
      dimension("spacing.md", "16px"),
      typography("typography.body", { fontSize: "16px", fontWeight: "400" }),
    ],
    [v("--color-primary", "#1a1c1e")],
  );
  assert.deepEqual(result, {
    drifts: [],
    unused: ["colors.secondary", "spacing.md", "typography.body"],
  });
});

test("mergeDrifts joins frames by token and variable and keeps at most 40", () => {
  const drift = (token: string, cssVar: string, frame: string): CodeDrift => ({
    token,
    designValue: "#000000",
    cssVar,
    liveValue: "#111111",
    frames: [frame],
  });
  const merged = mergeDrifts([
    [drift("colors.primary", "--color-primary", "a"), drift("colors.primary", "--primary", "a")],
    [
      drift("colors.primary", "--color-primary", "b"),
      drift("colors.primary", "--color-primary", "a"),
    ],
  ]);
  assert.deepEqual(
    merged.map((item) => [item.token, item.cssVar, item.frames]),
    [
      ["colors.primary", "--color-primary", ["a", "b"]],
      ["colors.primary", "--primary", ["a"]],
    ],
  );
  const many = mergeDrifts([
    Array.from({ length: 60 }, (_, index) => drift(`colors.c${index}`, `--color-c${index}`, "a")),
  ]);
  assert.equal(many.length, 40);
});

test("5a (S280): mergeDrifts keeps one row per live value, so two frames whose variable differs are two drifts with their own frames", () => {
  const drift = (liveValue: string, frame: string): CodeDrift => ({
    token: "colors.primary",
    designValue: "#000000",
    cssVar: "--color-primary",
    liveValue,
    frames: [frame],
  });
  const merged = mergeDrifts([
    [drift("#111111", "home")],
    [drift("#222222", "pricing")],
    [drift("#111111", "docs")],
  ]);
  assert.deepEqual(
    merged.map((item) => [item.liveValue, item.frames]),
    [
      ["#111111", ["home", "docs"]],
      ["#222222", ["pricing"]],
    ],
  );
});

test("a DESIGN.md token's name and value reach the drift single-line, with bidi overrides and line separators stripped (S11)", () => {
  const found = run(
    [{ path: "colors.pri\u202Emary", kind: "color", value: "#1a1c1e\u2028" }],
    [{ name: "--color-primary", value: "#1b1c1e" }],
  );
  assert.deepEqual(
    found.drifts.map((drift) => [drift.token, drift.designValue, drift.cssVar]),
    [["colors.primary", "#1a1c1e", "--color-primary"]],
  );
});
