---
name: Aiden Desktop Design System
version: 1.0.0
platform: electron-desktop
framework: react-19-tailwind-v4-radix-ui
design-language: untitled-structure-with-aiden-tokens
source-of-truth:
  tokens-css: renderer/styles.css
  theme-engine: renderer/shared/appearance.ts
  theme-runtime: renderer/lib/appearance-runtime.ts
  secondary-sync: renderer/lib/pill-appearance.ts
  generative-ui-theme: renderer/shared/generative-ui-theme.ts
  primitives:
    - renderer/components/ui.tsx
    - renderer/components/ui-primitives.tsx
    - renderer/components/ui-info-hint.tsx
    - renderer/components/list-search-field.tsx
  rules-and-guides:
    - AGENTS.md
    - docs/design-guide.md
    - docs/settings-design-system.md
    - docs/design/ui-unification-plan.md
    - GUI.md
  skills:
    - .agents/skills/graphical-ui/SKILL.md
    - .agents/skills/graphical-audit/SKILL.md
    - .agents/skills/graphical-convert/SKILL.md
    - .agents/skills/animate/SKILL.md
    - .agents/skills/review-animations/SKILL.md
    - .agents/skills/remove-animations/SKILL.md
    - .agents/skills/animation-performance/SKILL.md
    - .agents/skills/break-ui/SKILL.md
    - .agents/skills/learn-taste/SKILL.md
  lint: scripts/check-aiden-rules.mjs
modes: [light, dark]
presets:
  - aiden
  - slate
  - berry
  - moss
  - paper
  - calm
  - graphite
  - dusk
  - midnight
  - monochrome
colors:
  light:
    text-primary: "#3D3F41"
    text-secondary: "#535862"
    text-tertiary: "#585D69"
    text-quaternary: "#5C626F"
    toolbar-icon: "#77797A"
    surface-background: "rgb(246 247 249 / 0.94)"
    surface-sidebar: "rgb(238 240 243 / 0.78)"
    surface-popover: "#FFFFFF"
    surface-context-bar: "rgb(238 240 243 / 0.8)"
    surface-control: "rgb(61 63 65 / 0.084)"
    surface-control-hover: "rgb(61 63 65 / 0.129)"
    surface-control-active: "rgb(61 63 65 / 0.184)"
    surface-input: "rgb(61 63 65 / 0.051)"
    surface-well: "rgb(61 63 65 / 0.029)"
    surface-list-hover: "rgb(61 63 65 / 0.053)"
    surface-list-selection: "rgb(0 106 214 / 0.12)"
    surface-scrim: "rgba(0, 0, 0, 0.12)"
    border-field: "rgb(61 63 65 / 0.144)"
    border-separator: "rgb(61 63 65 / 0.087)"
    accent: "#006AD6"
    accent-text: "#0060C3"
    accent-foreground: "#FFFFFF"
    fill-accent: "#006AD6"
    fill-accent-foreground: "#FFFFFF"
    fill-danger: "#B63129"
    fill-danger-foreground: "#FFFFFF"
    focus-ring: "#3D3F41"
    status-accent: "#155BA2"
    status-accent-surface: "rgb(0 106 214 / 0.080)"
    status-red: "#8C3631"
    status-red-surface: "rgb(182 49 41 / 0.080)"
    status-green: "#266036"
    status-green-surface: "rgb(26 113 48 / 0.080)"
    status-warning: "#704F1A"
    status-warning-surface: "rgb(139 87 5 / 0.080)"
    support-red: "#B63129"
    support-green: "#1A7130"
    support-warning: "#8B5705"
  dark:
    text-primary: "#D1D4DA"
    text-secondary: "#B0B7C0"
    text-tertiary: "#A9B2BB"
    text-quaternary: "#A3ACB6"
    toolbar-icon: "#D5D7DD"
    surface-background: "rgb(24 27 33 / 0.94)"
    surface-sidebar: "rgb(32 36 44 / 0.78)"
    surface-popover: "#292E37"
    surface-context-bar: "rgb(32 36 44 / 0.8)"
    surface-control: "rgb(209 212 218 / 0.094)"
    surface-control-hover: "rgb(209 212 218 / 0.139)"
    surface-control-active: "rgb(209 212 218 / 0.194)"
    surface-input: "rgb(209 212 218 / 0.056)"
    surface-well: "rgb(209 212 218 / 0.032)"
    surface-list-hover: "rgb(209 212 218 / 0.059)"
    surface-list-selection: "rgb(62 151 246 / 0.18)"
    surface-scrim: "rgba(0, 0, 0, 0.28)"
    border-field: "rgb(209 212 218 / 0.162)"
    border-separator: "rgb(209 212 218 / 0.097)"
    accent: "#3E97F6"
    accent-text: "#6AAFF8"
    accent-foreground: "#000000"
    fill-accent: "#3177C2"
    fill-accent-foreground: "#FFFFFF"
    fill-danger: "#CC4B46"
    fill-danger-foreground: "#FFFFFF"
    focus-ring: "#D1D4DA"
    status-accent: "#71ACEC"
    status-accent-surface: "rgb(62 151 246 / 0.080)"
    status-red: "#EFA3A1"
    status-red-surface: "rgb(255 136 131 / 0.080)"
    status-green: "#6AD29C"
    status-green-surface: "rgb(50 209 122 / 0.080)"
    status-warning: "#EFBD61"
    status-warning-surface: "rgb(255 176 32 / 0.080)"
    support-red: "#FF8883"
    support-green: "#32D17A"
    support-warning: "#FFB020"
typography:
  ui-font-default: '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Helvetica Neue", system-ui, sans-serif'
  code-font-default: 'ui-monospace, "SFMono-Regular", Menlo, Monaco, Consolas, monospace'
  ui-font-size-default: "14px"
  ui-font-size-range: "12px-18px"
  code-font-size-default: "12px"
  code-font-size-range: "10px-18px"
  scale-at-14px:
    heading1: { size: "24px", lineHeight: "32px" }
    heading2: { size: "18px", lineHeight: "24px" }
    large-strong: { size: "16px", lineHeight: "24px" }
    regular: { size: "14px", lineHeight: "20px" }
    strong: { size: "14px", lineHeight: "20px" }
    small: { size: "12px", lineHeight: "16px" }
    small-strong: { size: "12px", lineHeight: "16px" }
    mini: { size: "10px", lineHeight: "14px" }
radii:
  xs: "4px"
  sm: "6px"
  menu: "8px"
  control: "12px"
  card: "12px"
  popover: "12px"
  button: { value: "16px", cornerShape: "squircle" }
  dialog: "16px"
  sheet: "24px"
  composer: { value: "32px", cornerShape: "squircle" }
  pill: "9999px"
motion:
  fast-duration: "120ms"
  exit-duration: "120ms"
  small-duration: "200ms"
  small-easing: "cubic-bezier(0.16, 1, 0.3, 1)"
  large-duration: "360ms"
  large-easing: "cubic-bezier(0.22, 1, 0.36, 1)"
  decelerate-easing: "cubic-bezier(0, 0, 0.2, 1)"
  popup-scale: 0.96
  press-distance: "1px"
  reduce-motion-selector: ':root[data-reduce-motion="true"]'
layout:
  sidebar-width-range: "220px-340px"
  sidebar-default: "260px"
  sidebar-compact-breakpoint: "700px"
  chat-width-presets: { narrow: "44rem", default: "52rem", wide: "64rem", full: "none" }
  dialog-widths: { default: "440px", large: "680px", wide: "860px", full: "96vw" }
  settings-stack-container: "540px"
  z-index: { sticky: 20, dropdown: 30, overlay: 40, modal: 50, popover: 60, toast: 70 }
---

# DESIGN.md — Aiden Agent Desktop Design System

This document is the canonical visual and interaction contract for the **Aiden Agent** desktop application (Electron + React + Tailwind CSS v4 + Radix UI). Use `AGENTS.md` for architecture, IPC, testing, and product policy; use `DESIGN.md` for how Aiden looks, feels, and behaves across every desktop surface.

> **Live vs. Proposed marker:** Every token, class, and component listed below is **live in the codebase** unless explicitly marked **`[Proposed — see docs/design/ui-unification-plan.md]`**. Never reference a proposed token or primitive in code until it is implemented in `renderer/styles.css` or `renderer/components/ui.tsx`.

---

## 1. Visual Theme & Overview

### Brand Personality & Material Language

- **Calm, conversation-first workbench:** The thread and composer stay visually anchored while tools (Quick View, Environment Review/Files/Terminal/Browser/Devices, Bot workbench, Design Studio, Images Studio) appear beside them without page-jarring chrome.
- **Native desktop restraint:** Subtle translucent window chrome, quiet neutral surfaces, restrained optical hairlines and shadows, soft squircle action geometry (`corner-shape: squircle`), and color reserved for meaning (selection, primary actions, consequential status, categorical data).
- **Borderless surface hierarchy:** Cards, sheets, popovers, dialogs, badges, alerts, and radio choice cards communicate edges through **surface fill and elevation**, never decorative colored borders or outlines. Inset 1px separators (`--border-separator`) divide rows inside grouped surfaces; text fields keep a subtle neutral resting border (`--border-field`).

### Authority Hierarchy (When Docs Disagree)

1. **Runtime token engine:** `applyAppearanceConfig()` (`renderer/lib/appearance-runtime.ts`) + `resolveThemeTokens()` (`renderer/shared/appearance.ts`), which inject 69 WCAG-corrected CSS custom properties plus 5 font/layout variables onto `document.documentElement.style`.
2. **Global stylesheet & Tailwind v4 `@theme inline` bridge:** `renderer/styles.css`.
3. **Shared React primitives:** `renderer/components/ui.tsx`, `renderer/components/ui-primitives.tsx`, `renderer/components/ui-info-hint.tsx`, and `renderer/components/list-search-field.tsx`.
4. **Normative docs & lint:** `DESIGN.md`, `AGENTS.md` ("UI design references"), `docs/design-guide.md`, `docs/settings-design-system.md`, and `scripts/check-aiden-rules.mjs`.
5. **Reference snapshots (subordinate):**
   - `GUI.md` and `gui/themes/untitled*.md`: Aiden adopts the **Untitled** theme's _structure_ (motion curves/durations, borderless surfaces, filled inputs, roomier button padding, type-step ratios) while **overriding** its fonts (system SF Pro, **never** Timeless Grotesk), radii, 10 preset palettes, and primitive library (Radix UI, not Base UI). **Never** emit Untitled snapshot variable names (`--neutral-1..10`, `--color-1..4`, `--cte-*`, `--space-*`) in Aiden code.
   - `docs/chatgpt-desktop-ui-inspiration.md`: Historical inspiration (2026-07-18). Its older notes recommending a **3px accent focus halo**, **no press translation**, and **`scale(.8)` / 180ms dialogs** are **superseded** by Aiden's neutral 2px `--focus-ring`, 1px `--motion-press-distance`, and `200ms` `--motion-easing` `scale(0.96 → 1)` dialog entrance.

---

## 2. Color Palette & Roles

All colors in Aiden are **semantic CSS custom properties** dynamically recomputed for Light/Dark schemes, 10 built-in presets, user custom themes, and OS "Increase Contrast" (`+20` contrast boost). Never hardcode `#hex`, `rgb()`, `hsl()`, or raw Tailwind palette classes (`bg-white`, `bg-black`, `bg-zinc-*`, `text-gray-*`, `border-red-*`) in UI components.

### 2.1 Semantic Color Tokens (Default `aiden` Preset)

