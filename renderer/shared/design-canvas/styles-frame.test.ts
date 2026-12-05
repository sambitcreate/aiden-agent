// The Styles frame's view model (design mode v2 Phase 5b, S236, S237, S239).
// Every reply here is written by hand, and every expected value is worked
// out by hand from it: 1.5rem at 16px is 24px, `0.25rem` is 4px, and so on.

import assert from "node:assert/strict";
import test from "node:test";

import {
  cssVarSnapshot,
  drawnPx,
  safeStylesFontFamily,
  stylesModel,
  type StylesDesignSystemReply,
} from "./styles-frame.ts";

function reply(over: Partial<StylesDesignSystemReply> = {}): StylesDesignSystemReply {
  return { status: "ok", appRoot: "web", path: "web/DESIGN.md", hash: "h1", ...over };
}

test("colors.light.primary and colors.dark.primary pair in one row; colors.dark.accent alone leaves its light cell empty; colors.brand stays in the base grid in file order", () => {
  const model = stylesModel(
    reply({
      tokens: [
        { path: "colors.surface", kind: "color", value: "#F5F5F5" },
        { path: "colors.dark.accent", kind: "color", value: "#ff0000" },
        { path: "colors.dark.primary", kind: "color", value: "#ffffff" },
        { path: "colors.light.primary", kind: "color", value: "#000000" },
        { path: "colors.brand", kind: "color", value: "#1A1C1E" },
      ],
    }),
  );
  assert.deepEqual(model.colors.base, [
    { token: "colors.surface", hex: "#f5f5f5", alpha: false },
    { token: "colors.brand", hex: "#1a1c1e", alpha: false },
  ]);
  assert.deepEqual(model.colors.schemes, [
    { name: "accent", dark: { token: "colors.dark.accent", hex: "#ff0000", alpha: false } },
    {
      name: "primary",
      light: { token: "colors.light.primary", hex: "#000000", alpha: false },
      dark: { token: "colors.dark.primary", hex: "#ffffff", alpha: false },
    },
  ]);
});

test("a colour with alpha is marked; #zzzzzz isn't a swatch", () => {
  const model = stylesModel(
    reply({
      tokens: [
        { path: "colors.overlay", kind: "color", value: "#11223380" },
        { path: "colors.broken", kind: "value", value: "#zzzzzz" },
        { path: "colors.ink", kind: "color", value: "#112233" },
      ],
    }),
  );
  assert.deepEqual(model.colors.base, [
    { token: "colors.overlay", hex: "#11223380", alpha: true },
    { token: "colors.ink", hex: "#112233", alpha: false },
  ]);
  assert.deepEqual(model.colors.schemes, []);
});

test("typography parts give px for size, line height and letter spacing, with 1.5rem as 24px and a unitless line height of 1.5 on 16px as 24px", () => {
  const model = stylesModel(
    reply({
      tokens: [
        {
          path: "typography.heading",
          kind: "typography",
          value: "fontSize: 1.5rem; fontWeight: bold; lineHeight: 32px",
          parts: {
            fontSize: "1.5rem",
            fontWeight: "bold",
            lineHeight: "32px",
            letterSpacing: "-0.02em",
          },
        },
        {
          path: "typography.body",
          kind: "typography",
          value: "fontSize: 16px; lineHeight: 1.5",
          parts: { fontSize: "16px", lineHeight: "1.5" },
        },
      ],
    }),
  );
  assert.equal(model.type.length, 2);
  const [heading, body] = model.type;
  assert.equal(heading!.token, "typography.heading");
  assert.deepEqual(heading!.px, { size: 24, lineHeight: 32, letterSpacing: -0.48 });
  assert.equal(heading!.weight, "700");
  assert.equal(heading!.text, "fontSize: 1.5rem; fontWeight: bold; lineHeight: 32px");
  assert.equal(body!.token, "typography.body");
  assert.deepEqual(body!.px, { size: 16, lineHeight: 24 });
  assert.equal(body!.weight, undefined);
});

