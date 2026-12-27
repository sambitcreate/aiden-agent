import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  THEME_PRESETS,
  chatContentMaxWidth,
  colorContrastRatio,
  createDefaultAppearanceConfig,
  getPresetVariant,
  normalizeAppearanceConfig,
  parseAppearanceConfig,
  parseThemeVariantJson,
  resolveThemeTokens,
  serializeThemeVariant,
  themeVariantSafetyIssues,
  type AppearanceScheme,
  type ThemeVariantConfig,
} from "./appearance";

const NORMAL_TEXT_TOKENS = [
  "--text-secondary",
  "--text-tertiary",
  "--text-quaternary",
  "--syntax-comment",
  "--syntax-keyword",
  "--syntax-string",
  "--syntax-number",
  "--syntax-title",
  "--syntax-variable",
  "--support-red",
  "--support-green",
  "--support-warning",
  "--terminal-foreground",
  "--terminal-black",
  "--terminal-red",
  "--terminal-green",
  "--terminal-yellow",
  "--terminal-blue",
  "--terminal-magenta",
  "--terminal-cyan",
  "--terminal-white",
] as const;

function mixHexForContrastTest(from: string, to: string, amount: number): string {
  const channel = (value: string, offset: number) =>
    Number.parseInt(value.slice(offset, offset + 2), 16);
  const mixed = [1, 3, 5].map((offset) =>
    Math.round(channel(from, offset) + (channel(to, offset) - channel(from, offset)) * amount)
      .toString(16)
      .padStart(2, "0"),
  );
  return `#${mixed.join("")}`;
}

function compositeToken(base: string, overlay: string): string {
  const match = /^rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)\)$/.exec(overlay);
  assert.ok(match, `Expected an emitted alpha color, got ${overlay}`);
  const color = `#${match
    .slice(1, 4)
    .map((channel) => Number(channel).toString(16).padStart(2, "0"))
    .join("")}`;
  return mixHexForContrastTest(base, color, Number(match[4]));
}

function actualSurfaces(tokens: Record<string, string>): string[] {
  return [
    tokens["--theme-canvas"],
    tokens["--theme-sidebar"],
    tokens["--surface-popover"],
    compositeToken(tokens["--theme-canvas"], tokens["--surface-control"]),
    compositeToken(tokens["--theme-canvas"], tokens["--surface-list-selection"]),
    compositeToken(tokens["--surface-popover"], tokens["--surface-well"]),
  ];
}

test("colored status labels remain readable on their actual fills across presets and contrast settings", () => {
  for (const preset of THEME_PRESETS)
    for (const scheme of ["light", "dark"] as const) {
      for (const contrast of [0, getPresetVariant(preset.id, scheme).contrast, 100])
        for (const highContrast of [false, true]) {
          const tokens = resolveThemeTokens(
            { ...getPresetVariant(preset.id, scheme), contrast },
            scheme,
            highContrast,
          );
          for (const surface of actualSurfaces(tokens)) {
            for (const tone of ["accent", "red", "green", "warning"]) {
              const fill = compositeToken(surface, tokens[`--status-${tone}-surface`]);
              assert.ok(
                colorContrastRatio(tokens[`--status-${tone}`], fill) >= 4.75,
                `${preset.id}/${scheme}/${contrast}/${highContrast}: ${tone} on ${fill}`,
              );
            }
            assert.ok(colorContrastRatio(tokens["--text-quaternary"], surface) >= 4.75);
          }
          assert.equal(
            tokens["--focus-ring"],
            tokens["--text-primary"],
            "keyboard focus is neutral",
          );
          assert.notEqual(
            tokens["--status-green"],
            tokens["--status-red"],
            "statuses keep distinct colors",
          );
        }
    }
});

function hexHue(hex: string): number {
  const [red, green, blue] = [1, 3, 5].map(
    (offset) => Number.parseInt(hex.slice(offset, offset + 2), 16) / 255,
  );
  const max = Math.max(red, green, blue);
  const delta = max - Math.min(red, green, blue);
  if (delta === 0) return 0;
  const sector =
    max === red
      ? ((green - blue) / delta) % 6
      : max === green
        ? (blue - red) / delta + 2
        : (red - green) / delta + 4;
  return (sector * 60 + 360) % 360;
}

function eachThemeSetting(
  run: (tokens: Record<string, string>, label: string, scheme: AppearanceScheme) => void,
): void {
  for (const preset of THEME_PRESETS)
    for (const scheme of ["light", "dark"] as const) {
      for (const contrast of [0, getPresetVariant(preset.id, scheme).contrast, 100])
        for (const highContrast of [false, true]) {
          const tokens = resolveThemeTokens(
            { ...getPresetVariant(preset.id, scheme), contrast },
            scheme,
            highContrast,
          );
          run(tokens, `${preset.id}/${scheme}/${contrast}/${highContrast}`, scheme);
        }
    }
}