| Role                          | CSS Variable (`:root`)                  | Tailwind v4 Utility                                   | Light Default                                         | Dark Default                                    | Usage Contract                                                                                                        |
| ----------------------------- | --------------------------------------- | ----------------------------------------------------- | ----------------------------------------------------- | ----------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| **Text hierarchy**            | `--text-primary`                        | `text-primary`                                        | `#3D3F41`                                             | `#D1D4DA`                                       | Primary body copy, headings, active labels                                                                            |
|                               | `--text-secondary`                      | `text-secondary`                                      | `#535862`                                             | `#B0B7C0`                                       | Descriptions, placeholders, subtitles (`>= 4.75:1`)                                                                   |
|                               | `--text-tertiary`                       | `text-tertiary`                                       | `#585D69`                                             | `#A9B2BB`                                       | Quiet metadata, timestamps, secondary icons (`>= 4.75:1`)                                                             |
|                               | `--text-quaternary`                     | `text-quaternary`                                     | `#5C626F`                                             | `#A3ACB6`                                       | Lowest-emphasis readable text (`>= 4.75:1`)                                                                           |
|                               | `--toolbar-icon`                        | `text-toolbar-icon`                                   | `#77797A`                                             | `#D5D7DD`                                       | Top-bar icon glyphs (`>= 3:1`)                                                                                        |
|                               | `--text-match`                          | `text-match`                                          | `var(--accent-text)`                                  | `var(--accent-text)`                            | Search `<mark>` highlight via `<MatchText>` (no fill/border)                                                          |
| **Surfaces**                  | `--surface-background`                  | `bg-background`                                       | `rgb(246 247 249 / 0.94)`                             | `rgb(24 27 33 / 0.94)`                          | Main workbench canvas                                                                                                 |
|                               | `--surface-sidebar`                     | `bg-sidebar`                                          | `rgb(238 240 243 / 0.78)`                             | `rgb(32 36 44 / 0.78)`                          | Left sidebar (`1.0` alpha when `translucentSidebar: false`)                                                           |
|                               | `--surface-popover`                     | `bg-popover`                                          | `#FFFFFF`                                             | `#292E37`                                       | **Opaque** raised surface: dialogs, popovers, menus, composer, elevated cards                                         |
|                               | `--surface-context-bar`                 | `bg-context-bar`                                      | `rgb(238 240 243 / 0.8)`                              | `rgb(32 36 44 / 0.8)`                           | Attached contextual bars                                                                                              |
|                               | `--surface-control`                     | `bg-control`                                          | `rgb(61 63 65 / 0.084)`                               | `rgb(209 212 218 / 0.094)`                      | Neutral buttons, chips, segmented tracks, focused text inputs                                                         |
|                               | `--surface-control-hover`               | `bg-control-hover`                                    | `rgb(61 63 65 / 0.129)`                               | `rgb(209 212 218 / 0.139)`                      | Hovered neutral buttons, unchecked switch/checkbox wells                                                              |
|                               | `--surface-control-active`              | `bg-control-active`                                   | `rgb(61 63 65 / 0.184)`                               | `rgb(209 212 218 / 0.194)`                      | Pressed neutral buttons, focused `.text-entry-shell`                                                                  |
|                               | `--surface-input`                       | `bg-input`                                            | `rgb(61 63 65 / 0.051)`                               | `rgb(209 212 218 / 0.056)`                      | Resting fill for `Input`, `Textarea`, `SelectTrigger`                                                                 |
|                               | `--surface-well`                        | `bg-well`                                             | `rgb(61 63 65 / 0.029)`                               | `rgb(209 212 218 / 0.032)`                      | Recessed wells, code blocks, callouts, `FieldSet` default                                                             |
|                               | `--surface-list-hover`                  | `bg-list-hover`                                       | `rgb(61 63 65 / 0.053)`                               | `rgb(209 212 218 / 0.059)`                      | Row hover fill, `Button variant="bar"` / `"transparent"` hover                                                        |
|                               | `--surface-list-selection`              | `bg-list-selection`                                   | `rgb(0 106 214 / 0.12)`                               | `rgb(62 151 246 / 0.18)`                        | **Translucent** selection tint: selected rows, active bar toggles, selected choice-card labels                        |
|                               | `--surface-scrim`                       | `bg-scrim`                                            | `rgba(0, 0, 0, 0.12)`                                 | `rgba(0, 0, 0, 0.28)`                           | Subtle scrim backdrop for compact sidebar sheets (`SplitView`)                                                        |
| **Borders**                   | `--border-field`                        | `border-field`                                        | `rgb(61 63 65 / 0.144)`                               | `rgb(209 212 218 / 0.162)`                      | Resting 1px border on text fields & select triggers                                                                   |
|                               | `--border-separator`                    | `border-separator` / `bg-separator`                   | `rgb(61 63 65 / 0.087)`                               | `rgb(209 212 218 / 0.097)`                      | Inset row separators and section/panel dividers                                                                       |
| **Focus**                     | `--focus-ring`                          | `bg-focus-ring` / `outline-focus-ring`                | `#3D3F41`                                             | `#D1D4DA`                                       | Neutral 2px keyboard `:focus-visible` indicator (`>= 3:1`)                                                            |
| **Solid labelled fills**      | `--fill-accent` / `-foreground`         | `bg-fill-accent` / `text-fill-accent-foreground`      | `#006AD6` / `#FFFFFF`                                 | `#3177C2` / `#FFFFFF`                           | Primary buttons, checked switches/checkboxes/radios, highlighted menu rows (`>= 4.5:1`; `#000` fg on Monochrome Dark) |
|                               | `--fill-accent-hover` / `-active`       | `bg-fill-accent-hover` / `-active`                    | `#0063C7` / `#005BB8`                                 | `#2C6BAF` / `#28629F`                           | Solid accent hover and active states                                                                                  |
|                               | `--fill-danger` / `-foreground`         | `bg-fill-danger` / `text-fill-danger-foreground`      | `#B63129` / `#FFFFFF`                                 | `#CC4B46` / `#FFFFFF`                           | Destructive buttons & destructive highlighted menu rows (`>= 4.5:1`)                                                  |
|                               | `--fill-danger-hover` / `-active`       | `bg-fill-danger-hover` / `-active`                    | `#A92E26` / `#9D2A23`                                 | `#B8443F` / `#A73E39`                           | Solid danger hover and active states                                                                                  |
| **Non-text & text accent**    | `--accent` / `-foreground`              | `bg-accent` / `text-accent`                           | `#006AD6` / `#FFFFFF`                                 | `#3E97F6` / `#000000`                           | **Non-text marks only:** progress/slider bars, status dots, Live mark, active canvas strokes                          |
|                               | `--accent-text`                         | `text-accent-text`                                    | `#0060C3`                                             | `#6AAFF8`                                       | **Text-safe accent:** links, inline accent actions, search matches (`>= 4.5:1` on all surfaces & row tints)           |
| **Status fills (borderless)** | `--status-accent` / `-surface`          | `text-status-accent` / `bg-status-accent-surface`     | `#155BA2` / `rgb(0 106 214 / 0.08)`                   | `#71ACEC` / `rgb(62 151 246 / 0.08)`            | Info badges, callouts, mention chips                                                                                  |
|                               | `--status-green` / `-surface`           | `text-status-green` / `bg-status-green-surface`       | `#266036` / `rgb(26 113 48 / 0.08)`                   | `#6AD29C` / `rgb(50 209 122 / 0.08)`            | Success / connected badges, callouts, diff additions                                                                  |
|                               | `--status-warning` / `-surface`         | `text-status-warning` / `bg-status-warning-surface`   | `#704F1A` / `rgb(139 87 5 / 0.08)`                    | `#EFBD61` / `rgb(255 176 32 / 0.08)`            | Caution / "Needs you" badges, callouts, full-access chips                                                             |
|                               | `--status-red` / `-surface`             | `text-status-red` / `bg-status-red-surface`           | `#8C3631` / `rgb(182 49 41 / 0.08)`                   | `#EFA3A1` / `rgb(255 136 131 / 0.08)`           | Error / risk badges, callouts, invalid field fills, diff removals                                                     |
| **Support & utility**         | `--support-red` / `-green` / `-warning` | `text-support-red` (`text-red`), `-green`, `-warning` | `#B63129` / `#1A7130` / `#8B5705`                     | `#FF8883` / `#32D17A` / `#FFB020`               | High-contrast diff `+`/`−` markers, find highlights, standalone semantic icons                                        |
|                               | `--glass-fill`                          | `.glass-surface`                                      | `rgb(238 240 243 / 0.68)`                             | `rgb(32 36 44 / 0.68)`                          | Frosted surfaces (`backdrop-filter: blur(12px) saturate(1.2)`)                                                        |
|                               | `--window-gradient-start` / `-end`      | `body` gradient                                       | `rgb(246 247 249 / 0.98)` → `rgb(242 243 246 / 0.94)` | `rgb(24 27 33 / 0.98)` → `rgb(28 32 39 / 0.94)` | Root window vertical wash                                                                                             |

### 2.2 Specialized Token Families

- **Categorical Charts (`--chart-1` through `--chart-8`):** Deepened hues in light mode (`#1e88c7`, `#1f9d63`, `#b98200`, `#e0544e`, `#8a5cf0`, `#138f88`, `#d64d86`, `#6f9a17`, all `>= 3:1`), mapping to bright `--bot-avatar-*` tones in dark mode. Use exclusively for categorical data series (Storage bar, Context tiles, inline charts) — **never** use status colors for chart series or chart colors for error/success status.
- **Syntax Highlighting (`--syntax-{comment,keyword,string,number,title,variable}`):** Applied via `.hljs-*` in `renderer/styles.css:2530-2569`; dynamically tinted toward the active preset's accent and contrast-corrected to `>= 4.75:1`.
- **Ghostty Terminal (`--terminal-*`, 12 tokens) & Theme Base (`--theme-canvas`, `--theme-sidebar`):** Emitted at runtime by `resolveThemeTokens()` (`background`, `foreground`, `cursor`, `selection`, plus 8 contrast-corrected ANSI colors) AND backed by exact static `:root` / `:root.dark` fallbacks in `renderer/styles.css` so terminal and canvas views never fall back to stale hardcoded hexes before appearance mounts.
- **Bot Avatars (`--bot-avatar-*`, 12 tones + `face`):** Curated pastel identity hues (`lilac`, `sky`, `mint`, `sun`, `periwinkle`, `coral`, `peach`, `aqua`, `rose`, `lime`, `plum`, `graphite`), defined once in `:root` (inherited cleanly by `:root.dark`). Hi-bit sprite pixel palettes (`renderer/shared/bot-sprite.ts`) are a documented cross-platform exception shared with iOS and Android.
- **Aiden Live Owner-Approved Exceptions (`renderer/styles.css:3153-3170`):**
  - `--live-spectrum-1..5` (`#ff5a5f`, `#ffb020`, `#fff6d6`, `#3e97f6`, `#8b5cf6`): Spectrum ribbon waveform and `.live-outline` glow.
  - `--live-glass-*` (`fill: rgb(12 13 17 / 0.92)`, `ink: #f2f4f7`, `ink-secondary: #b0b7c0`, `control*`, `elevation`): The floating Live ribbon intentionally stays dark glass in light mode too, re-scoping `--text-*`, `--surface-control*`, and `--focus-ring` inside `.live-ribbon-pill`. _(Future enhancement `[Proposed — see docs/design/ui-unification-plan.md]`: `--live-glass-danger` for light-mode `.live-ribbon-end` contrast on dark glass.)_