test("drawnPx clamps a 9999px size to 96, a -4px radius to 0 and a 900px spacing to 480, and keeps the text", () => {
  assert.equal(drawnPx("9999px", "size"), 96);
  assert.equal(drawnPx("2px", "size"), 6);
  assert.equal(drawnPx("-4px", "radius"), 0);
  assert.equal(drawnPx("100px", "radius"), 48);
  assert.equal(drawnPx("900px", "spacing"), 480);
  assert.equal(drawnPx("1.5rem", "spacing"), 24);
  assert.equal(drawnPx("2em", "radius"), 32);
  assert.equal(drawnPx("calc(4px + 1rem)", "spacing"), null);
  assert.equal(drawnPx("wide", "size"), null);

  const model = stylesModel(
    reply({
      tokens: [
        { path: "rounded.sm", kind: "dimension", value: "-4px" },
        { path: "rounded.lg", kind: "dimension", value: "0.75rem" },
        { path: "spacing.huge", kind: "dimension", value: "900px" },
        { path: "spacing.auto", kind: "value", value: "auto" },
        {
          path: "typography.display",
          kind: "typography",
          value: "fontSize: 9999px",
          parts: { fontSize: "9999px" },
        },
      ],
    }),
  );
  assert.deepEqual(model.rounded, [
    { token: "rounded.sm", px: 0, text: "-4px" },
    { token: "rounded.lg", px: 12, text: "0.75rem" },
  ]);
  assert.deepEqual(model.spacing, [
    { token: "spacing.huge", px: 480, text: "900px" },
    { token: "spacing.auto", px: null, text: "auto" },
  ]);
  assert.equal(model.type[0]!.px.size, 96);
  assert.equal(model.type[0]!.text, "fontSize: 9999px");
});

test("findings keep their severity, rule, path and message; an unknown severity is info", () => {
  const model = stylesModel(
    reply({
      findings: [
        {
          severity: "error",
          rule: "broken-ref",
          path: "components.button.textColor",
          message: "Reference {colors.missing} not found.",
        },
        { severity: "warning", message: "No Overview section." },
        { severity: "fatal", rule: "odd", message: "Something odd." },
      ],
    }),
  );
  assert.deepEqual(model.findings, [
    {
      severity: "error",
      rule: "broken-ref",
      path: "components.button.textColor",
      message: "Reference {colors.missing} not found.",
    },
    { severity: "warning", message: "No Overview section." },
    { severity: "info", rule: "odd", message: "Something odd." },
  ]);
});

test("a reply with no spacing tokens gives an empty spacing list, not a missing one", () => {
  const withColours = stylesModel(
    reply({ tokens: [{ path: "colors.ink", kind: "color", value: "#000" }] }),
  );
  assert.deepEqual(withColours.spacing, []);
  assert.deepEqual(withColours.rounded, []);

  const tooLarge = stylesModel({ status: "too-large", appRoot: "web", path: "web/DESIGN.md" });
  assert.deepEqual(tooLarge, {
    colors: { base: [], schemes: [] },
    type: [],
    rounded: [],
    spacing: [],
    components: [],
    componentRefs: [],
    prose: { overview: [], dosAndDonts: [] },
    findings: [],
  });
});

test("cssVarSnapshot classes colours and lengths, shows --spacing as spacing unit 4px, lists --font-sans as text, and counts weights and the rest as other", () => {
  const snapshot = cssVarSnapshot(
    [
      { name: "--color-primary", value: "#1A1C1E" },
      { name: "--background", value: "0 0% 100%" },
      { name: "--overlay", value: "#00000080" },
      { name: "--radius", value: "0.5rem" },
      { name: "--spacing", value: "0.25rem" },
      { name: "--text-lg", value: "1.125rem" },
      { name: "--font-sans", value: "Inter, sans-serif" },
      { name: "--font-weight-bold", value: "700" },
      { name: "--shadow-sm", value: "0 1px 2px rgb(0 0 0 / 5%)" },
      { name: "--ease-out", value: "cubic-bezier(0.4, 0, 0.2, 1)" },
    ],
    16,
  );
  assert.deepEqual(snapshot.colors, [
    { token: "--color-primary", hex: "#1a1c1e", alpha: false },
    { token: "--background", hex: "#ffffff", alpha: false },
    { token: "--overlay", hex: "#00000080", alpha: true },
  ]);
  assert.deepEqual(snapshot.lengths, [
    { name: "--radius", class: "radius", px: 8 },
    { name: "--text-lg", class: "fontSize", px: 18 },
    { name: "unit", class: "spacing", px: 4 },
  ]);
  assert.deepEqual(snapshot.fonts, [{ name: "--font-sans", text: "Inter" }]);
  assert.equal(snapshot.other, 3);
});