test("solid accent and danger fills carry WCAG AA content in every state", () => {
  eachThemeSetting((tokens, label) => {
    for (const role of ["accent", "danger"] as const) {
      for (const state of ["", "-hover", "-active"]) {
        assert.ok(
          colorContrastRatio(
            tokens[`--fill-${role}${state}`],
            tokens[`--fill-${role}-foreground`],
          ) >= 4.5,
          `${label}: --fill-${role}${state}`,
        );
      }
      // Hover and press must stay visible, even on a pure black or white fill.
      assert.notEqual(
        tokens[`--fill-${role}-hover`],
        tokens[`--fill-${role}`],
        `${label}: ${role} hover`,
      );
      assert.notEqual(
        tokens[`--fill-${role}-active`],
        tokens[`--fill-${role}-hover`],
        `${label}: ${role} active`,
      );
    }
  });
});

test("dark themes put white content on a deepened fill that keeps the theme hue", () => {
  for (const preset of THEME_PRESETS) {
    const tokens = resolveThemeTokens(getPresetVariant(preset.id, "dark"), "dark");
    assert.equal(tokens["--fill-danger-foreground"], "#FFFFFF", `${preset.id} danger`);
    assert.ok(
      Math.abs(hexHue(tokens["--fill-danger"]) - hexHue(preset.dark.danger)) < 3,
      `${preset.id} danger hue`,
    );
    if (preset.id === "monochrome") continue;
    assert.equal(tokens["--fill-accent-foreground"], "#FFFFFF", `${preset.id} accent`);
    assert.ok(
      Math.abs(hexHue(tokens["--fill-accent"]) - hexHue(preset.dark.accent)) < 3,
      `${preset.id} accent hue`,
    );
  }
  // A white accent cannot deepen without turning grey, so it keeps black content.
  const monochrome = resolveThemeTokens(getPresetVariant("monochrome", "dark"), "dark");
  assert.equal(monochrome["--fill-accent"], "#FFFFFF");
  assert.equal(monochrome["--fill-accent-foreground"], "#000000");
  const yellow = resolveThemeTokens(
    { ...getPresetVariant("aiden", "dark"), preset: "custom", accent: "#FFE14D" },
    "dark",
  );
  assert.ok(colorContrastRatio(yellow["--fill-accent"], yellow["--fill-accent-foreground"]) >= 4.5);
});

test("light themes keep their existing accent fill and white control text", () => {
  for (const preset of THEME_PRESETS) {
    const tokens = resolveThemeTokens(getPresetVariant(preset.id, "light"), "light");
    assert.equal(tokens["--fill-accent"], tokens["--accent"], preset.id);
    assert.equal(tokens["--fill-accent-foreground"], tokens["--accent-foreground"], preset.id);
    assert.equal(tokens["--fill-danger"], tokens["--support-red"], preset.id);
    assert.equal(tokens["--fill-danger-foreground"], "#FFFFFF", preset.id);
  }
});

test("text stays readable on hovered and selected rows in the sidebar and menus", () => {
  eachThemeSetting((tokens, label) => {
    const rows = [tokens["--theme-sidebar"], tokens["--surface-popover"]].flatMap((surface) => [
      compositeToken(surface, tokens["--surface-list-hover"]),
      compositeToken(surface, tokens["--surface-list-selection"]),
    ]);
    for (const row of rows) {
      for (const role of [
        "--text-secondary",
        "--text-tertiary",
        "--text-quaternary",
        "--accent-text",
        "--support-red",
        "--support-green",
        "--support-warning",
      ]) {
        assert.ok(colorContrastRatio(tokens[role], row) >= 4.5, `${label}: ${role} on ${row}`);
      }
      assert.ok(
        colorContrastRatio(tokens["--toolbar-icon"], row) >= 3,
        `${label}: toolbar icon on ${row}`,
      );
    }
  });
});

test("the shared mobile appearance fixture exactly matches Electron presets", () => {
  const fixture = JSON.parse(
    readFileSync(new URL("../../protocol/aiden-appearance-v1.json", import.meta.url), "utf8"),
  ) as { version: number; presets: typeof THEME_PRESETS };
  assert.equal(fixture.version, 1);
  assert.deepEqual(fixture.presets, THEME_PRESETS);
});

function assertSemanticContrast(
  variant: ThemeVariantConfig,
  scheme: AppearanceScheme,
  label: string,
  minimumTextRatio = 4.5,
  includeCompositeSurfaces = false,
): void {
  const tokens = resolveThemeTokens(variant, scheme);
  const surfaces = [
    tokens["--theme-canvas"],
    tokens["--theme-sidebar"],
    tokens["--surface-popover"],
  ] as const;
  const compositeSurfaces = actualSurfaces(tokens).slice(3);
  for (const role of NORMAL_TEXT_TOKENS) {
    const requiredRatio = role === "--terminal-foreground" ? 4.5 : minimumTextRatio;
    const evaluatedSurfaces =
      role === "--terminal-foreground" || !includeCompositeSurfaces
        ? surfaces
        : [...surfaces, ...compositeSurfaces];
    for (const surface of evaluatedSurfaces) {
      assert.ok(
        colorContrastRatio(tokens[role], surface) >= requiredRatio,
        `${label} ${role} remains readable at ${requiredRatio}:1 on ${surface}`,
      );
    }
  }
  for (const support of ["red", "green", "warning"] as const) {
    assert.ok(
      colorContrastRatio(
        tokens[`--support-${support}`],
        tokens[`--support-${support}-foreground`],
      ) >= 4.5,
      `${label} ${support} fill has readable content`,
    );
  }
  for (const state of ["--accent", "--accent-hover", "--accent-active"] as const) {
    assert.ok(
      colorContrastRatio(tokens[state], tokens["--accent-foreground"]) >= 4.5,
      `${label} ${state} has readable control content`,
    );
  }
  for (const surface of surfaces) {
    assert.ok(
      colorContrastRatio(tokens["--toolbar-icon"], surface) >= 3,
      `${label} toolbar icon remains visible on ${surface}`,
    );
    assert.ok(
      colorContrastRatio(tokens["--focus-ring"], surface) >= 3,
      `${label} focus ring remains visible on ${surface}`,
    );
  }
}