### 2.3 Built-In Theme Presets & Programmatic Contrast Engine

Aiden ships **10 dual-mode presets** (`renderer/shared/appearance.ts:148-409`), plus custom themes validated by `themeVariantSafetyIssues()`:

| Preset              | Light (Canvas / Sidebar / Raised / Text / Accent)         | Dark (Canvas / Sidebar / Raised / Text / Accent)          |
| ------------------- | --------------------------------------------------------- | --------------------------------------------------------- |
| `aiden` _(default)_ | `#F6F7F9` / `#EEF0F3` / `#FFFFFF` / `#3D3F41` / `#006AD6` | `#181B21` / `#20242C` / `#292E37` / `#D1D4DA` / `#3E97F6` |
| `slate`             | `#F2F5F9` / `#E6EBF2` / `#FFFFFF` / `#3A434E` / `#087581` | `#181E26` / `#202833` / `#29323E` / `#D1D6DE` / `#21A9BE` |
| `berry`             | `#FBF4F7` / `#F1E8EE` / `#FFFFFF` / `#443F4A` / `#B42C70` | `#1D1822` / `#251D2B` / `#2E2435` / `#D5CFD6` / `#E8629F` |
| `moss`              | `#F3F6F4` / `#E7ECE8` / `#FFFFFF` / `#3F4943` / `#157862` | `#18201C` / `#202A25` / `#29342E` / `#D1D6D3` / `#42B596` |
| `paper`             | `#FBFBFA` / `#F5F4F1` / `#FFFFFF` / `#373329` / `#7E5E2A` | `#242016` / `#2F2B21` / `#413D33` / `#F5F4F1` / `#C9A97C` |
| `calm`              | `#F5F4F1` / `#EAE7E1` / `#FBFBFA` / `#373329` / `#7E5B2C` | `#2F2B21` / `#242016` / `#413D33` / `#F5F4F1` / `#D9A86C` |
| `graphite`          | `#F4F4F5` / `#E9E9EB` / `#FFFFFF` / `#38383B` / `#52525B` | `#151517` / `#1D1D20` / `#26262A` / `#D4D4D8` / `#A1A1AA` |
| `dusk`              | `#EEF4F3` / `#E2EBEA` / `#FFFFFF` / `#37423F` / `#0F766E` | `#12201F` / `#18292A` / `#213335` / `#CFE0DD` / `#2DD4BF` |
| `midnight`          | `#EFF2F8` / `#E3E8F2` / `#FFFFFF` / `#38405A` / `#3B5BA9` | `#141826` / `#1B2133` / `#262D42` / `#D2D8E6` / `#7FA0F0` |
| `monochrome`        | `#FFFFFF` / `#F5F5F5` / `#FFFFFF` / `#000000` / `#000000` | `#0A0A0A` / `#141414` / `#1F1F1F` / `#FFFFFF` / `#FFFFFF` |

- **WCAG guarantees:** All 20 preset combinations pass `themeVariantSafetyIssues()` (`>= 4.5:1` foreground and accent against canvas/sidebar/raised). `contrastCorrectColor()` enforces `4.75:1` on base surfaces, `4.5:1` on hovered/selected rows, and `3.0:1` on `--toolbar-icon` and `--focus-ring`.
- **Monochrome Dark litmus test:** Always verify controls against **Monochrome Dark** (`--fill-accent: #FFFFFF`, `--fill-accent-foreground: #000000`). A thumb or dot that sits on the accent fill uses `bg-fill-accent-foreground`, never `bg-white`, so it keeps contrast on a white track (`AgentSlider`, and the checked `Switch`). The one exception is the off `Switch` thumb: it stays `bg-white` in every theme, like the system switch, because `bg-popover` all but vanishes on the Dark `bg-control-hover` track (an inline `check-aiden-rules` allowance records why).

---

## 3. Typography Rules

### 3.1 Font Stacks & Preferences

Users select font stacks in Appearance (`renderer/shared/appearance.ts:893-903`), applied via `--font-ui-family` (`font-sans`) and `--font-code-family` (`font-mono`):

- **UI fonts:** `system` (`-apple-system, BlinkMacSystemFont, "SF Pro Text", "Helvetica Neue", system-ui, sans-serif`), `rounded` (`"SF Pro Rounded", ...`), `humanist` (`"Avenir Next", Avenir, ...`).
- **Code fonts:** `sf-mono` (`ui-monospace, "SFMono-Regular", Menlo, Monaco, Consolas, monospace`), `menlo`, `monaco`. Terminal font validation probes monospace advance equality (`renderer/lib/ghostty-terminal/appearance-fonts.ts`).
- **Rendering:** `body` enables `font-feature-settings: "liga" 1, "calt" 1, "kern" 1`, `font-synthesis: none`, and `-webkit-font-smoothing: antialiased` (toggleable via `:root[data-font-smoothing="false"]`).

### 3.2 Dynamic Type Scale (Anchored to `--ui-font-size`)

Every UI text step scales from the user's `--ui-font-size` (`12–18px`, default `14px`) using Untitled's step ratios (`renderer/styles.css:294-309`):

| Tailwind Utility    | CSS Formula (`size` / `line-height`) | At 14px Default | Weight Pairing                  | Canonical Role                                                  |
| ------------------- | ------------------------------------ | --------------- | ------------------------------- | --------------------------------------------------------------- |
| `text-heading1`     | `+10px` / `+18px`                    | `24px / 32px`   | `font-semibold`                 | Focal stat metrics, top-level view headings                     |
| `text-heading2`     | `+4px` / `+10px`                     | `18px / 24px`   | `font-semibold`                 | `Dialog` & `AlertDialog` titles                                 |
| `text-large-strong` | `+2px` / `+10px`                     | `16px / 24px`   | `font-medium` / `font-semibold` | `SettingsDisclosure` titles, sub-page headings                  |
| `text-regular`      | `+0px` / `+6px`                      | `14px / 20px`   | `font-normal` (400)             | Body copy, inputs, textareas, menu items                        |
| `text-strong`       | `+0px` / `+6px`                      | `14px / 20px`   | `font-medium` (500) / `600`     | Button labels, field labels, card titles, Settings group titles |
| `text-small`        | `-2px` / `+2px`                      | `12px / 16px`   | `font-normal` (400)             | Descriptions, secondary copy, tabs, tables, sidebar meta        |
| `text-small-strong` | `-2px` / `+2px`                      | `12px / 16px`   | `font-medium` (500)             | Badges, compact labels, status pills                            |
| `text-mini`         | `-4px` / `+0px`                      | `10px / 14px`   | `font-normal` / `font-medium`   | `InlineMetadata`, `Kbd`, compact counts, beta pills             |
| `.code-font-sized`  | `var(--code-font-size)` (`10–18px`)  | `12px`          | `font-mono`                     | Code blocks, diffs, monospace wells, command logs               |

### 3.3 Typography Guardrails

- **Always use Aiden's dynamic steps** (`text-mini` through `text-heading1`), never Tailwind's fixed `text-xs`, `text-sm`, `text-base`, or literal `text-[13px]`/`text-[15px]`/`text-[16px]`.
- **`text-strong` and `text-small-strong` set size & line-height only, NOT `font-weight`:** Always pair them with `font-medium` or `font-semibold` (or use `<Text variant="strong" />` / `<Text variant="small-strong" />`, which include `font-medium`).
- **`text-regular-strong` does NOT exist** in `@theme inline` — always use `text-strong font-medium`.
- **Never use `text-strong` as a color utility:** It sets `font-size`, not color (use `text-primary`).
- **Use `tabular-nums`** on all changing counters, file sizes, diff totals (`+12 −4`), percentages, timers, and table numeric columns.
- **Settings H1 scaling:** `.settings-page-heading h1` scales dynamically with `--ui-font-size` via `clamp(20px, calc(var(--ui-font-size) * 1.85), 32px)` at `line-height: 1.25` (`letter-spacing: -0.025em`, `renderer/main/settings/settings.css:19`).

---

## 4. Layout Principles & Spacing

### 4.1 Workbench Shell Anatomy

- **Persistent `SplitView` (`renderer/components/ui.tsx:554-795`):**
  - Left sidebar: resizable `220–340px` (default `260px`) with `useResizeHandle` (`16px` arrow step, `40px` Shift+Arrow, `Home`/`End` bounds).
  - Below **`700px`** window width: sidebar collapses automatically and opens as a compact overlay sheet (`z-30 shadow-dialog`) with focus trap and `useLayer("sheet")`.
  - Top bar height: `52px` (`h-13`), accommodating macOS traffic lights / Linux window controls (`useTrailingWindowControlsClearance`).
- **Shared centered chat column (`.chat-content-column` + `.aiden-dock-inset`):**
  - Transcript, pending approvals, task/subagent row, and composer share `--chat-content-max-width`: `44rem` (Narrow), `52rem` (Default), `64rem` (Wide), or `none` (Full).
  - Inner horizontal gutter smoothly clamps from `--aiden-dock-gutter` (`6rem`) down to `--chat-column-gutter-min` (`1rem`) on narrow panes. Design mode overrides to `--design-mode-gutter: 16px` and `--chat-content-max-width: none`.
  - Wide inline visuals (`[data-layout="wide"]`) expand up to `--inline-visual-wide-max: 80rem` (`1.5rem` gutter) using container query units (`100cqi`).
- **Companion work surfaces:**
  - **Quick View:** Top-right stack of borderless raised cards; docks beside the chat column when space allows (`[data-chat-card-inset]`), otherwise floats without dimming or blocking the thread.
  - **Environment / Bot Panel:** Inline sibling column on wide windows, or right-side floating panel (`inset 12px`, starting below the top bar) on narrow windows without backdrop or focus trap.

### 4.2 Container-Query-First Responsiveness

Prefer CSS `@container` queries over viewport breakpoints so side panels, dialogs, and narrow split panes adapt to their own column width:

- `composer` (`@container composer`): collapses footer labels progressively at `560px` → `520px` → `460px` → `420px`.
- `chat-toolbar` (`@container chat-toolbar`): hides labels/chips at `600px` → `560px` → `500px` → `460px`.
- `settings-content` (`@container settings-content`): plugin grid drops from 2 cols to 1 col at `720px`; horizontal `Field` rows stack vertically at `540px` (direct `Switch` rows keep their trailing right column); sidebar picker stacks at `380px`.
- `usage-profile` (`@container usage-profile`): reflows 4-stat bar to 2×2 and lower split to 1 column at `660px`.

### 4.3 Spacing Rhythm

Built on Tailwind v4's `4px` base unit (`--spacing: 0.25rem`):

- **Micro / inline gaps:** `2px–6px` (`gap-0.5`, `gap-1`, `gap-1.5`) for toolbar clusters, icon+label pairs, and badge internals.
- **Control & row padding:** `8px–16px` (`p-2` to `p-4`); Settings rows use `--settings-row-inset: 16px`, `--settings-row-gap: 18px`, `min-height: 64px` (`py-3 px-4`).
- **Card & dialog padding:** `12px` (`Callout`), `16px` (`FieldSet` rows / approval wells), `20px 24px` (`Dialog` `px-6 py-5`).
- **Section rhythm:** `26px` below Settings page headings; `28px` (`mb-7`) between `FieldSet` / `SettingsDisclosure` groups (never add extra `gap-6` on parent wrappers around `FieldSet`, which creates double 52px gaps).

### 4.4 Z-Index Layering Stack

