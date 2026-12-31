/* global console */
// Design-token goldens for aiden-theme (master plan 5.1): the static tokens declared in
// renderer/styles.css and settings.css, the 69 tokens `resolveThemeTokens` emits for every preset x scheme x
// contrast {0, default, 100} x high-contrast, the preset table, typography, radii, the nine
// elevations, motion, z-order, Settings variables and Sonner's toast constants.
// Read-only over the repo; writes rust/parity/fixtures/design/tokens.json.
//
// Run from the repository root: node --import tsx rust/tools/ts-fixtures/design/tokens.mjs

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { designPreflight } from "./lib/design-preflight.mjs";
import { repoRoot } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";
import { emitRust } from "./lib/emit-rust.mjs";

designPreflight();

const appearance = await import(pathToFileURL(join(repoRoot, "renderer/shared/appearance.ts")).href);
const runtime = await import(pathToFileURL(join(repoRoot, "renderer/lib/appearance-runtime.ts")).href);
const css = readFileSync(join(repoRoot, "renderer/styles.css"), "utf8");
const settingsCss = readFileSync(join(repoRoot, "renderer/main/settings/settings.css"), "utf8");

/** The text of the first block whose header line is exactly `header`, without the braces. */
function block(header, sheet = css) {
  const text = `\n${sheet}`;
  const start = text.indexOf(`\n${header} {\n`);
  if (start < 0) throw new Error(`missing block ${header}`);
  const open = text.indexOf("{", start);
  const end = text.indexOf("\n}", open);
  return text.slice(open + 1, end);
}

/** `--name: value;` declarations in order, comments dropped and whitespace collapsed. */
function declarations(text) {
  const clean = text.replace(/\/\*[\s\S]*?\*\//gu, "");
  const out = {};
  for (const match of clean.matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/giu)) {
    out[match[1]] = match[2].replace(/\s+/gu, " ").trim();
  }
  return out;
}

const themeInline = declarations(block("@theme inline"));
const rootLight = declarations(block(":root"));
const rootDark = declarations(block(":root.dark"));
const settingsVars = declarations(block(".settings-responsive", settingsCss));
const reduceMotionVars = declarations(block(':root[data-reduce-motion="true"]'));

function px(value) {
  const match = /^(-?[\d.]+)px$/u.exec(value);
  if (!match) throw new Error(`not a px value: ${value}`);
  return Number(match[1]);
}

function ms(value) {
  const match = /^([\d.]+)ms$/u.exec(value);
  if (!match) throw new Error(`not a ms value: ${value}`);
  return Number(match[1]);
}

function cubic(value) {
  const match = /^cubic-bezier\(([^)]+)\)$/u.exec(value);
  if (!match) throw new Error(`not a cubic-bezier: ${value}`);
  return match[1].split(",").map((part) => Number(part.trim()));
}

/** Splits a CSS list on commas outside parentheses. */
function splitTopLevel(value) {
  const parts = [];
  let depth = 0;
  let current = "";
  for (const char of value) {
    if (char === "(") depth += 1;
    if (char === ")") depth -= 1;
    if (char === "," && depth === 0) {
      parts.push(current.trim());
      current = "";
    } else {
      current += char;
    }
  }
  if (current.trim()) parts.push(current.trim());
  return parts;
}

/** `[inset] x y blur [spread] rgb(r g b / a)` to a shadow record. */
function shadow(text) {
  const colorMatch = /rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)\)/u.exec(text);
  if (!colorMatch) throw new Error(`shadow without rgb(): ${text}`);
  const rest = text.replace(colorMatch[0], "").trim().split(/\s+/u);
  const inset = rest[0] === "inset";
  const lengths = (inset ? rest.slice(1) : rest).map((part) => (part === "0" ? 0 : px(part)));
  return {
    inset,
    x: lengths[0],
    y: lengths[1],
    blur: lengths[2] ?? 0,
    spread: lengths[3] ?? 0,
    color: [Number(colorMatch[1]), Number(colorMatch[2]), Number(colorMatch[3]), Number(colorMatch[4])],
  };
}

const ELEVATIONS = ["control", "control-hover", "control-pressed", "popover", "toast", "dialog", "modal", "onboarding", "composer"];
function elevations(vars) {
  return Object.fromEntries(ELEVATIONS.map((name) => [name, splitTopLevel(vars[`--elevation-${name}`]).map(shadow)]));
}