test("cssVarSnapshot takes rem at the page's root font size", () => {
  const snapshot = cssVarSnapshot(
    [
      { name: "--spacing", value: "0.25rem" },
      { name: "--radius-md", value: "1rem" },
    ],
    20,
  );
  assert.deepEqual(snapshot.lengths, [
    { name: "--radius-md", class: "radius", px: 20 },
    { name: "unit", class: "spacing", px: 5 },
  ]);
  assert.equal(snapshot.other, 0);
});

test('safeStylesFontFamily: Inter, sans-serif gives "Inter", sans-serif', () => {
  assert.deepEqual(safeStylesFontFamily("Inter, sans-serif"), {
    css: '"Inter", sans-serif',
    families: ["Inter", "sans-serif"],
  });
  assert.deepEqual(safeStylesFontFamily("  ui-monospace ,Menlo,monospace "), {
    css: 'ui-monospace, "Menlo", monospace',
    families: ["ui-monospace", "Menlo", "monospace"],
  });
  assert.deepEqual(safeStylesFontFamily("Noto Sans JP, system-ui"), {
    css: '"Noto Sans JP", system-ui',
    families: ["Noto Sans JP", "system-ui"],
  });
});

test("safeStylesFontFamily: 'Helvetica Neue' loses its quotes and is double-quoted", () => {
  assert.deepEqual(safeStylesFontFamily("'Helvetica Neue', Arial"), {
    css: '"Helvetica Neue", "Arial"',
    families: ["Helvetica Neue", "Arial"],
  });
  assert.deepEqual(safeStylesFontFamily('"SF Pro Text"'), {
    css: '"SF Pro Text"',
    families: ["SF Pro Text"],
  });
});

test("safeStylesFontFamily: x; color: red, 'x'; color: red; 'y', a{}, url(x), a backslash and a control character are each refused whole", () => {
  for (const hostile of [
    "x; color: red",
    "'x'; color: red; 'y'",
    "Inter, a{}",
    "url(x)",
    "Inter, a\\62 c",
    "Inter\u0007",
    "Inter\nserif",
    "a:b",
    "'Inter\"",
    '"Inter',
    "Inter'",
    "Inter, , serif",
    "Inter,",
    "",
    "'',serif",
    "Métro, sans-serif",
  ]) {
    assert.equal(safeStylesFontFamily(hostile), null, JSON.stringify(hostile));
  }
});

test("safeStylesFontFamily: nine families or 201 characters are refused", () => {
  assert.notEqual(safeStylesFontFamily("a, b, c, d, e, f, g, h"), null);
  assert.equal(safeStylesFontFamily("a, b, c, d, e, f, g, h, i"), null);
  const twoHundred = `${"A".repeat(99)}, ${"B".repeat(99)}`;
  assert.equal(twoHundred.length, 200);
  assert.notEqual(safeStylesFontFamily(twoHundred), null);
  assert.equal(safeStylesFontFamily(`${twoHundred}C`), null);
  assert.equal(safeStylesFontFamily("A".repeat(101)), null);
  assert.notEqual(safeStylesFontFamily("A".repeat(100)), null);
});

test("a typography level with no fontFamily is family none, drawn without a font note; a refused one is refused; a safe one is ok with its quoted first family", () => {
  const model = stylesModel(
    reply({
      tokens: [
        {
          path: "typography.caption",
          kind: "typography",
          value: "fontSize: 12px",
          parts: { fontSize: "12px" },
        },
        {
          path: "typography.evil",
          kind: "typography",
          value: "fontFamily: x; color: red",
          parts: { fontFamily: "x; color: red" },
        },
        {
          path: "typography.title",
          kind: "typography",
          value: "fontFamily: 'Helvetica Neue', serif",
          parts: { fontFamily: "'Helvetica Neue', serif" },
        },
      ],
    }),
  );
  assert.deepEqual(
    model.type.map((level) => [level.token, level.family]),
    [
      ["typography.caption", { status: "none" }],
      ["typography.evil", { status: "refused" }],
      [
        "typography.title",
        { status: "ok", css: '"Helvetica Neue", serif', first: "Helvetica Neue" },
      ],
    ],
  );
});