Escape dismissal order is owned by `renderer/lib/layer-stack.ts` (`panel` < `sheet` < `modal`/`menu`/`popover`). Semantic z-index custom properties live in `:root` (`renderer/styles.css:339-344`) and map to Tailwind via `z-(--z-*)`:

| Layer Tier                     | Live `:root` Token / Value              | Surfaces                                                                                                                                                                                                    |
| ------------------------------ | --------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Base canvas & main pane        | `z-0`                                   | `<main>`, composer base                                                                                                                                                                                     |
| Local sticky / card chrome     | `z-1` / `z-2` / `z-10`                  | Sidebar, transcript sticky headers, resize handles, floating canvas banners                                                                                                                                 |
| Docked overlays & dividers     | `--z-sticky: 20` (`z-(--z-sticky)`)     | Sidebar resize divider, compact sidebar backdrop, terminal drawer                                                                                                                                           |
| Overlaid sidebars & panels     | `--z-dropdown: 30` (`z-(--z-dropdown)`) | Compact overlaid sidebar, floating Environment panel                                                                                                                                                        |
| Inline overlays & dock         | `--z-overlay: 40` (`z-(--z-overlay)`)   | Leading window cluster, composer mention/history popovers, Live dock; floating Live ribbon (`45`), Design presentation overlay (`45`), Bot bubble host (`46`), floating browser & device mini-player (`48`) |
| Portaled overlays & modals     | `--z-modal: 50` (`z-(--z-modal)`)       | `Dialog`, `AlertDialog`, `DropdownMenu`, `ContextMenu`, `Popover`, `Select`, `Tooltip`, `CommandPalette`                                                                                                    |
| Onboarding & elevated popovers | `--z-popover: 60` (`z-(--z-popover)`)   | Full-window onboarding overlay, HoverCard                                                                                                                                                                   |
| Top-tier modals & hints        | `--z-toast: 70` (`z-(--z-toast)`)       | Onboarding-layer `Dialog`/`AlertDialog`, `InfoHint`, toasts; Linux `WindowControls` (`80`)                                                                                                                  |
| Live automation glow           | `2147483000` _(exception)_              | `.live-outline` (`pointer-events: none` window-edge perimeter)                                                                                                                                              |

### 4.5 Layout & Data Resilience Standards (`break-ui`)

Every desktop component must survive realistic worst-case data, narrow split panes, `18px` UI font scaling, and keyboard navigation (verified via `.agents/skills/break-ui/SKILL.md` and the dev-only **"Demo data / Worst case"** toggle in `npm run dev:sink`):

- **Container queries over viewport breakpoints:** Inside sidebars, Settings panes (`FieldSet` & `SettingsDisclosure` establish `@container`), the Bot Workbench (`~340–360px`), and dialogs/sheets, always use `@container` queries (`@max-[540px]:`, `@[540px]:`, `@max-[420px]:`) — **never** viewport `sm:`, `min-[560px]:`, or `max-[540px]:`, which stay multi-column on wide windows when the panel itself is narrow (`Field` in `ui.tsx:400` and all Settings/Bot views use `@container`).
- **Long-string overflow & tooltip contract:** Put `min-w-0` on flex/grid containers holding dynamic identifiers (100-char model IDs, repo paths, skill names, MCP vendors, layer titles), `min-w-0 truncate` (or `break-words`) on text labels, `shrink-0 whitespace-nowrap` on trailing badges and action clusters (`Badge` in `ui.tsx:224` enforces `shrink-0 whitespace-nowrap`), and a keyboard-focusable `Tooltip` exposing the full text whenever a primary identifier truncates (never a native `title`). For disabled icon buttons, keep the hint's information in the `aria-label` or a static `aria-describedby` because a natively `disabled` button cannot receive focus or pointer events.
- **Dynamic `--ui-font-size` (`12–18px`) resilience:** Avoid rigid widths (`w-34`, `w-[108px]`) and fixed text-bearing heights (`h-5`/`h-6`/`h-7`) that clip labels or descenders at `18px` — use `min-w-* w-auto` and `min-h-*` with vertical padding (as enforced by `Button`, `SelectTrigger`, `Badge`, and `Status`). Fixed-size utility windows (e.g., `280×56px` Dictation Pill) clamp `--ui-font-size` to `12–15px` and clamp multi-line errors with `line-clamp-2` + `title`.
- **Numeric stability & singular pluralization:** Apply `tabular-nums` to all ticking counters, pagination readouts (`9 of 48` → `10 of 48`), queue badges, byte sizes, and timers so neighboring controls never jitter horizontally; pluralize singular counts cleanly (`1 request`, never `1 requests`).
- **Non-clipping keyboard focus containers:** Because `renderer/styles.css:907` draws `+2px !important` outward outlines, keep grouped cards `overflow-visible` (matching `FieldSet` and `SettingsDisclosure` in `ui.tsx`), use `FieldRowButton` (or `[--keyboard-focus-offset:-2px]`) on edge-flush buttons/rows inside rounded containers, and give horizontal scroll strips (such as `.image-viewer-filmstrip`) at least `6px` vertical padding so outward rings are never sliced.
- **Deep trees, large lists & broken images:** Cap tree nesting indentation (`Math.min(depth, 6) * 12px`) and keep idle hover actions out of resting layout width (`group-hover/layer:flex group-focus-within/layer:flex`); paginate/limit lists exceeding ~50 items with `useListLimit` / `limitRows` (never run `O(N)` `getBoundingClientRect()` per keypress); attach an `onError` handler to every `<img>` falling back to a quiet semantic placeholder (`bg-well text-tertiary` + `ImageOff`, matching `BotAvatar`, `BrowserPanel`, `Images Studio`, and `Quick Chat`).

---

## 5. Elevation & Depth

Aiden uses a restrained **9-step elevation ladder** (`renderer/styles.css:438-448, 532-542`) paired with borderless fills. In dark mode, floating overlays gain a subtle `0.5px` light hairline (`rgb(255 255 255 / 0.14–0.16)`) for crisp separation without heavy borders.

| Token (`:root`)               | Tailwind Utility         | Light Shadow                                                                            | Dark Shadow                                                                                | Intended Surfaces                                                                                    |
| ----------------------------- | ------------------------ | --------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------- |
| `--elevation-control`         | `shadow-control`         | `0 1px 2px -1px rgb(0 0 0 / .1), 0 4px 10px -8px rgb(0 0 0 / .16)`                      | `0 1px 3px -1px rgb(0 0 0 / .58), 0 5px 12px -9px rgb(0 0 0 / .78)`                        | Filled/accent/destructive/glass buttons, Settings cards, active segmented item, switch/slider thumbs |
| `--elevation-control-hover`   | `shadow-control-hover`   | `0 2px 5px -2px rgb(0 0 0 / .16), 0 7px 14px -10px rgb(0 0 0 / .2)`                     | `0 2px 6px -2px rgb(0 0 0 / .7), 0 8px 16px -11px rgb(0 0 0 / .88)`                        | Hover state of elevated controls & theme tiles                                                       |
| `--elevation-control-pressed` | `shadow-control-pressed` | `inset 0 1px 2px rgb(0 0 0 / .14)`                                                      | `inset 0 1px 2px rgb(0 0 0 / .68)`                                                         | Pressed buttons, unchecked switch/checkbox wells                                                     |
| `--elevation-popover`         | `shadow-popover`         | `0 0 0 .5px rgb(0 0 0 / .12), 0 3px 7.5px rgb(0 0 0 / .12), 0 0 20px rgb(0 0 0 / .035)` | `0 0 0 .5px rgb(255 255 255 / .14), 0 3px 8px rgb(0 0 0 / .58), 0 0 20px rgb(0 0 0 / .16)` | Popovers, menus, tooltips, Quick View cards, floating browser, Bot bubbles                           |
| `--elevation-toast`           | `shadow-toast`           | `0 4px 12px rgb(0 0 0 / .1)`                                                            | `0 4px 12px rgb(0 0 0 / .54)`                                                              | Sonner toasts                                                                                        |
| `--elevation-dialog`          | `shadow-dialog`          | `0 0 0 .5px rgb(0 0 0 / .14), 0 16px 32px -8px rgb(0 0 0 / .3)`                         | `0 0 0 .5px rgb(255 255 255 / .14), 0 16px 32px -8px rgb(0 0 0 / .72)`                     | Compact overlaid sidebar, secondary floating sheets                                                  |
| `--elevation-modal`           | `shadow-modal`           | `0 0 0 .5px rgb(0 0 0 / .16), 0 20px 44px -10px rgb(0 0 0 / .38)`                       | `0 0 0 .5px rgb(255 255 255 / .16), 0 22px 48px -10px rgb(0 0 0 / .78)`                    | `Dialog`, `AlertDialog`, Command palette                                                             |
| `--elevation-onboarding`      | `shadow-onboarding`      | `0 20px 44px -10px rgb(0 0 0 / .38)`                                                    | `0 22px 48px -10px rgb(0 0 0 / .78)`                                                       | Onboarding-layer dialogs (no hairline)                                                               |
| `--elevation-composer`        | `shadow-composer`        | `0 2px 8px rgb(0 0 0 / .12)`                                                            | `0 2px 8px rgb(0 0 0 / .45)`                                                               | Chat composer & inline approval shell                                                                |

- **Opaque backing rule:** Any floating alert, card, or selected canvas node drawn over busy content (canvas dot grid, scrolling transcript) must sit on an **opaque** `bg-popover` base (layer translucent status/selection tints on top via `linear-gradient(...)` or nested wrapper) and carry `shadow-popover`.
- **Glass / vibrancy:** `.glass-surface` and `.gemini-live-hud` apply `blur(12px)` (`.glass-surface`: `var(--glass-fill)` + `blur(12px) saturate(1.2)`); `.scroll-area-header` applies `var(--surface-background)` + `blur(12px) saturate(1.08)` with a 16px bottom fade.
- **Dark-mode HUD shadow parity:** Both `.aiden-live-trigger` and `.gemini-live-hud` include `:root.dark` elevation overrides with a `0.5px` light hairline (`rgb(255 255 255 / 0.14)`) and deep dark shadow (`renderer/styles.css:2795, 3104`).

---

## 6. Shapes & Radii

### 6.1 Canonical Radius Scale (`renderer/styles.css:264-274`)

