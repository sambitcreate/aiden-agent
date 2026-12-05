// Emits rust/crates/aiden-theme/src/generated.rs from the design fixture document, so the Rust
// constants are generated from the TS sources rather than retyped (master plan 5.1). The
// crate's `generated_matches_fixture` test checks the checked-in file against tokens.json.

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { repoRoot } from "../../lib/preflight.mjs";

const f = (n) => {
  const s = String(n);
  return s.includes(".") || s.includes("e") ? s : `${s}.0`;
};
const str = (s) => JSON.stringify(s);
const camelToSnake = (s) => s.replace(/-/gu, "_").replace(/[A-Z]/gu, (c) => `_${c.toLowerCase()}`);
const variant = (id) => id.split(/[-_]/u).map((part) => part[0].toUpperCase() + part.slice(1)).join("");

function palette(p) {
  const slots = ["canvas", "sidebar", "raised", "foreground", "secondary", "accent", "success", "warning", "danger"];
  return `Palette { ${slots.map((slot) => `${slot}: ${str(p[slot])}`).join(", ")} }`;
}

function shadow(s) {
  const [r, g, b, a] = s.color;
  return `ShadowSpec { x: ${f(s.x)}, y: ${f(s.y)}, blur: ${f(s.blur)}, spread: ${f(s.spread)}, color: Rgba::new(${r}, ${g}, ${b}, ${f(a)}), inset: ${s.inset} }`;
}

function elevations(e) {
  const fields = Object.entries(e).map(([name, list]) => `    ${camelToSnake(name)}: &[${list.map(shadow).join(", ")}],`);
  return `Elevations {\n${fields.join("\n")}\n}`;
}

function pairs(map) {
  return `&[\n${Object.entries(map).map(([k, v]) => `    (${str(k)}, ${str(v)}),`).join("\n")}\n]`;
}