test("a component property kind unresolved shows its reference text and no swatch", () => {
  const model = stylesModel(
    reply({
      components: [
        {
          name: "button-primary",
          properties: [
            { name: "backgroundColor", kind: "color", value: "#1A1C1E" },
            { name: "textColor", kind: "unresolved", value: "{colors.missing}" },
            { name: "padding", kind: "dimension", value: "12px" },
          ],
        },
      ],
    }),
  );
  assert.deepEqual(model.components, [
    {
      name: "button-primary",
      properties: [
        { name: "backgroundColor", kind: "color", value: "#1A1C1E", hex: "#1a1c1e" },
        { name: "textColor", kind: "unresolved", value: "{colors.missing}" },
        { name: "padding", kind: "dimension", value: "12px" },
      ],
    },
  ]);
});

test("components and prose over the bounds are cut again, and fields that aren't text are dropped", () => {
  const longName = "n".repeat(1_000_000);
  const components = Array.from({ length: 41 }, (_, index) => ({
    name: index === 0 ? longName : `c${index}`,
    properties: Array.from({ length: 21 }, (_, p) => ({
      name: `p${p}`,
      kind: "value",
      value: "x",
    })),
  }));
  const hostile = reply({
    components: [
      ...components,
      { name: "late", properties: [] },
    ] as StylesDesignSystemReply["components"],
    prose: {
      overview: [
        ...Array.from({ length: 61 }, (_, index) => ({
          type: "p" as const,
          text: `para ${index}`,
        })),
      ],
      dosAndDonts: [
        { type: "li", text: "Do keep <script>alert(1)</script> as text" },
        { type: "img", text: "<img src=x onerror=alert(1)>" } as unknown as {
          type: "p";
          text: string;
        },
        { type: "p", text: 42 } as unknown as { type: "p"; text: string },
      ],
    },
  });
  const model = stylesModel(hostile);
  assert.equal(model.components.length, 40);
  assert.equal(model.components[0]!.name.length, 200);
  assert.equal(model.components[1]!.properties.length, 20);
  assert.equal(model.prose.overview.length, 60);
  assert.equal(model.prose.overview[59]!.text, "para 59");
  assert.deepEqual(model.prose.dosAndDonts, [
    { type: "li", text: "Do keep <script>alert(1)</script> as text" },
  ]);
});

test("a reply with no prose gives empty Overview and Do's and Don'ts lists", () => {
  const model = stylesModel(
    reply({ prose: { overview: [{ type: "p", text: "Calm and precise." }] } }),
  );
  assert.deepEqual(model.prose, {
    overview: [{ type: "p", text: "Calm and precise." }],
    dosAndDonts: [],
  });
});

test("6b componentRefs are re-bounded to 40 valid canvas files, valid exports, 3-state status, and deduped", () => {
  const hostile = reply({
    componentRefs: [
      {
        file: "src/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "button",
        status: "ok",
      },
      {
        file: "src/Button.canvas.tsx",
        exportName: "Primary",
        componentName: "dup",
        status: "missing",
      },
      { file: "../escape.canvas.tsx", status: "ok" },
      { file: "src/NotCanvas.tsx", status: "ok" },
      { file: "src/BadExport.canvas.tsx", exportName: "not valid!", status: "ok" },
      { file: "src/BadStatus.canvas.tsx", status: "broken" as never },
      ...Array.from({ length: 45 }, (_, i) => ({
        file: `src/C${i}.canvas.tsx`,
        componentName: "x".repeat(300),
        status: (i % 3 === 0 ? "ok" : i % 3 === 1 ? "missing" : "unreadable") as
          | "ok"
          | "missing"
          | "unreadable",
      })),
    ],
  });
  const model = stylesModel(hostile);
  assert.equal(model.componentRefs.length, 40);
  assert.deepEqual(model.componentRefs[0], {
    file: "src/Button.canvas.tsx",
    exportName: "Primary",
    componentName: "button",
    status: "ok",
  });
  assert.equal(model.componentRefs[1]!.componentName?.length, 200);
});