| Token (`@theme inline`) | Tailwind Utility   | Value    | Corner Shape   | Canonical Usage                                                                                                                                           |
| ----------------------- | ------------------ | -------- | -------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--radius-xs`           | `rounded-xs`       | `4px`    | round          | Micro-indicators, heatmaps, legend squares, focusable inline links                                                                                        |
| `--radius-sm`           | `rounded-sm`       | `6px`    | round          | `Checkbox`, `Kbd`, compact tags, dense inline chips                                                                                                       |
| `--radius-menu`         | `rounded-menu`     | `8px`    | round          | Menu/dropdown items, segmented items, tabs, tooltips, small `SelectTrigger`, inline compact notices                                                       |
| `--radius-control`      | `rounded-control`  | `12px`   | round          | `Input`, `Textarea`, `SelectTrigger`, `ListSearchField`, `Segmented` track, thumbnails, attachment chips                                                  |
| `--radius-card`         | `rounded-card`     | `12px`   | round          | Cards, `Callout`, `RadioChoiceCard`, `FieldSet` default, toasts, inline visual frames, workflow cards                                                     |
| `--radius-popover`      | `rounded-popover`  | `12px`   | round          | Popovers, menus, dropdown containers, floating cards                                                                                                      |
| `--radius-button`       | `rounded-button`   | `16px`   | **`squircle`** | Every `Button`, `[data-slot="button"]`, `.squircle-control`                                                                                               |
| `--radius-dialog`       | `rounded-dialog`   | `16px`   | round          | `Dialog`, `AlertDialog`, `.settings-card` (`--settings-card-radius: 16px`)                                                                                |
| `--radius-sheet`        | `rounded-sheet`    | `24px`   | round          | Large sheets, floating device mini-player                                                                                                                 |
| `--radius-composer`     | `rounded-composer` | `32px`   | **`squircle`** | `.composer-shell` (chat composer & approval card); nested `.approval-well` = `calc(32px - 16px) = 16px` squircle; `.approval-icon-tile` = `14px` squircle |
| `--radius-pill`         | `rounded-pill`     | `9999px` | round          | `Badge`, `Status`, `Switch` track/thumb, `Slider`/`Progress` tracks, Live ribbon pill                                                                     |

### 6.2 Shared Squircle Action Rule & Opt-Outs

`renderer/styles.css:856-872` globally applies `border-radius: var(--radius-button); corner-shape: squircle;` to `:root :is(button, [role="button"], [data-slot="button"], .squircle-control):where(:not([role="switch"]):not([role="radio"]):not([role="checkbox"]):not([data-shape="circle"]):not([data-shape="flush"]):not(.no-squircle))`:

- **All labeled and icon-only buttons share this single squircle shape.** Do not invent circular or pill button variants (use `Button` with `iconOnly` for icon actions).
- **Joined action groups:** Wrap direct `Button` children in `.squircle-control.squircle-action-group` for 16px outer squircle corners and clean square internal seams (`overflow: visible` so focus outlines and menus are never clipped).
- **Explicit non-action shape opt-outs:** Because `styles.css:856` is unlayered at specificity `(0,2,0)`, Tailwind utilities like `rounded-full` or `rounded-none` on a raw `<button>` or `[role="button"]` are overridden to `16px squircle` unless opted out. Use:
  - `data-shape="circle"` for circular non-action targets (e.g., `InfoHint` trigger, 52px `.bot-bubble-head`, 10px `.image-port` handles) → sets `border-radius: var(--radius-pill); corner-shape: round;`.
  - `data-shape="flush"` for full-width flush rows (`FieldRowButton`) or full-bleed backdrops (`SplitView` scrim) → sets `border-radius: 0; corner-shape: round;`.
  - `.no-squircle` for custom non-squircle radii (`corner-shape: round`).
- **Overflow discipline:** Keep `overflow: visible` on buttons, action groups, and card wrappers so shadows, badges, menus, and outward focus rings are never clipped.

---

## 7. Component Stylings

Reuse shared primitives from `renderer/components/ui.tsx`, `renderer/components/ui-primitives.tsx`, `renderer/components/ui-info-hint.tsx`, and `renderer/components/list-search-field.tsx` before writing custom markup. Verify states (including `contrast`, `reduceMotion`, `uiFontSize` `12–18px`, and the dev-only **"Demo data / Worst case"** stress toggle) in `npm run dev:sink` (`component-sink.html`).

### 7.1 `Button` (`renderer/components/ui.tsx:88-138`)

- **Geometry:** `rounded-button` (`16px` squircle), `border-0`, `text-strong`, `disabled:opacity-45 disabled:pointer-events-none`.
- **Sizes:** Text-bearing sizes use `min-h-7`/`min-h-8`/`min-h-9` + vertical padding (`small` `min-h-7 px-3 gap-1.5`, 16px icon; `medium` `min-h-8 px-4 gap-1.5`, 18px icon; `large` `min-h-9 px-5 gap-2`, 20px icon) so `18px` UI font never clips labels. `iconOnly` keeps fixed square dimensions (`h-7 w-7`, `h-8 w-8`, `h-9 w-9`, `aspect-square px-0`).
- **Press feedback:** Every `[data-slot="button"]` settles `1px` downward on `:active` (`--motion-press-distance`) when Reduce Motion is off. Deliberate CTAs may pass `pressFeedback` (`scale: 0.96`).

| Variant              | Rest                                                                       | Hover                                       | Active / Focus-Visible Fill                                            | Role                                                                                                         |
| -------------------- | -------------------------------------------------------------------------- | ------------------------------------------- | ---------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| `filled` _(default)_ | `bg-control text-primary shadow-control`                                   | `bg-control-hover shadow-control-hover`     | `bg-control-active shadow-control-pressed`                             | Secondary / neutral actions, Cancel, Deny                                                                    |
| `accent`             | `bg-fill-accent text-fill-accent-foreground shadow-control`                | `bg-fill-accent-hover shadow-control-hover` | `bg-fill-accent-active shadow-control-pressed`                         | Primary CTA, Save, Send, Allow once                                                                          |
| `destructive`        | `bg-fill-danger text-fill-danger-foreground shadow-control`                | `bg-fill-danger-hover shadow-control-hover` | `bg-fill-danger-active shadow-control-pressed`                         | Destructive actions (auto-sets `data-live-guard="confirm"`)                                                  |
| `bar`                | `bg-transparent text-toolbar-icon`                                         | `bg-list-hover text-primary`                | `bg-list-selection text-primary` (also `aria-pressed`/`aria-expanded`) | **All top-bar & window-chrome actions** (`size="small"`, 28px)                                               |
| `transparent`        | `bg-transparent text-primary`                                              | `bg-list-hover`                             | `bg-list-selection`                                                    | Quiet inline actions, row overflow triggers, disclosure headers                                              |
| `muted`              | `bg-control/50 text-primary`                                               | `bg-control`                                | `bg-control-hover shadow-control-pressed`                              | Low-emphasis filled action without resting shadow                                                            |
| `glass` / `toolbar`  | `.glass-surface` + `shadow-control` (`text-primary` / `text-toolbar-icon`) | `bg-control/70 shadow-control-hover`        | `bg-control-active shadow-control-pressed`                             | Floating glass controls over canvas/media (do **not** use `toolbar` in standard window top bars — use `bar`) |

_(Note: `variant="glassAccent"` is a deprecated alias deduplicated with `accent` — always use `accent`.)_

### 7.2 Text Fields (`Input`, `Textarea`, `SelectTrigger`, `ListSearchField`, `CommandInput`)

- **`Input` (`ui.tsx:140-160`) & `Textarea` (`ui.tsx:162-182`):**
  - Rest: `h-8` (or `min-h-16` / `density="compact"` `min-h-7`), `rounded-control`, `border border-field`, `bg-input`, `px-3`, `text-regular text-primary`, `placeholder:text-secondary`.
  - Hover: `hover:border-primary/30`.
  - Focus: **`focus:bg-control` + caret only — NO focus border, outline, or ring** (`styles.css:891` strips `:focus-visible` outline on text inputs; `check-aiden-rules.mjs` `text-input-focus-ring` rejects focus ring/border utilities).
  - Invalid: `aria-invalid:bg-status-red-surface` (soft red fill, no red border).
  - Disabled: `disabled:cursor-not-allowed disabled:opacity-45`.
- **`SelectTrigger` (`ui.tsx:2491-2515`):** Mirrors `Input` rest/hover/focus styling (`min-h-8 py-1` default; `size="small"` `min-h-7 rounded-menu px-2 py-0.5` — use `size="small"` in Settings rows).
- **Search fields (`ListSearchField` & `CommandInput`):**
  - **`ListSearchField`** (`renderer/components/list-search-field.tsx`): Canonical standalone & Settings search input (`type="search"`, borderless filled `bg-input focus-within:bg-control`, `min-h-8 py-1`, `fullWidth`, `clearable`, `placeholder`, `ariaLabel`, `inputRef`, `@max-[540px]:` container stacking).
  - **`CommandInput`:** Borderless inside popovers (`h-9` + bottom `border-separator`).

### 7.3 Badges, Status & Callouts (Borderless Semantic Fills)

- **`Badge` (`ui.tsx:224-262`):** `inline-flex shrink-0 whitespace-nowrap items-center rounded-pill border-0` with `size="default"` (`min-h-6 px-2 py-0.5 text-small-strong`) or `size="compact"` (`min-h-5 px-1.5 py-0.5 text-mini`), plus optional `size-3.5` leading icon. Colors: `gray` (`bg-control`), `green` (`bg-status-green-surface text-status-green`), `red` (`bg-status-red-surface text-status-red`), `blue` (`bg-status-accent-surface text-status-accent`), `warning` (`bg-status-warning-surface text-status-warning`).
- **`Status` (`ui.tsx`):** `inline-flex min-h-6 shrink-0 items-center whitespace-nowrap`, with `variant="error"` using `bg-status-red-surface text-status-red`.
- **`Callout` (`ui.tsx:264-282`):** `rounded-card bg-well p-3` (neutral default — omit `color` or pass `"gray"`, **never** `color="neutral"`). Semantic colors (`red`, `green`, `blue`, `warning`) apply `bg-status-*-surface text-status-*` with zero border.
- **Always pair status surface with matching status text** (`bg-status-warning-surface` + `text-status-warning`, never `text-support-warning`). Never draw a colored border or stripe around a badge, alert, or row.

### 7.4 Selection, Interactive Rows & Data Controls (`ui.tsx` & `ui-primitives.tsx`)

- **`Switch` (`ui.tsx:2560-2576`):** `h-6 w-10 rounded-pill bg-control-hover shadow-control-pressed` → checked `bg-fill-accent shadow-control`; thumb `size-5 rounded-pill bg-white shadow-control` (white in every theme, like the system switch) → checked `bg-fill-accent-foreground` (Monochrome Dark safe).
- **`Checkbox` (`ui-primitives.tsx:111-143`):** `size-4 rounded-sm bg-control-hover shadow-control-pressed` → checked `bg-fill-accent` + `text-fill-accent-foreground` check. Never use raw `<input type="checkbox">`.
- **`RadioGroup` / `RadioGroupItem` (`ui.tsx`):** `size-4 rounded-full border-0 bg-control-hover shadow-control-pressed` (the same empty recessed well as an unchecked `Checkbox`; `hover:bg-control-active`) → checked `bg-fill-accent shadow-control` with `size-1.5 bg-fill-accent-foreground` dot. Never fill an unchecked radio with a text color such as `bg-tertiary`.
- **`RadioChoiceCard` (`ui.tsx:2630`):** Canonical borderless radio choice card (`value`, `title`, `description`, `badge`, `trailing`, `disabled`, `radioProps`). Communicates selection via `RadioGroupItem` + `bg-list-selection` (zero borders, zero `focus-visible:ring-2` stacking, zero `cursor-pointer`).
- **`FieldRowButton` (`ui.tsx:470`):** Canonical full-width interactive card row (`leading`, `title`, `description`, `trailing`, or custom `children`) with `data-shape="flush"`, `hover:bg-list-hover`, and inset `[--keyboard-focus-offset:-2px]`.
- **`Segmented` & `Tabs` (`ui-primitives.tsx:28-109`):** `Segmented` track (`rounded-control bg-control p-0.5`) with `h-7 rounded-menu` items (`data-[state=checked]:bg-popover shadow-control`). `Tabs` strip uses `h-7 rounded-menu` triggers (`data-[state=active]:bg-control text-primary`).
- **`Slider` & `Progress` (`ui-primitives.tsx:145-232`):** `h-1 rounded-pill bg-control` track, `bg-accent` range/indicator (`Progress` animates via GPU-composited `transform: scaleX(...)` with `origin-left` and `motion-reduce:transition-none`), `size-4 rounded-full bg-popover shadow-control` thumb.
- **Data display:** `Text` (variants `"heading1" | "heading2" | "large-strong" | "regular" | "strong" | "small" | "small-strong" | "mini"`), `Stat`, `DataTable` (inset `border-separator`, `tabular-nums`), `Kbd` (`rounded-sm bg-control px-1.5 py-0.5 text-mini text-secondary`), `EmptyState` (title + secondary copy + optional single `Button`, `role="alert"` for failures).

### 7.5 Overlays, Dialogs, Menus & Toasts

- **`Dialog` (`ui.tsx:1804-1944`):** `rounded-dialog bg-popover px-6 py-5`, `shadow-modal` (`shadow-onboarding` on `layer="onboarding"`), `text-heading2 font-semibold` title, `text-regular text-secondary` description, scrollable body, right-aligned `filled` Cancel + `accent` Confirm footer. Sizes: default `440px`, `large` `680px`, `wide` `860px` (all `max-h-[85vh]`), `full` (`96vw × max-h-[94vh]`).
- **`AlertDialog` (`ui.tsx:1946-2036`):** Required for every irreversible/destructive confirmation (`confirmVariant="destructive"`). Never build destructive confirmations with `<Dialog confirmHidden>` and neutral inline buttons.
- **Menus & Popovers (`DropdownMenu`, `ContextMenu`, `Popover`, `Select`, `Command`):** Borderless `rounded-popover bg-popover shadow-popover`. Highlighted menu rows use `bg-fill-accent text-fill-accent-foreground` (or `bg-fill-danger text-fill-danger-foreground` for destructive items), turning all row text and icons to the foreground token.
- **`Tooltip` (`ui-primitives.tsx:234-262`) & `TooltipProvider` (`ui.tsx:66-68`):** One root `TooltipProvider` (`delayDuration={300}`, `skipDelayDuration={400}`); content declares `data-slot="tooltip-content"` and `origin-[var(--radix-tooltip-content-transform-origin)]` (`rounded-menu bg-popover px-2.5 py-1.5 text-small text-primary shadow-popover`). Never nest extra `TooltipProvider`s or override `delayDuration`.
- **Toasts (`Toaster`, `ui.tsx:59-61` & `styles.css:2039-2101`):** Sonner `position="top-center" offset={52}`, borderless `rounded-card bg-popover shadow-toast`. Action buttons (`Undo`, `Open`, `Retry`) are restyled to match `Button size="small" variant="filled"`.

### 7.6 Domain Signatures: Approval Card, Composer, Banner Stack & Inbox Rows

- **Composer & Approval Card (`.composer-shell`):** Both share `--radius-composer: 32px` squircle + `bg-popover` + `shadow-composer` aligned to `.chat-content-column`. Workspace/branch/PR chips float in a borderless eyebrow strip (`[data-composer-eyebrow]`) directly above `.composer-shell` with no backdrop blur. Focus deepens `.composer-shell` by 2% (`color-mix(in srgb, var(--surface-popover) 98%, var(--text-primary))`) with no outline. Approvals open on explicit click or keyboard action (never pointer hover), and `ContextMeter` stays hidden while context pressure is healthy (`<80%`) in card-deck view. Approval wells use `.approval-well` (`calc(32px - 16px)` squircle, `bg-well`), `.approval-icon-tile` (`14px` squircle), `filled` Deny (initial focus) + `accent` Allow once (or `.squircle-action-group` split menu).
- **Magnetic Turn-Card Chat View (`chatViewStyle: "cards" | "classic"`, default `"classic"`, opt-in via Settings → Experiments → Chat bubbles):** Renders one prompt+reply turn card at a time (`TurnDeck`) with a bounded left-edge hover-scrub dot rail (capped at 11 visible dots), calm asymmetric bubbles (user right-aligned `bg-control`; assistant left-aligned `bg-popover shadow-popover` showing a single working bubble during execution and pure synthesized final prose once answering), and an opt-in Work Trace popover (`TurnWorkTracePopover`) for raw thinking and tool activity. Docked beneath the assistant bubble, `OutcomeShelf` defaults to bare-minimum micro-pills (`N files`, `Checks`, subagent count, compact image thumbs) with a `Details`/`Less` toggle to expand rich horizontal cards; clicking file outcomes opens the sidebar `ReviewPanel` focused on that turn's files with a dismissible `"From this reply (N)"` filter.
- **Composer Banner Stack (`ComposerBannerStack` / `ComposerBanner` in `renderer/components/composer-banner-stack.tsx` & `composer-banner.tsx`):**
  - **Fixed top-to-bottom priority order:** `environment` (workspace, host availability, spending, onboarding — farthest from the composer) → `status` (session progress, floating task/subagent row, side questions, expiry/recovery, consent prompts — middle) → `attention` (pending approvals, interactive handoffs, composer-adjacent cards — bottom, directly above the composer).
  - **Exclusive prompts (`exclusivePrompt`):** When true (for example while an active questionnaire replaces the composer), `environment` and `status` slots are automatically suppressed unless opted in with `keepDuringExclusivePrompt`, while `attention` slots stay visible unless opted out with `suppressDuringExclusivePrompt`.
  - **Shrink & overflow protection:** `ComposerBannerStack` uses `flex min-h-0 flex-col justify-end` (matching `ScrollAreaFooterStack`) without `position: relative` (preserving `ComposerFloatingRow` `bottom-full` anchoring), `attention` banners set `flex-shrink: 0`, and scrollable approval cards hold a `min-h-[min(11rem,35dvh)]` floor so lower-priority `environment`/`status` banners leave through the top first instead of crushing a pending approval.
  - **Surface modes & slots:** `layout="attached"` aligns on `aiden-dock-inset chat-content-column`, spaces distinct cards by `0.5rem` (via `~` across any out-of-flow `[data-composer-banner-overlay]`), and joins consecutive attached `ComposerBanner`s edge-to-edge with a `1px` `--border-separator` seam; `layout="detached"` renders standalone `rounded-card shadow-control` cards with `gap-2` for floating windows. `ComposerBannerSlot` must be a direct child of `ComposerBannerStack` (or inside a `React.Fragment`); nested slots throw instead of silently demoting.
  - **Motion & overflow details:** `ComposerBanner` reuses `aiden-agent-event-in` (`var(--motion-duration) var(--motion-easing)`) gated on `:root[data-reduce-motion="false"]`. `ComposerBannerNoticeText` uses a shared `Button` (`variant="transparent" size="small" iconOnly`) with `PopoverAnchor` and `onOpenAutoFocus` / `onCloseAutoFocus` prevented so hovering never steals composer focus.
- **Rust app:** `BannerStack` / `ComposerBanner` in `aiden-ui` keep the same order on every composer, Quick Chat included. In Chat bubbles the shelf's toggle reads `Details` / `Hide details`, an image is a filename pill, and a file outcome opens Review at the first file of that turn.
- **Inbox Rows (`data-chat-row-layout="inbox"`):** Two-line compact rows (meta + trailing status on line 1; title in medium weight when unread on line 2). "Needs you" uses a borderless soft `bg-status-warning-surface` or `bg-status-red-surface` pill — never a colored row border or stripe.

---

## 8. Do's and Don'ts

### Hard Guardrails (Enforced by `npm run check:aiden-rules` & Code Review)

| Category             | Do                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            | Don't                                                                                                                                                                                                                                                                                                                                                          |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Colors & Themes**  | Use semantic tokens (`bg-popover`, `text-primary`, `bg-fill-accent`, `bg-status-red-surface`, `bg-scrim`) and test Light, Dark, and **Monochrome Dark**. _(Lint: `no-raw-color-literal`)_                                                                                                                                                                                                                                                                                                                     | Hardcode `#hex`, `rgb()`, `bg-white`, `bg-black`, `bg-zinc-*`, or paint text-ink tokens (`bg-secondary`) as surfaces.                                                                                                                                                                                                                                          |
| **Borders & Status** | Communicate cards, badges, alerts, and `RadioChoiceCard` selections via fill, elevation, icons, and labels. Keep inset `border-separator` between rows. _(Lint: `no-decorative-status-border`)_                                                                                                                                                                                                                                                                                                               | Add decorative colored borders/outlines (`border-red-*`, `border-accent`, `inset 0 0 0 1px`) to cards, badges, alerts, or radio choice cards.                                                                                                                                                                                                                  |
| **Text-Entry Focus** | Keep the resting `border-field` unchanged and deepen fill (`bg-input` → `focus:bg-control`) + caret; use `ListSearchField` for search bars. _(Lint: `text-input-focus-ring`)_                                                                                                                                                                                                                                                                                                                                 | Add `focus:ring-*`, `focus:outline-*`, `focus:border-*`, or accent focus shadows on `<input>`, `<textarea>`, `Input`, or `Textarea`.                                                                                                                                                                                                                           |
| **Non-Text Focus**   | Rely on the global neutral `2px solid var(--focus-ring) !important` (`styles.css:905`). Use `FieldRowButton` or `--keyboard-focus-offset: -2px` for inset rings. _(Lint: `no-stacked-focus-ring`)_                                                                                                                                                                                                                                                                                                            | Stack `focus-visible:ring-2` (double rings), use `focus-visible:outline-accent`, write raw `outline-offset` (overridden by `!important`), or clip rings with `overflow-hidden`.                                                                                                                                                                                |
| **Buttons & Shapes** | Use `Button` (`ui.tsx`) with `variant="bar" size="small"` in top bars and `iconOnly` for icon buttons; group split buttons in `.squircle-action-group`; opt out non-action shapes via `data-shape="circle"\|"flush"` / `.no-squircle`.                                                                                                                                                                                                                                                                        | Create pill/circle button variants, raw `<button>` actions with `rounded-full`/`rounded-control`, or `variant="toolbar"` in normal window top bars.                                                                                                                                                                                                            |
| **Typography**       | Use `text-mini`..`text-heading1` and `.code-font-sized` so user font-size preferences scale the whole app.                                                                                                                                                                                                                                                                                                                                                                                                    | Use fixed Tailwind `text-xs`, `text-sm`, `text-[15px]`, or non-existent `text-regular-strong`.                                                                                                                                                                                                                                                                 |
| **CSS Token Scope**  | In feature `.css` files, reference `:root` tokens (`var(--surface-popover)`, `var(--text-primary)`, `var(--border-separator)`).                                                                                                                                                                                                                                                                                                                                                                               | Reference Tailwind `@theme inline` aliases (`var(--color-*)`, `var(--radius-*)`) in standalone CSS where `:root` emission is not guaranteed.                                                                                                                                                                                                                   |
| **Icons & Loading**  | Use `MemoryCardIcon` for Memory, `ProviderIcon` for models/providers, `AidenActivityMark` for agent activity, and shaped skeletons for first reads. _(Lint: `no-brain-icon`)_                                                                                                                                                                                                                                                                                                                                 | Import/draw any brain icon or illustration; use `<Cpu>`/`<Bot>` for models; show `Loader2 animate-spin` on reads or unguarded by `motion-safe:`.                                                                                                                                                                                                               |
| **Motion**           | Use `--motion-duration` / `--motion-fast-duration` / `--motion-exit-duration` / `--motion-large-duration` and `ease-standard` / `ease-emphasized` / `ease-decelerate`; gate on `:root[data-reduce-motion]` or `motion-safe:`. _(Lint: `literal-motion`)_                                                                                                                                                                                                                                                      | Write literal `cubic-bezier()` outside token definitions, use `ease-in` exits, query `@media (prefers-reduced-motion)` alone, or use unmounted-timer exits instead of `usePresence`.                                                                                                                                                                           |
| **Layers & Focus**   | Use `useLayer()` / `hasOpenLayer()` for Escape and overlay queries, and `returnFocus()` after closes. _(Lint: `no-dialog-dom-sniff`)_                                                                                                                                                                                                                                                                                                                                                                         | Sniff `[data-state="open"]` / `[role="menu"]` in the DOM, or call bare `element.focus()` on close.                                                                                                                                                                                                                                                             |
| **Hooks & Effects**  | Keep renders pure: use `useStableCallback()` (`renderer/lib/use-stable-callback.ts`) for stable event/subscription handlers, sync non-callable refs in `useInsertionEffect`/`useLayoutEffect`, derive state during render, or document external-system effect syncs inline with `// check-aiden-rules: allow no-unreasoned-state-sync <why>`. _(Lint: `react-hooks/rules-of-hooks` error, `react-hooks/exhaustive-deps` warn, `no-render-ref-write`, `no-unreasoned-state-sync`, `no-hookless-use-function`)_ | Mutate `.current` during render (including `useMemo` or class `render()`), call `useStableCallback` during render or in an earlier `useInsertionEffect`, wrap a callback in `useStableCallback` to silence `exhaustive-deps` when inputs should re-run an effect/memo, sync derived state synchronously in `useEffect`, or prefix hookless helpers with `use`. |