test("the built-in theme pairs remain readable and avoid black dark canvases", () => {
  for (const preset of THEME_PRESETS) {
    assert.ok(
      colorContrastRatio(preset.light.canvas, preset.light.foreground) >= 7,
      `${preset.label} light contrast`,
    );
    assert.ok(
      colorContrastRatio(preset.dark.canvas, preset.dark.foreground) >= 7,
      `${preset.label} dark contrast`,
    );
    assert.notEqual(preset.dark.canvas, "#000000");
    assert.notEqual(preset.dark.raised, "#000000");
    for (const surface of ["canvas", "sidebar", "raised"] as const) {
      assert.ok(
        colorContrastRatio(preset.light.accent, preset.light[surface]) >= 4.5,
        `${preset.label} light accent contrast on ${surface}`,
      );
      assert.ok(
        colorContrastRatio(preset.dark.accent, preset.dark[surface]) >= 4.5,
        `${preset.label} dark accent contrast on ${surface}`,
      );
    }
    assert.deepEqual(themeVariantSafetyIssues(getPresetVariant(preset.id, "light"), "light"), []);
    assert.deepEqual(themeVariantSafetyIssues(getPresetVariant(preset.id, "dark"), "dark"), []);
  }
  assert.equal(THEME_PRESETS[0].dark.canvas, "#181B21");
});

test("built-in themes keep light neutrals softer and dark neutrals calmer", () => {
  const foregrounds = {
    aiden: { light: "#3D3F41", dark: "#D1D4DA" },
    slate: { light: "#3A434E", dark: "#D1D6DE" },
    berry: { light: "#443F4A", dark: "#D5CFD6" },
    moss: { light: "#3F4943", dark: "#D1D6D3" },
    paper: { light: "#373329", dark: "#F5F4F1" },
    calm: { light: "#373329", dark: "#F5F4F1" },
    graphite: { light: "#38383B", dark: "#D4D4D8" },
    dusk: { light: "#37423F", dark: "#CFE0DD" },
    midnight: { light: "#38405A", dark: "#D2D8E6" },
    monochrome: { light: "#000000", dark: "#FFFFFF" },
  } as const;
  const darkAccents = {
    aiden: "#3E97F6",
    slate: "#21A9BE",
    berry: "#E8629F",
    moss: "#42B596",
    paper: "#C9A97C",
    calm: "#D9A86C",
    graphite: "#A1A1AA",
    dusk: "#2DD4BF",
    midnight: "#7FA0F0",
    monochrome: "#FFFFFF",
  } as const;

  for (const preset of THEME_PRESETS) {
    const expected = foregrounds[preset.id];
    assert.equal(preset.light.foreground, expected.light, `${preset.label} light foreground`);
    assert.equal(preset.dark.foreground, expected.dark, `${preset.label} dark foreground`);
    assert.equal(preset.dark.accent, darkAccents[preset.id], `${preset.label} dark accent`);
  }

  const light = resolveThemeTokens(getPresetVariant("aiden", "light"), "light");
  const dark = resolveThemeTokens(getPresetVariant("aiden", "dark"), "dark");
  assert.equal(light["--text-primary"], "#3D3F41");
  assert.equal(light["--text-secondary"], "#535862");
  assert.equal(light["--text-quaternary"], "#5C626F");
  assert.equal(light["--surface-control"], "rgb(61 63 65 / 0.084)");
  assert.equal(dark["--text-primary"], "#D1D4DA");
  assert.equal(dark["--text-secondary"], "#B0B7C0");
  assert.equal(dark["--text-quaternary"], "#A3ACB6");
  assert.equal(dark["--surface-control"], "rgb(209 212 218 / 0.094)");
  assert.equal(dark["--accent"], "#3E97F6");
});

test("monochrome inverts accent control text and keeps status hues distinct from its neutral accent", () => {
  const light = resolveThemeTokens(getPresetVariant("monochrome", "light"), "light");
  const dark = resolveThemeTokens(getPresetVariant("monochrome", "dark"), "dark");
  // A black accent carries white control text; a white accent carries black.
  assert.equal(light["--accent"], "#000000");
  assert.equal(light["--accent-foreground"], "#FFFFFF");
  assert.equal(dark["--accent"], "#FFFFFF");
  assert.equal(dark["--accent-foreground"], "#000000");
  for (const tokens of [light, dark]) {
    for (const tone of ["--support-red", "--support-green", "--support-warning"] as const) {
      assert.notEqual(tokens[tone], tokens["--accent"], `${tone} stays chromatic`);
      assert.notEqual(tokens[tone], tokens["--text-primary"], `${tone} is not collapsed to text`);
    }
  }
});