/** `calc(var(--ui-font-size) + Npx)`, `var(--ui-font-size)` or `calc(... - Npx)` to N. */
function uiOffset(value) {
  if (value === "var(--ui-font-size)") return 0;
  const match = /^calc\(var\(--ui-font-size\) ([+-]) (\d+)px\)$/u.exec(value);
  if (!match) throw new Error(`not a ui-size offset: ${value}`);
  return (match[1] === "-" ? -1 : 1) * Number(match[2]);
}

const TEXT_STEPS = ["heading1", "heading2", "large-strong", "regular", "strong", "small", "small-strong", "mini"];
const typography = Object.fromEntries(
  TEXT_STEPS.map((step) => [
    step,
    { size: uiOffset(themeInline[`--text-${step}`]), lineHeight: uiOffset(themeInline[`--text-${step}--line-height`]) },
  ]),
);

const radii = Object.fromEntries(
  Object.entries(themeInline)
    .filter(([name]) => name.startsWith("--radius-"))
    .map(([name, value]) => [name.slice("--radius-".length), px(value)]),
);

const z = Object.fromEntries(
  Object.entries(rootLight)
    .filter(([name]) => name.startsWith("--z-"))
    .map(([name, value]) => [name.slice("--z-".length), Number(value)]),
);

const motion = {
  durationsMs: {
    small: ms(rootLight["--motion-duration"]),
    fast: ms(rootLight["--motion-fast-duration"]),
    exit: ms(rootLight["--motion-exit-duration"]),
    large: ms(rootLight["--motion-large-duration"]),
  },
  reducedDurationsMs: {
    small: ms(reduceMotionVars["--motion-duration"]),
    fast: ms(reduceMotionVars["--motion-fast-duration"]),
    exit: ms(reduceMotionVars["--motion-exit-duration"]),
    large: ms(reduceMotionVars["--motion-large-duration"]),
  },
  easings: {
    standard: cubic(rootLight["--motion-easing"]),
    emphasized: cubic(rootLight["--motion-large-easing"]),
    decelerate: cubic(rootLight["--motion-decelerate-easing"]),
  },
  popupScale: Number(rootLight["--motion-popup-scale"]),
  pressDistance: px(rootLight["--motion-press-distance"]),
};

// Sonner 2.0.7 keeps its behaviour constants as module-level consts; Aiden's Toaster sets
// position and offset (renderer/components/ui-toast.tsx `Toaster`).
const sonnerSource = readFileSync(join(repoRoot, "node_modules/sonner/dist/index.mjs"), "utf8");
function sonnerConst(name) {
  const match = new RegExp(`const ${name} = '?([\\d.]+)(px)?'?;`, "u").exec(sonnerSource);
  if (!match) throw new Error(`sonner: missing ${name}`);
  return Number(match[1]);
}
const source = (path) => readFileSync(join(repoRoot, path), "utf8");
const toaster = /<SonnerToaster position="([a-z-]+)" offset=\{(\d+)\}/u.exec(source("renderer/components/ui-toast.tsx"));
if (!toaster) throw new Error("ui-toast.tsx: Toaster position/offset not found");
const sonner = {
  version: JSON.parse(readFileSync(join(repoRoot, "node_modules/sonner/package.json"), "utf8")).version,
  position: toaster[1],
  offset: Number(toaster[2]),
  lifetimeMs: sonnerConst("TOAST_LIFETIME"),
  visible: sonnerConst("VISIBLE_TOASTS_AMOUNT"),
  width: sonnerConst("TOAST_WIDTH"),
  gap: sonnerConst("GAP"),
  timeBeforeUnmountMs: sonnerConst("TIME_BEFORE_UNMOUNT"),
  swipeThreshold: sonnerConst("SWIPE_THRESHOLD"),
};

const tooltip = /delayDuration=\{(\d+)\} skipDelayDuration=\{(\d+)\}/u.exec(
  source("renderer/components/ui-overlays.tsx"),
);
if (!tooltip) throw new Error("ui-overlays.tsx: TooltipProvider delays not found");
const sidebar = /sidebarSize \?\? \{ default: (\d+), min: (\d+), max: (\d+) \}/u.exec(
  source("renderer/components/ui-split-view.tsx"),
);
if (!sidebar) throw new Error("ui-split-view.tsx: SplitView sidebar limits not found");