---

## 9. Motion, Compositor Performance & Animation Removal

Authoring, reviewing, tuning, and subtracting motion are governed by four repo skills: `.agents/skills/animate/SKILL.md`, `.agents/skills/review-animations/SKILL.md`, `.agents/skills/remove-animations/SKILL.md`, and `.agents/skills/animation-performance/SKILL.md`. Aiden uses **pure CSS (`@starting-style`, transitions, keyframes) + Web Animations API** — never `motion/react`, `@base-ui/react`, or `vaul`.

### 9.1 Motion Token Vocabulary (`renderer/styles.css:327-338`)

- **Small motion (controls, menus, dialogs, popovers, toggles):** `--motion-duration: 200ms` + `--motion-easing: cubic-bezier(0.16, 1, 0.3, 1)` (`duration-(--motion-duration) ease-standard`).
- **Fast & exit motion (hover lifts, tooltips, streaming reveals, crisp exits):** `--motion-fast-duration: 120ms`, `--motion-exit-duration: 120ms` + `--motion-decelerate-easing: cubic-bezier(0, 0, 0.2, 1)` (`duration-(--motion-fast-duration) ease-decelerate`).
- **Large motion (panels, drawers, disclosures, Quick View entry):** `--motion-large-duration: 360ms` + `--motion-large-easing: cubic-bezier(0.22, 1, 0.36, 1)` (`duration-(--motion-large-duration) ease-emphasized`).
- **Micro-geometry:** `--motion-popup-scale: 0.96`, `--motion-press-distance: 1px` (`Button` global `:active` settle; opt-in `pressFeedback` adds `scale: 0.96`).
- **Literal-bezier ratchet (`scripts/check-aiden-rules.mjs` `literal-motion`):** Never write literal `cubic-bezier()` outside `--motion-*`/`--ease-*` definitions. `scripts/aiden-rules-allowlist.json` is ratcheted to `max: 10` on `renderer/styles.css` (activity marks shared with iOS/Android + image-scan choreography only; `.reasoning-body` and `.aiden-live-trigger` use `--motion-*` tokens).