test("paper and calm share warm neutrals but remain visually distinct", () => {
  const paper = THEME_PRESETS.find((preset) => preset.id === "paper")!;
  const calm = THEME_PRESETS.find((preset) => preset.id === "calm")!;
  for (const scheme of ["light", "dark"] as const) {
    assert.notEqual(paper[scheme].canvas, calm[scheme].canvas, `${scheme} canvases differ`);
    assert.notEqual(paper[scheme].sidebar, calm[scheme].sidebar, `${scheme} sidebars differ`);
    assert.notEqual(paper[scheme].accent, calm[scheme].accent, `${scheme} accents differ`);
  }
  // Paper is the crisper, lighter light theme.
  assert.ok(
    colorContrastRatio(paper.light.canvas, "#000000") >
      colorContrastRatio(calm.light.canvas, "#000000"),
    "paper light canvas is lighter than calm",
  );
});

test("every built-in theme keeps semantic foregrounds above 4.75 on base and composite surfaces", () => {
  for (const preset of THEME_PRESETS) {
    assertSemanticContrast(
      getPresetVariant(preset.id, "light"),
      "light",
      `${preset.label} light`,
      4.75,
      true,
    );
    assertSemanticContrast(
      getPresetVariant(preset.id, "dark"),
      "dark",
      `${preset.label} dark`,
      4.75,
      true,
    );
  }
});

test("custom themes clash-correct semantic colors without rejecting safe primitives", () => {
  const collision = {
    ...getPresetVariant("aiden", "dark"),
    preset: "custom" as const,
    background: "#FF5E57",
    foreground: "#000000",
    accent: "#000000",
  };
  assert.deepEqual(themeVariantSafetyIssues(collision, "dark"), []);
  assertSemanticContrast(collision, "dark", "danger-collision custom dark");

  const boundaryAccent = {
    ...getPresetVariant("aiden", "light"),
    preset: "custom" as const,
    background: "#FFFFFF",
    foreground: "#000000",
    accent: "#6E6E6E",
  };
  assert.deepEqual(themeVariantSafetyIssues(boundaryAccent, "light"), []);
  assertSemanticContrast(boundaryAccent, "light", "boundary-accent custom light");

  const toolbarCollision = {
    ...getPresetVariant("aiden", "light"),
    preset: "custom" as const,
    background: "#7B7B7B",
    foreground: "#000000",
    accent: "#000000",
    contrast: 0,
  };
  assert.deepEqual(themeVariantSafetyIssues(toolbarCollision, "light"), []);
  assertSemanticContrast(toolbarCollision, "light", "toolbar-collision custom light");

  const sidebarCollision = {
    ...getPresetVariant("aiden", "light"),
    preset: "custom" as const,
    background: "#FFFFFF",
    foreground: "#767676",
    accent: "#000000",
    contrast: 100,
  };
  assert.match(
    themeVariantSafetyIssues(sidebarCollision, "light").join(" "),
    /foreground needs at least 4\.5:1 contrast against its surfaces/i,
  );
});

test("appearance normalization refreshes named presets without overwriting custom themes", () => {
  const stale = createDefaultAppearanceConfig();
  stale.light = {
    ...getPresetVariant("slate", "light"),
    accent: "#087F8C",
  };
  stale.dark = {
    ...getPresetVariant("aiden", "dark"),
    accent: "#0A84FF",
    background: "#0E1116",
  };

  const normalized = normalizeAppearanceConfig(stale);
  assert.deepEqual(normalized.light, getPresetVariant("slate", "light"));
  assert.deepEqual(normalized.dark, getPresetVariant("aiden", "dark"));

  const custom = {
    ...getPresetVariant("aiden", "dark"),
    preset: "custom" as const,
    accent: "#A18FFF",
    background: "#20242C",
  };
  assert.deepEqual(normalizeAppearanceConfig({ dark: custom }).dark, custom);
});

test("appearance normalization safely clamps user-controlled values", () => {
  const normalized = normalizeAppearanceConfig({
    mode: "dark",
    light: { contrast: -12 },
    dark: { contrast: 112, accent: "not-a-color" },
    uiFontSize: 99,
    codeFontSize: 1,
    reduceMotion: "always",
  });
  assert.equal(normalized.mode, "dark");
  assert.equal(normalized.light.contrast, 0);
  assert.equal(normalized.dark.contrast, 100);
  assert.equal(normalized.dark.accent, "#3E97F6");
  assert.equal(normalized.uiFontSize, 18);
  assert.equal(normalized.codeFontSize, 10);
  assert.equal(normalized.reduceMotion, "system");
  assert.equal(createDefaultAppearanceConfig().diffMarkers, "symbols");
  assert.equal(normalizeAppearanceConfig({}).diffMarkers, "symbols");
});