export function emitRust(doc, generatedBy) {
  const m = doc.motion;
  const cubic = (c) => `[${c.map(f).join(", ")}]`;
  const fill = /color-mix\(in srgb, var\(--surface-popover\) (\d+)%, transparent\)/u.exec(doc.settings["--settings-card-fill"]);
  if (!fill) throw new Error("settings card fill is not a popover mix");
  const px = (v) => Number(/^([\d.]+)px$/u.exec(v)[1]);
  const lines = [
    "//! Generated design tokens. Do not edit: regenerate with `cargo xtask parity fixtures design`",
    `//! (${generatedBy}), which reads renderer/styles.css, renderer/shared/appearance.ts,`,
    "//! renderer/components/ui.tsx, main/windows/main-window-options.ts and node_modules/sonner.",
    "",
    "use crate::tokens::*;",
    "use crate::config::PresetId;",
    "",
    "/// `THEME_PRESETS` (appearance.ts), in order.",
    `pub const PRESETS: [Preset; ${doc.presets.length}] = [`,
    ...doc.presets.map((p) => `    Preset { id: PresetId::${variant(p.id)}, label: ${str(p.label)}, light: ${palette(p.light)}, dark: ${palette(p.dark)} },`),
    "];",
    "",
    "/// `APPEARANCE_STORAGE_KEY` (appearance-runtime.ts).",
    `pub const APPEARANCE_STORAGE_KEY: &str = ${str(doc.appearanceStorageKey)};`,
    "",
    "/// `uiFontStack` for system, rounded and humanist.",
    `pub const UI_FONT_STACKS: [&str; 3] = [${str(doc.fontStacks.ui.system)}, ${str(doc.fontStacks.ui.rounded)}, ${str(doc.fontStacks.ui.humanist)}];`,
    "/// `codeFontStack` for sf-mono, menlo and monaco.",
    `pub const CODE_FONT_STACKS: [&str; 3] = [${str(doc.fontStacks.code["sf-mono"])}, ${str(doc.fontStacks.code.menlo)}, ${str(doc.fontStacks.code.monaco)}];`,
    "",
    "/// `CHAT_WIDTH_OPTIONS`: (id, label, max width).",
    `pub const CHAT_WIDTHS: [(&str, &str, &str); ${doc.chatWidths.length}] = [${doc.chatWidths.map((c) => `(${str(c.id)}, ${str(c.label)}, ${str(c.maxWidth)})`).join(", ")}];`,
    "",
    "/// `--radius-*` (styles.css `@theme inline`).",
    `pub const RADII: Radii = Radii { ${Object.entries(doc.radii).map(([k, v]) => `${camelToSnake(k)}: ${f(v)}`).join(", ")} };`,
    "",
    "/// Text steps as offsets from the UI font size: (size, line height).",
    `pub const TYPE_STEPS: TypeSteps = TypeSteps { ${Object.entries(doc.typography).map(([k, v]) => `${camelToSnake(k)}: StepOffset { size: ${f(v.size)}, line_height: ${f(v.lineHeight)} }`).join(", ")} };`,
    "",
    "/// `--elevation-*` in `:root`.",
    `pub const ELEVATION_LIGHT: Elevations = ${elevations(doc.elevations.light)};`,
    "/// `--elevation-*` in `:root.dark`.",
    `pub const ELEVATION_DARK: Elevations = ${elevations(doc.elevations.dark)};`,
    "",
    "/// `--motion-*` in `:root`, and what `:root[data-reduce-motion=\"true\"]` sets them to.",
    `pub const MOTION: MotionTokens = MotionTokens { small_ms: ${f(m.durationsMs.small)}, fast_ms: ${f(m.durationsMs.fast)}, exit_ms: ${f(m.durationsMs.exit)}, large_ms: ${f(m.durationsMs.large)}, reduced_ms: ${f(m.reducedDurationsMs.small)}, standard: ${cubic(m.easings.standard)}, emphasized: ${cubic(m.easings.emphasized)}, decelerate: ${cubic(m.easings.decelerate)}, popup_scale: ${f(m.popupScale)}, press_distance: ${f(m.pressDistance)} };`,
    "",
    "/// `--z-*` in `:root`.",
    `pub const Z: ZOrder = ZOrder { ${Object.entries(doc.z).map(([k, v]) => `${camelToSnake(k)}: ${v}`).join(", ")} };`,
    "",
    "/// `.settings-responsive` variables.",
    `pub const SETTINGS: SettingsTokens = SettingsTokens { card_radius: ${f(px(doc.settings["--settings-card-radius"]))}, card_fill_popover_percent: ${f(Number(fill[1]))}, row_inset: ${f(px(doc.settings["--settings-row-inset"]))}, row_gap: ${f(px(doc.settings["--settings-row-gap"]))} };`,
    "",
    "/// Sonner's behaviour constants plus Aiden's `Toaster` position and offset.",
    `pub const SONNER: SonnerTokens = SonnerTokens { offset: ${f(doc.sonner.offset)}, lifetime_ms: ${f(doc.sonner.lifetimeMs)}, visible: ${doc.sonner.visible}, width: ${f(doc.sonner.width)}, gap: ${f(doc.sonner.gap)}, time_before_unmount_ms: ${f(doc.sonner.timeBeforeUnmountMs)}, swipe_threshold: ${f(doc.sonner.swipeThreshold)} };`,
    "",
    "/// `SplitView` sidebar limits and `TooltipProvider` delays (ui.tsx).",
    `pub const SIDEBAR: SidebarLimits = SidebarLimits { default: ${f(doc.layout.sidebar.default)}, min: ${f(doc.layout.sidebar.min)}, max: ${f(doc.layout.sidebar.max)} };`,
    `pub const TOOLTIP: TooltipDelays = TooltipDelays { delay_ms: ${f(doc.layout.tooltip.delayMs)}, skip_delay_ms: ${f(doc.layout.tooltip.skipDelayMs)} };`,
    "",
    "/// Electron's opaque window colours (`backgroundColor`), the golden render contract's base.",
    `pub const WINDOW_BASE_LIGHT: &str = ${str(doc.windowBase.light)};`,
    `pub const WINDOW_BASE_DARK: &str = ${str(doc.windowBase.dark)};`,
    "",
    "/// Every custom property in `@theme inline`, verbatim.",
    `pub const THEME_INLINE: &[(&str, &str)] = ${pairs(doc.static.theme)};`,
    "",
    "/// Every custom property in `:root` (the light fallbacks before appearance applies), verbatim.",
    `pub const STATIC_LIGHT: &[(&str, &str)] = ${pairs(doc.static.light)};`,
    "",
    "/// Every custom property in `:root.dark`, verbatim.",
    `pub const STATIC_DARK: &[(&str, &str)] = ${pairs(doc.static.dark)};`,
    "",
  ];
  const path = join(repoRoot, "rust/crates/aiden-theme/src/generated.rs");
  writeFileSync(path, lines.join("\n"));
  return path;
}