const windowOptions = source("main/windows/main-window-options.ts");
function windowBase(name) {
  const match = new RegExp(`const ${name} = "(#[0-9a-f]{6})";`, "iu").exec(windowOptions);
  if (!match) throw new Error(`main-window-options.ts: ${name} not found`);
  return match[1];
}

const { THEME_PRESETS, getPresetVariant, resolveThemeTokens, uiFontStack, codeFontStack, CHAT_WIDTH_OPTIONS } = appearance;

const resolved = [];
for (const preset of THEME_PRESETS) {
  for (const scheme of ["light", "dark"]) {
    const variant = getPresetVariant(preset.id, scheme);
    for (const contrast of [...new Set([0, variant.contrast, 100])]) {
      for (const highContrast of [false, true]) {
        resolved.push({
          preset: preset.id,
          scheme,
          contrast,
          highContrast,
          translucentSidebar: true,
          tokens: Object.entries(resolveThemeTokens({ ...variant, contrast }, scheme, highContrast)),
        });
      }
    }
  }
}
// Opaque sidebars (the golden render contract) and custom palettes exercise the other branches.
const extraVariants = [
  { ...getPresetVariant("aiden", "light"), translucentSidebar: false },
  { ...getPresetVariant("aiden", "dark"), translucentSidebar: false },
  { ...getPresetVariant("monochrome", "dark"), translucentSidebar: false },
  { ...getPresetVariant("aiden", "dark"), preset: "custom", background: "#20242C", accent: "#7C5CFC" },
  { ...getPresetVariant("aiden", "dark"), preset: "custom", accent: "#FFE14D" },
  { ...getPresetVariant("aiden", "dark"), preset: "custom", background: "#FF5E57", foreground: "#000000", accent: "#000000" },
  { ...getPresetVariant("aiden", "light"), preset: "custom", background: "#FFFFFF", foreground: "#000000", accent: "#6E6E6E" },
  { ...getPresetVariant("aiden", "light"), preset: "custom", background: "#7B7B7B", foreground: "#000000", accent: "#000000", contrast: 0 },
  { ...getPresetVariant("berry", "dark"), preset: "custom", accent: "#A18FFF", contrast: 73, translucentSidebar: false },
];
const custom = extraVariants.map((variant, index) => {
  const scheme = index === 0 || [6, 7].includes(index) ? "light" : "dark";
  return { variant, scheme, highContrast: index % 2 === 1, tokens: Object.entries(resolveThemeTokens(variant, scheme, index % 2 === 1)) };
});

const body = {
  presets: THEME_PRESETS,
  appearanceStorageKey: runtime.APPEARANCE_STORAGE_KEY,
  fontStacks: {
    ui: Object.fromEntries(["system", "rounded", "humanist"].map((id) => [id, uiFontStack(id)])),
    code: Object.fromEntries(["sf-mono", "menlo", "monaco"].map((id) => [id, codeFontStack(id)])),
  },
  chatWidths: CHAT_WIDTH_OPTIONS,
  static: { theme: themeInline, light: rootLight, dark: rootDark },
  settings: settingsVars,
  typography,
  radii,
  elevations: { light: elevations(rootLight), dark: elevations(rootDark) },
  motion,
  z,
  layout: {
    sidebar: { default: Number(sidebar[1]), min: Number(sidebar[2]), max: Number(sidebar[3]) },
    tooltip: { delayMs: Number(tooltip[1]), skipDelayMs: Number(tooltip[2]) },
  },
  windowBase: { light: windowBase("DEFAULT_LIGHT_BACKGROUND"), dark: windowBase("DEFAULT_DARK_BACKGROUND") },
  sonner,
  resolved,
  custom,
};
const path = writeFixture("design", "tokens.json", fileURLToPath(import.meta.url), body);
const generated = emitRust(body, "rust/tools/ts-fixtures/design/tokens.mjs");
console.log(`wrote ${generated}`);
console.log(`wrote ${path} (${resolved.length} preset combinations, ${custom.length} custom)`);