test("composer context auto-hide defaults on and preserves explicit saved preferences", () => {
  assert.equal(createDefaultAppearanceConfig().autoHideComposerContext, true);
  assert.equal(normalizeAppearanceConfig({}).autoHideComposerContext, true);
  assert.equal(
    normalizeAppearanceConfig({ autoHideComposerContext: "false" }).autoHideComposerContext,
    true,
  );
  for (const enabled of [false, true]) {
    const stored = { ...createDefaultAppearanceConfig(), autoHideComposerContext: enabled };
    assert.equal(
      parseAppearanceConfig(JSON.parse(JSON.stringify(stored))).autoHideComposerContext,
      enabled,
    );
  }
  const legacy: Record<string, unknown> = { ...createDefaultAppearanceConfig() };
  delete legacy.autoHideComposerContext;
  assert.equal(parseAppearanceConfig(legacy).autoHideComposerContext, true);
  assert.throws(
    () => parseAppearanceConfig({ ...legacy, autoHideComposerContext: "yes" }),
    /boolean/u,
  );
});

test("inline visuals default to automatic, migrate legacy settings, and reject unknown modes", () => {
  assert.equal(createDefaultAppearanceConfig().inlineVisuals, "automatic");
  const legacy: Record<string, unknown> = { ...createDefaultAppearanceConfig() };
  delete legacy.inlineVisuals;
  assert.equal(parseAppearanceConfig(legacy).inlineVisuals, "automatic");
  for (const inlineVisuals of ["automatic", "on_request", "off"] as const) {
    const stored = { ...createDefaultAppearanceConfig(), inlineVisuals };
    assert.equal(
      parseAppearanceConfig(JSON.parse(JSON.stringify(stored))).inlineVisuals,
      inlineVisuals,
    );
  }
  assert.equal(
    normalizeAppearanceConfig({ inlineVisuals: "sometimes" }).inlineVisuals,
    "automatic",
  );
  assert.equal(normalizeAppearanceConfig({ inlineVisuals: "off" }).inlineVisuals, "off");
  assert.throws(
    () => parseAppearanceConfig({ ...legacy, inlineVisuals: "sometimes" }),
    /inline visuals/i,
  );
});

test("the Linux title bar preference defaults to automatic, migrates legacy settings, and rejects unknown values", () => {
  assert.equal(createDefaultAppearanceConfig().linuxTitleBar, "auto");
  const legacy: Record<string, unknown> = { ...createDefaultAppearanceConfig() };
  delete legacy.linuxTitleBar;
  assert.equal(parseAppearanceConfig(legacy).linuxTitleBar, "auto");
  for (const linuxTitleBar of ["auto", "aiden", "system"] as const) {
    const stored = { ...createDefaultAppearanceConfig(), linuxTitleBar };
    assert.equal(
      parseAppearanceConfig(JSON.parse(JSON.stringify(stored))).linuxTitleBar,
      linuxTitleBar,
    );
  }
  assert.equal(normalizeAppearanceConfig({ linuxTitleBar: "native" }).linuxTitleBar, "auto");
  assert.throws(() => parseAppearanceConfig({ ...legacy, linuxTitleBar: "native" }), /title bar/i);
});

test("chat width defaults to the original column, migrates legacy settings, and rejects unknown widths", () => {
  // Existing users keep the 52rem column they had before the preference existed.
  assert.equal(createDefaultAppearanceConfig().chatWidth, "default");
  assert.equal(chatContentMaxWidth(createDefaultAppearanceConfig().chatWidth), "52rem");

  const legacy: Record<string, unknown> = { ...createDefaultAppearanceConfig() };
  delete legacy.chatWidth;
  assert.equal(parseAppearanceConfig(legacy).chatWidth, "default");

  for (const chatWidth of ["narrow", "wide", "full"] as const) {
    const stored = { ...createDefaultAppearanceConfig(), chatWidth };
    assert.equal(parseAppearanceConfig(JSON.parse(JSON.stringify(stored))).chatWidth, chatWidth);
  }

  const rem = (value: string) => Number.parseFloat(value);
  assert.ok(rem(chatContentMaxWidth("narrow")) < rem(chatContentMaxWidth("default")));
  assert.ok(rem(chatContentMaxWidth("default")) < rem(chatContentMaxWidth("wide")));
  assert.equal(chatContentMaxWidth("full"), "none");

  assert.equal(normalizeAppearanceConfig({ chatWidth: "huge" }).chatWidth, "default");
  assert.throws(() => parseAppearanceConfig({ ...legacy, chatWidth: "huge" }), /chat width/i);
  assert.throws(() => parseAppearanceConfig({ ...legacy, chatWidth: 900 }), /chat width/i);
});