### 9.2 Reduce Motion & Presence Contract

- **App-owned attribute:** The appearance runtime writes `:root[data-reduce-motion="true"|"false"]`, folding in OS `prefers-reduced-motion` **only** when the user's setting is `System`. An explicit `On` or `Off` overrides the OS.
- **CSS & utility gating:** Always use Tailwind's redefined `motion-safe:` / `motion-reduce:` variants (`styles.css:4-5`) or `:root[data-reduce-motion="false"|"true"]` — **never** `@media (prefers-reduced-motion)` alone. Prefix every remaining justified `animate-spin` / `animate-pulse` utility with `motion-safe:` (or `motion-reduce:animate-none`).
- **Zero-duration behavior:** Under `data-reduce-motion="true"`, `--motion-duration`, `--motion-fast-duration`, `--motion-exit-duration`, and `--motion-large-duration` all resolve to `0ms`, and a global rule collapses transitions/animations to `0.001ms` so `transitionend` still fires (excluding `.aiden-mark` and `.image-scan-result`, which freeze on their still pose / keep a 260ms opacity fade).
- **Scripted & canvas motion:** Read `prefersReducedMotion()` (`renderer/lib/appearance-runtime.ts`) or `useReduceMotion()` (`renderer/lib/use-reduce-motion.ts`) and subscribe to `APPEARANCE_CHANGE_EVENT` (never a `setTimeout` polling loop). Headless snapshot shells (`renderer/visual-snapshot/main.tsx`) stamp `data-reduce-motion="true"` before render.
- **Exit lifecycle:** Use `usePresence(present, ref)` (`renderer/lib/use-presence.ts`) or `ToolbarPresence` (`renderer/components/toolbar-presence.tsx`) instead of fixed unmount timers.

### 9.3 Compositor-Only & Frame-Budget Standards

- **Compositor properties only on hot paths:** Animate `transform` (`translate3d`, `scale`, `rotate`), `opacity`, and `clip-path`. Never animate `width`, `height`, `max-height`, `margin`, `padding`, `left`/`top`, `background-position`, `@property` full-viewport `conic-gradient`, `filter: blur()`, or `transition-all` (`0` occurrences — keep zero tolerance) on hot paths (streaming transcripts, drawers, sidebars, progress bars, streaming activity rows, voice waveform bars, live outlines).
  - _Shipped implementations:_ `Progress` animates via `transform: scaleX(...)` with `origin-left`; `.terminal-drawer` enters via single interruptible `@starting-style` `transform: translateY(16px)` + `opacity` (no colliding `height` keyframes/transition); `aiden-agent-event-in/out` uses pure `opacity` + `translateY` (no `filter: blur`); `.live-outline` rotates a GPU-composited conic layer (`transform: rotate(360deg)`) behind a stationary 4-edge gradient mask with `:root[data-document-hidden]` pause; `[data-chat-card-inset] .chat-content-column` has no `margin-left`/`max-width` reflow transition; `pill-app.tsx` animates waveform bars via `transform: scaleY(...)` gated by `prefersReducedMotion()`.
- **Single interruptible transitions:** Never stack a CSS `transition` and a CSS `@keyframes` animation on the same property; use one interruptible transition (`@starting-style` for enter) so rapid toggles reverse smoothly from the current visual frame.
- **Backdrop-blur discipline:** Floating HUD glass (`.glass-surface`, `.gemini-live-hud`, `.scroll-area-header`) stays at `blur(12px)` or opaque `bg-popover`.
- **Pause unseen loops:** Every infinite/continuous animation (`.aiden-mark`, `.bot-avatar`, `.agent-thinking-shimmer`, `.image-scan`, `.oa-tile`, `.live-outline`, `.bot-bubble-ring`) pauses when offscreen (`observeOffscreen` / `pauseWhenUnseen` → `[data-offscreen]`) and when the window is hidden (`:root[data-document-hidden]`).

### 9.4 Origin, Direction & Exit Feel Standards

- **Trigger-anchored Radix overlays:** Popovers, dropdowns, context menus, selects, and tooltips (`Tooltip` in `ui-primitives.tsx:234`) declare `origin-[var(--radix-*-content-transform-origin)]`, scale from `--motion-popup-scale: 0.96`, and shift along Radix's `data-side` via `--popover-shift-x/y` (`top: +4px`, `bottom: -4px`, `left: +4px`, `right: -4px` in `styles.css:1617-1657`).
- **Dialogs:** Stay centered (`transform-origin: center`), enter symmetrically from `--motion-popup-scale: 0.96` over `var(--motion-duration) var(--motion-easing)` (`200ms`), and exit over `var(--motion-exit-duration) var(--motion-decelerate-easing)` (`120ms`).
- **Zero `ease-in` exits:** Entrances use `var(--motion-easing)` (`ease-standard`); all exits use `var(--motion-decelerate-easing)` (`ease-decelerate`) at `100–120ms` so dismissals respond on frame 1 (`0` CSS `ease-in` exits remain in `renderer/styles.css`).

### 9.5 Animation Removal & Calm Surfaces

- **Zero motion on high-frequency keyboard actions:** Command palette toggle, roving list navigation, tab switches, and routine keyboard shortcuts never animate.
- **Read-path spinner ban:** Never render `Loader2`, `LoaderCircle`, or `RefreshCw` `animate-spin` for agent activity or cache-first background reads (`docs/design-guide.md`). Use `AidenActivityMark` for agent work, last-known cached data or shaped static `bg-control` skeletons for cold reads (>150ms), and reserve `motion-safe:animate-spin` strictly for explicit user-initiated writes.
- **Crisp streaming:** Streaming text reveals run at `var(--motion-fast-duration) var(--motion-decelerate-easing)` (`120ms`, `styles.css:1906`) without per-character DOM-splitting title staggers.

---

## 10. Settings Design System

All Settings destinations (and Bot Advanced/settings surfaces) share the Appearance visual language (`docs/settings-design-system.md`, `renderer/main/settings/settings.css`):

- **Required container scope:** Wrap every Settings destination (and Bot settings tab/dialog using `FieldSet`) in **`.settings-responsive.settings-page`**. This activates:
  - `--settings-card-radius: 16px`, `--settings-card-fill: color-mix(in srgb, var(--surface-popover) 72%, transparent)`, `--settings-row-inset: 16px`, `--settings-row-gap: 18px`.
  - `.settings-group-card` / `.settings-card` borderless elevation (`shadow-control`) and `@container settings-content (max-width: 540px)` single-column stacking.
  - **Outside Settings:** Use `rounded-card bg-well` (as Onboarding does) rather than bare `.settings-card`, which is intentionally scoped to `.settings-page`.
- **Composition primitives:**
  - `SettingsPage` / `SettingsPageHeading`: own the single `h1` page heading (`clamp(20px, calc(var(--ui-font-size) * 1.85), 32px)`) and description from the shared platform-noun-aware catalog (`renderer/shared/settings-descriptions.ts`); own-heading pages render `SettingsPageHeading` for actions or an `InfoHint`.
  - `FieldSet`: establishes `@container` with `overflow-visible`, owns `settings-group` (`mb-7`), optional `title`, `hint` (`InfoHint`), trailing group `action`, and `settings-group-card`. Never wrap sibling `FieldSet`s in `gap-6` (doubles vertical gaps) or nest `FieldSet` inside `<details className="settings-card">` (doubles card elevation).
  - `Field`: `min-h-16`, inset `after:bg-separator` (hidden on last child — never add redundant `border-t` or full-bleed `<Separator />`), `horizontal` (stacks via `@max-[540px]:`; `Switch` stays right-aligned even below `540px`) or `vertical` (editors/lists). Wires a single `Input`/`Textarea`/`SelectTrigger`/`Switch` via `FieldControlContext` to a generated `id` and native `<label htmlFor>` (when the label has no interactive/composite content and the control has no explicit `aria-label`/`aria-labelledby`), otherwise `aria-labelledby`; `aria-describedby` goes once on the control or once on the `role="group"` row, and explicit caller overrides win or merge. Interactive/composite labels stay outside `<label>`.
  - `RadioChoiceCard`, `FieldRowButton`, and `ListSearchField`: canonical Settings radio cards, full-width inset-focus rows, and filter search bars.
  - `SettingsDisclosure`: `@container` + `overflow-visible` collapsible grouped card (`data-state="open"|"closed"`) using a flush trigger `button[aria-expanded][aria-controls]` and a `hidden` panel `div` that keeps children mounted; summary states current status; optional controlled `open`/`onOpenChange`; header `action` slot renders in a sibling `[data-disclosure-action]` container outside the trigger `button` before the chevron so it stays an independent control and does not toggle the fold; destructive actions stay outside folds.
  - `InfoHint`: max 2 short sentences, no links/buttons inside; `data-shape="circle"` trigger; privacy/cost/authority disclosures stay visible on the page.