test("the shared focus treatment separates text entry from non-text keyboard focus", () => {
  const styles = readFileSync(new URL("../styles.css", import.meta.url), "utf8");
  const ui = [
    readFileSync(new URL("../components/ui-core.tsx", import.meta.url), "utf8"),
    readFileSync(new URL("../components/ui-form.tsx", import.meta.url), "utf8"),
  ].join("\n");
  assert.match(
    styles,
    /:root\s+:where\(\s*input:not\(\[type="range"\]\):not\(\[type="color"\]\):not\(\[type="checkbox"\]\):not\(\[type="radio"\]\),\s*textarea\s*\):focus-visible\s*\{\s*outline: none !important;\s*\}/u,
  );
  assert.match(
    styles,
    /:root\s+:where\(\s*button,[^}]*input\[type="range"\],\s*input\[type="color"\],\s*input\[type="checkbox"\],\s*input\[type="radio"\][^}]*\):focus-visible\s*\{\s*outline: 2px solid var\(--focus-ring\) !important;\s*outline-offset: var\(--keyboard-focus-offset, 2px\) !important;/u,
  );
  assert.doesNotMatch(styles, /:root :where\(\*\):focus/u);
  assert.match(styles, /--color-support-red-foreground: var\(--support-red-foreground\);/u);
  assert.match(styles, /--color-support-green-foreground: var\(--support-green-foreground\);/u);
  assert.match(styles, /--color-support-warning-foreground: var\(--support-warning-foreground\);/u);
  assert.match(
    ui,
    /bg-fill-danger text-fill-danger-foreground[\s\S]*?hover:bg-fill-danger-hover[\s\S]*?active:bg-fill-danger-active[\s\S]*?focus-visible:bg-fill-danger-hover/u,
  );
  assert.match(
    ui,
    /SwitchPrimitive\.Root[\s\S]*inline-flex h-6 w-10 shrink-0 items-center overflow-visible[\s\S]*SwitchPrimitive\.Thumb className="[^"]*pointer-events-none[^"]*bg-white[^"]*data-\[state=checked\]:bg-fill-accent-foreground[^"]*"/u,
  );
});

test("audited UI components retain semantic typography, radii, colors, and radio selection", () => {
  const readRenderer = (relativePath: string) =>
    readFileSync(new URL(`../${relativePath}`, import.meta.url), "utf8");
  const typographySources = [
    "components/agent-model-popover.tsx",
    "components/model-list-panel.tsx",
    "components/review-panel.tsx",
    "components/onboarding-flow.tsx",
    "components/ui-core.tsx",
    "components/ui-form.tsx",
    "components/ui-overlays.tsx",
    "components/ui-overlay-core.tsx",
    "components/ui-split-view.tsx",
    "components/ui-scroll-area.tsx",
    "components/ui-command.tsx",
    "components/ui-toast.tsx",
    "components/settings/provider-model-visibility.tsx",
  ].map(readRenderer);
  const radiusSources = [
    "components/ask-user-question-composer.tsx",
    "components/btw-card.tsx",
    "components/command-palette.tsx",
    "components/composer-slash-palette.tsx",
    "components/environment-panel.tsx",
    "components/environment-panel-surface.tsx",
    "components/review-panel.tsx",
    "components/terminal-drawer.tsx",
    "components/ui-core.tsx",
    "components/ui-form.tsx",
    "components/ui-overlays.tsx",
    "components/ui-overlay-core.tsx",
    "components/ui-split-view.tsx",
    "components/ui-scroll-area.tsx",
    "components/ui-command.tsx",
    "components/ui-toast.tsx",
    "components/usage/profile-share-card.tsx",
  ].map(readRenderer);
  const geminiVoice = readRenderer("components/settings/gemini-voice-setup-dialog.tsx");
  const modelManager = readRenderer("components/settings/model-manager-view.tsx");
  const styles = readRenderer("styles.css");
  const settingsStyles = readRenderer("main/settings/settings.css");
  const previewStyles = settingsStyles.slice(
    settingsStyles.indexOf(".appearance-mode-preview {"),
    settingsStyles.indexOf(".appearance-theme-grid {"),
  );

  for (const source of typographySources) {
    assert.doesNotMatch(source, /(?:^|[\s"'`])text-(?:xs|sm)(?=[\s"'`]|$)/u);
    assert.doesNotMatch(source, /text-\[(?:10px|11px|12px|13px|14px|20px)\]/u);
  }
  for (const source of radiusSources) {
    assert.doesNotMatch(source, /rounded-\[(?:9px|10px|11px|18px|22px|24px)\]/u);
  }
  assert.match(styles, /--radius-menu: 8px;/u);
  assert.match(styles, /--radius-sheet: 24px;/u);
  assert.doesNotMatch(previewStyles, /#[0-9a-f]{3,8}\b/iu);
  assert.match(styles, /scrollbar-gutter: stable;/u);
  assert.match(geminiVoice, /<RadioGroupItem/u);
  assert.match(geminiVoice, /selected \? "bg-list-selection"/u);
  assert.doesNotMatch(geminiVoice, /border-accent|has-\[:focus-visible\]/u);
  assert.match(modelManager, /settings-card[\s\S]*?active && "bg-list-selection"/u);
  assert.doesNotMatch(modelManager, /active \? "border-accent"/u);
});

test("strict appearance parsing rejects incomplete and unsafe IPC payloads", () => {
  assert.throws(() => parseAppearanceConfig({ mode: "dark" }), /incomplete/i);
  const invalid = createDefaultAppearanceConfig();
  invalid.dark.background = "black";
  assert.throws(() => parseAppearanceConfig(invalid), /background color/i);
  const unsupported = createDefaultAppearanceConfig();
  unsupported.dark.preset = "solarized" as never;
  assert.throws(() => parseAppearanceConfig(unsupported), /unsupported preset/i);
  const wrongToggle = { ...createDefaultAppearanceConfig(), pointerCursors: "yes" };
  assert.throws(() => parseAppearanceConfig(wrongToggle), /boolean/i);
  const unreadable = createDefaultAppearanceConfig();
  unreadable.light.preset = "custom";
  unreadable.light.foreground = unreadable.light.background;
  assert.throws(() => parseAppearanceConfig(unreadable), /4\.5:1 contrast/i);

  const unreadablePopover = createDefaultAppearanceConfig();
  unreadablePopover.light = {
    ...unreadablePopover.light,
    preset: "custom",
    background: "#767676",
    foreground: "#FFFFFF",
    accent: "#000000",
  };
  assert.throws(
    () => parseAppearanceConfig(unreadablePopover),
    /foreground needs at least 4\.5:1 contrast against its surfaces/i,
  );
});

test("per-scheme theme JSON round-trips without losing editable fields", () => {
  const original = {
    ...getPresetVariant("berry", "dark"),
    preset: "custom" as const,
    accent: "#A18FFF",
    contrast: 73,
    translucentSidebar: false,
  };
  const parsed = parseThemeVariantJson(serializeThemeVariant(original, "dark"), "dark");
  assert.deepEqual(parsed, original);
  assert.throws(
    () => parseThemeVariantJson(serializeThemeVariant(original, "dark"), "light"),
    /not a light theme/i,
  );
  assert.throws(
    () =>
      parseThemeVariantJson(
        JSON.stringify({ version: 2, scheme: "dark", theme: original }),
        "dark",
      ),
    /unsupported version/i,
  );
  assert.throws(
    () =>
      parseThemeVariantJson(
        JSON.stringify({ accent: "#7C5CFC", background: "#20242C", foreground: "#FFFFFF" }),
        "dark",
      ),
    /font selection/i,
  );

  const mismatchedPreset = { ...getPresetVariant("aiden", "dark"), accent: "#A18FFF" };
  assert.equal(parseThemeVariantJson(JSON.stringify(mismatchedPreset), "dark").preset, "custom");
});

test("resolved dark tokens use the selected graphite canvas and accent", () => {
  const variant = {
    ...getPresetVariant("aiden", "dark"),
    background: "#20242C",
    accent: "#7C5CFC",
    preset: "custom" as const,
  };
  const tokens = resolveThemeTokens(variant, "dark");
  assert.equal(tokens["--accent"], "#7C5CFC");
  assert.ok(colorContrastRatio(tokens["--accent"], tokens["--accent-foreground"]) >= 4.5);
  assert.match(tokens["--surface-background"], /^rgb\(32 36 44/);
  assert.equal(tokens["--surface-background"], "rgb(32 36 44 / 1.000)");
  assert.equal(tokens["--surface-context-bar"], "rgb(41 45 53 / 0.800)");
  assert.notEqual(tokens["--surface-popover"], "#000000");

  const solidTokens = resolveThemeTokens({ ...variant, translucentSidebar: false }, "dark");
  assert.equal(solidTokens["--surface-sidebar"], "rgb(41 45 53 / 1.000)");
  assert.match(solidTokens["--window-gradient-start"], /\/ 1\.000\)$/);
  assert.match(solidTokens["--window-gradient-end"], /\/ 1\.000\)$/);
});

test("composer context surfaces keep the darker theme tint at eighty percent opacity", () => {
  const light = resolveThemeTokens(getPresetVariant("slate", "light"), "light");
  const dark = resolveThemeTokens(getPresetVariant("aiden", "dark"), "dark");

  assert.equal(light["--surface-context-bar"], "rgb(230 235 242 / 0.800)");
  assert.equal(dark["--surface-context-bar"], "rgb(32 36 44 / 0.800)");
});

test("unsafe custom theme drafts report recovery guidance", () => {
  const variant = {
    ...getPresetVariant("aiden", "light"),
    preset: "custom" as const,
    foreground: "#FFFFFF",
    background: "#FFFFFF",
    accent: "#FDFDFD",
  };
  const issues = themeVariantSafetyIssues(variant, "light");
  assert.equal(issues.length, 2);
  assert.match(issues.join(" "), /foreground needs at least 4\.5:1 contrast against its surfaces/i);
  assert.match(issues.join(" "), /accent/i);
});

test("status primitives keep semantic fills and icons without decorative edges", () => {
  const ui = [
    readFileSync(new URL("../components/ui-core.tsx", import.meta.url), "utf8"),
    readFileSync(new URL("../components/ui-form.tsx", import.meta.url), "utf8"),
    readFileSync(new URL("../components/ui-command.tsx", import.meta.url), "utf8"),
  ].join("\n");
  const badge = ui.slice(
    ui.indexOf("export function Badge"),
    ui.indexOf("export function Callout"),
  );
  for (const tone of ["accent", "green", "red"]) {
    assert.match(badge, new RegExp(`bg-status-${tone}-surface text-status-${tone}`, "u"));
  }
  assert.match(badge, /aria-hidden="true"/u);
  const callout = ui.slice(
    ui.indexOf("export function Callout"),
    ui.indexOf("export function EmptyState"),
  );
  assert.ok(
    callout.includes("[&_.text-red]:text-status-red"),
    "nested red labels use the tinted-surface foreground",
  );
  assert.ok(callout.includes("[&_.text-support-red]:text-status-red"));
  const radio = ui.slice(
    ui.indexOf("export function RadioGroupItem"),
    ui.indexOf("export function Command("),
  );
  // Unchecked radios are an empty recessed well like an unchecked Checkbox, never a
  // text-color fill that reads as selected or disabled.
  assert.match(radio, /bg-control-hover shadow-control-pressed[\s\S]*hover:bg-control-active/u);
  assert.doesNotMatch(radio, /\bbg-(?:tertiary|secondary)\b/u);
  assert.match(radio, /data-\[state=checked\]:bg-fill-accent/u);
  assert.match(radio, /Indicator className="size-1.5 rounded-full bg-fill-accent-foreground"/u);
  assert.doesNotMatch(badge, /(?:border|ring|outline)-(?:accent|red|green|support)/u);
  const canonicalCss = (css: string) =>
    css.toLowerCase().replace(/(\.\d*?[1-9])0+\b|\.0+\b/gu, "$1");
  const styles = readFileSync(new URL("../styles.css", import.meta.url), "utf8");
  for (const scheme of ["light", "dark"] as const) {
    const tokens = resolveThemeTokens(getPresetVariant("aiden", scheme), scheme);
    const start = styles.indexOf(scheme === "light" ? ":root {" : ":root.dark {");
    const fallback = canonicalCss(styles.slice(start, styles.indexOf("\n}", start)));
    for (const [token, value] of Object.entries(tokens).filter(([name]) =>
      ["--status-", "--text-", "--syntax-", "--support-", "--fill-", "--accent-text"].some(
        (prefix) => name.startsWith(prefix),
      ),
    )) {
      assert.ok(
        fallback.includes(canonicalCss(`${token}: ${value};`)),
        `${scheme} fallback ${token} matches the resolver`,
      );
    }
  }
});

test("composer usage visibility defaults on for legacy settings and strictly validates explicit values", () => {
  const legacy = { ...createDefaultAppearanceConfig() } as Record<string, unknown>;
  delete legacy.showComposerContextUsage;
  assert.equal(normalizeAppearanceConfig(legacy).showComposerContextUsage, true);
  assert.equal(parseAppearanceConfig(legacy).showComposerContextUsage, true);
  assert.equal(
    parseAppearanceConfig({ ...legacy, showComposerContextUsage: false }).showComposerContextUsage,
    false,
  );
  assert.throws(
    () => parseAppearanceConfig({ ...legacy, showComposerContextUsage: "false" }),
    /visibility/,
  );
});

test("chat presentation preferences migrate, round-trip, and reject unsupported explicit values", () => {
  const legacy = { ...createDefaultAppearanceConfig() } as Record<string, unknown>;
  delete legacy.chatViewStyle;
  delete legacy.workDetails;
  delete legacy.workDetailsCollapseTiming;
  delete legacy.busySendBehavior;
  const migrated = parseAppearanceConfig(legacy);
  assert.equal(migrated.chatViewStyle, "classic");
  assert.equal(migrated.workDetails, "standard");
  assert.equal(migrated.workDetailsCollapseTiming, "completion");
  assert.equal(migrated.busySendBehavior, "queue");
  const chosen = {
    ...migrated,
    chatViewStyle: "cards",
    workDetails: "verbose",
    workDetailsCollapseTiming: "next-input",
    busySendBehavior: "steer",
  };
  const restored = parseAppearanceConfig(JSON.parse(JSON.stringify(chosen)));
  assert.equal(restored.chatViewStyle, "cards");
  assert.equal(restored.workDetails, "verbose");
  assert.equal(restored.workDetailsCollapseTiming, "next-input");
  assert.equal(restored.busySendBehavior, "steer");
  assert.throws(
    () => parseAppearanceConfig({ ...migrated, chatViewStyle: "grid" }),
    /chat layout style/i,
  );
  assert.throws(
    () => parseAppearanceConfig({ ...migrated, workDetails: "hidden" }),
    /work details mode/i,
  );
  assert.throws(
    () => parseAppearanceConfig({ ...migrated, workDetailsCollapseTiming: null }),
    /collapse timing/i,
  );
  assert.throws(
    () => parseAppearanceConfig({ ...migrated, busySendBehavior: "interrupt" }),
    /busy send behavior/i,
  );
  assert.equal(
    normalizeAppearanceConfig({ workDetails: "bad", busySendBehavior: false }).workDetails,
    "standard",
  );
});

test("Show tool activity stays unset until chosen, round-trips per device, and rejects non-boolean values", () => {
  const legacy = createDefaultAppearanceConfig();
  // Unset means "decide from the Bots", so normalizing must not invent a value.
  assert.equal(normalizeAppearanceConfig(legacy).showToolActivity, undefined);
  assert.equal(parseAppearanceConfig(legacy).showToolActivity, undefined);
  const chosen = parseAppearanceConfig(
    JSON.parse(JSON.stringify({ ...legacy, showToolActivity: false })),
  );
  assert.equal(chosen.showToolActivity, false);
  assert.equal(
    normalizeAppearanceConfig({ ...chosen, showToolActivity: "yes" }).showToolActivity,
    undefined,
  );
  assert.throws(
    () => parseAppearanceConfig({ ...legacy, showToolActivity: "true" }),
    /tool activity/i,
  );
});