- **Control density in Settings:** Use `size="small"` for row `Button`s and `SelectTrigger`s; keep `Input` at default `h-8` (never `h-10`); never hardcode `cursor-pointer` (respect `data-pointer-cursors`).
- **Theme tiles:** Every preset has both light and dark looks and previews the window's active scheme (`readAppliedAppearanceScheme()`).

---

## 11. Multi-Surface & Accessibility Rules

### 11.1 Input Modality & Focus Accessibility

- **Keyboard-only rings (`renderer/lib/input-modality.ts`):** Pointer clicks set `<html data-input-modality="pointer">`, hiding `:focus-visible` outlines and Tailwind rings (`styles.css:913-917`) until the next navigation key. Always style focus with `:focus-visible` (never `:focus` or `:hover`), and ensure pseudo-element focus rings (e.g., card `::after`) also clear under `:root[data-input-modality="pointer"]`.
- **Inset focus offset:** Because `styles.css:907` enforces `outline-offset: var(--keyboard-focus-offset, 2px) !important`, set `[--keyboard-focus-offset:-2px]` (or `3px`) rather than `focus-visible:-outline-offset-2` or raw CSS `outline-offset`.
- **Non-text native `<input>` types:** `styles.css:891` strips `:focus-visible` outlines only on text-entry inputs (`input:not([type="range"]):not([type="color"]):not([type="checkbox"]):not([type="radio"])`), while `styles.css:905` preserves neutral keyboard focus on native `range`, `color`, `checkbox`, and `radio` inputs. Still prefer Aiden's shared `Slider`, `Checkbox`, and `RadioGroup` primitives for consistent visual states.
- **Keyboard patterns:** Use `useLayer()` for Escape, `returnFocus()` for focus restoration, `useRovingRows()` + `useRowSelection()` for lists, `rankMatches()` + `<MatchText>` + `revealInList()` for searchable pickers, and `useReorderDraft()` + `ReorderAnnouncer` for reorderable lists.
- **Automated a11y gate:** `tests/e2e/accessibility.spec.ts` runs axe WCAG 2.x A/AA across core surfaces.

### 11.2 Secondary Windows, Studios, Sandboxed UI & Main Templates

- **Secondary windows (`pill.html`, `quick-chat.html`, `bot-bubbles.html`):** All import `renderer/styles.css`, run `applyCachedAppearance()` + `installInputModality()` before mount, and sync live via `startSecondaryWindowAppearanceSync()` (`renderer/lib/pill-appearance.ts`). Never use fixed `text-sm`/`text-xs` or raw `<button>` overrides in secondary windows.
- **Studios (`renderer/canvas/`, `renderer/images/`; design mode in `renderer/design/` is migrated by its own owners and skips the three unification lint rules):** Map React Flow (`--xy-*`) variables onto live `:root` tokens (`--surface-*`, `--text-*`, `--border-separator`, `--accent`, `--surface-list-selection`, including `--xy-minimap-*`), use `variant="bar" size="small"` toolbars on `glass-surface` with `h-4` dividers, and composite node selection over opaque `bg-popover` so canvas dot grids never bleed through.
- **Sandboxed Generative UI (`renderer/shared/generative-ui-theme.ts`, `main/services/generative-ui-kit.ts`):** Only the 54 allowlisted tokens in `GENERATIVE_UI_THEME_VARIABLES` cross into `srcDoc` iframes (sanitized by strict value regexes). Keep guest defaults synchronized with `styles.css` `:root` (`#3D3F41`, `#535862`, `#006AD6`, `--fill-danger*`, `--motion-*`).
- **Main-process HTML templates (`main/services/mcp-oauth-loopback.ts`, `visual-snapshot-main.ts`):** Mirror Aiden's light/dark token values (`prefers-color-scheme`) instead of Apple dark-only or legacy hex literals.

---

## 12. Agent Implementation Guide

### 12.1 Skills & Governance Map (`.agents/skills/`)

Use the matching repo skill whenever working on Aiden desktop UI:

| Skill                       | Path                                            | When to Use                                                                                                                                                             |
| --------------------------- | ----------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **`graphical-ui`**          | `.agents/skills/graphical-ui/SKILL.md`          | Build or edit UI using `DESIGN.md`, Aiden's live semantic tokens, shared Radix primitives, and CSS/WAAPI motion                                                         |
| **`graphical-audit`**       | `.agents/skills/graphical-audit/SKILL.md`       | Audit a screen, feature, or diff for token drift, hardcoded styles, and primitive bypasses                                                                              |
| **`graphical-convert`**     | `.agents/skills/graphical-convert/SKILL.md`     | Convert legacy or off-theme surfaces to Aiden's design tokens and shared primitives                                                                                     |
| **`animate`**               | `.agents/skills/animate/SKILL.md`               | Build new desktop animations from scratch using CSS `@starting-style`/WAAPI, `--motion-*` tokens, Radix origins, `usePresence()`, and `:root[data-reduce-motion]`       |
| **`review-animations`**     | `.agents/skills/review-animations/SKILL.md`     | High-bar craft review of motion feel, origin, interruptibility, GPU safety, and Reduce Motion compliance                                                                |
| **`remove-animations`**     | `.agents/skills/remove-animations/SKILL.md`     | Surgically remove unnecessary, noisy, high-frequency, or read-path spinner animations                                                                                   |
| **`animation-performance`** | `.agents/skills/animation-performance/SKILL.md` | Keep Electron renderer animations inside frame budget (compositor-only, offscreen pause, hot-path profiling)                                                            |
| **`break-ui`**              | `.agents/skills/break-ui/SKILL.md`              | Adversarial stress-test with worst-case strings, narrow `@container` widths, `18px` font, `100+` items, and Monochrome Dark                                             |
| **`learn-taste`**           | `.agents/skills/learn-taste/SKILL.md`           | Turn a session's user design corrections into durable rules in `DESIGN.md`, `.agents/skills/`, `docs/design/ui-unification-plan.md`, or `scripts/check-aiden-rules.mjs` |

### 12.2 Pre-Flight Checklist (Before Editing UI)

1. **Check existing primitives first:** Does `ui.tsx`, `ui-primitives.tsx`, or `ui-info-hint.tsx` already provide it?
2. **Check token names:** Use Tailwind semantic utilities (`bg-popover`, `text-primary`, `bg-fill-accent`, `rounded-card`, `text-small`) in TSX and `:root` custom properties (`var(--surface-popover)`, `var(--text-primary)`) in `.css`.
3. **Check the 7 most common drift traps:**
   - No hardcoded colors or `bg-white`/`bg-black` (test **Monochrome Dark** mentally).
   - No `focus:ring-*`/`focus:border-*` on text inputs; no `focus-visible:ring-2`, raw `outline-offset`, or `overflow-hidden` focus clipping on buttons/radios.
   - No decorative colored borders on cards, badges, callouts, or radio choices.
   - No `text-xs`/`text-sm`/`text-[15px]` — use `text-mini`..`text-heading1`, `tabular-nums`, and test at `--ui-font-size: 18px`.
   - Use `@container` queries (never viewport `sm:`/`max-[540px]:`) inside sidebars, Settings panes, Bot Workbench, and dialogs; put `min-w-0` + `truncate` + a focusable `Tooltip` on long identifiers (never a native `title`) and `onError` on `<img>`.
   - No brain icons, no `Loader2 animate-spin` on reads/activity (use `AidenActivityMark`), no unguarded `animate-spin`/`animate-pulse` (prefix `motion-safe:`).
   - No literal `cubic-bezier()`, no `transition-all`, no layout/blur animations on hot paths, and no raw `@media (prefers-reduced-motion)` alone.

### 12.3 Canonical Copy-Paste Recipes

```tsx
// 1. Top-bar icon action (28px quiet squircle)
<Button variant="bar" size="small" iconOnly aria-label="Toggle panel" aria-pressed={open}>
  <PanelRight aria-hidden="true" />
</Button>

// 2. Primary + Secondary dialog/card actions
<div className="flex items-center justify-end gap-2">
  <Button variant="filled" onClick={onCancel}>Cancel</Button>
  <Button variant="accent" onClick={onSave}>Save</Button>
</div>

// 3. Joined split action (16px outer squircle, square inner seam)
<div className="squircle-control squircle-action-group inline-flex overflow-visible">
  <Button variant="accent" onClick={onAllowOnce}>Allow once</Button>
  <Button variant="accent" iconOnly aria-label="More allow options">
    <ChevronDown aria-hidden="true" />
  </Button>
</div>

// 4. Text input with invalid state (resting border unchanged, fill-only focus)
<Input aria-invalid={Boolean(error)} placeholder="Enter name" />

// 5. Borderless semantic status badge & callout
<Badge color="warning" icon={<AlertTriangle />}>Needs attention</Badge>
<Callout color="red" role="alert">
  <Text variant="small" color="status-red">Could not save changes.</Text>
</Callout>

// 6. Borderless radio choice card (canonical shared primitive)
<RadioGroup value={selected} onValueChange={setSelected}>
  <RadioChoiceCard
    value={option.id}
    title={option.title}
    description={option.description}
  />
</RadioGroup>

// 7. Full-width interactive row inside an overflow-visible card (inset focus ring + flush shape)
<FieldRowButton
  title="Configure provider"
  description="Manage API keys and model routing"
  trailing={<ChevronRight className="size-4 text-tertiary" aria-hidden="true" />}
  onClick={onOpen}
/>

// 8. Canonical filled search bar (Settings & searchable lists)
<ListSearchField
  noun="skills"
  value={query}
  onChange={setQuery}
  fullWidth
  clearable
/>
```

### 12.4 Verification Commands

Before finishing any UI change:

1. Run `npm run check:aiden-rules` (enforces `no-brain-icon`, `text-input-focus-ring`, `literal-motion`, `no-dialog-dom-sniff`, `no-source-grep-test`, `network-allowlist`, `default-session-owner`, `loopback-listen-registered`, `no-local-structural-guard`, `shared-ipc-contracts`, plus the Wave 5A design guardrails `no-decorative-status-border`, `no-stacked-focus-ring`, and `no-raw-color-literal`).
2. Run `npm run type-check` and `npm run lint`.
3. Inspect the changed surface in Light, Dark, and **Monochrome Dark**, with **Reduce Motion** enabled, at `12px` and `18px` UI font size, at narrow (`280px`–`540px`) and wide container widths (`break-ui`), and via keyboard Tab navigation (`npm run dev:sink` includes live `contrast`, `reduceMotion`, `uiFontSize`, and a dev-only **"Demo data / Worst case"** stress toggle for shared primitives).
4. See `docs/design/ui-unification-plan.md` for the 478-file audit ledger and the unification record (440 files migrated; design mode's 38 audited only).
