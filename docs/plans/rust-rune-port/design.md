# Rust/Rune port: design system → Rune theme

> Revised 2026-12-05 by the plan review. Where this spec and the master plan disagree, the master plan wins; see its section 13 (Review dispositions). The PRESETS table must equal `protocol/aiden-appearance-v1.json` slot for slot; resolved tokens are checked against `tokens.json` only (that file has no resolved tokens).

Status: spec (planner-design, 2026-12-05). Part of the master plan `docs/plans/rust-rune-port-plan.md`.
Scope: the token engine, static design tokens, shared primitives, motion/focus/layer infrastructure,
icons and fonts, and the parity harness that proves the Rune UI looks like the Electron UI.
Out of scope here (owned by other area specs): the shell/split view layout logic (planner-shell),
transcript/composer rendering (planner-transcript), Settings pages (planner-settings).

Rune source was read at the local checkout `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d2cad2`
(rev `0d2cad27f8`, 2026-11-25). The port pins rev `15041b21d7f9728c9c9284be4871d6c0924f11b9`
like opencode-rune, which is **not** in the local cargo git db; every Rune API named below must be
re-checked at the pinned rev on the first build (see Risks R1).

---

## 1. Inventory

### 1.1 Token engine and appearance model (pure logic, headless)

| Capability | Source | Notes |
|---|---|---|
| `AppearanceConfig` / `ThemeVariantConfig` types, enums and label maps | `renderer/shared/appearance.ts:4-91` | 21 config fields; `version: 1` |
| 10 dual-mode presets (`aiden` … `monochrome`), 9 palette slots each | `renderer/shared/appearance.ts:148-409`; mirrored in `protocol/aiden-appearance-v1.json` (iOS/Android fixture) | Fixture must stay byte-equal in values |
| Chat width options (`44rem/52rem/64rem/none`) | `appearance.ts:125-146` | |
| Defaults (`DEFAULT_APPEARANCE`), `getPresetVariant` (contrast 45 light / 60 dark) | `appearance.ts:423-467` | |
| `normalizeAppearanceConfig` (lenient, clamps 12–18 / 10–18, preset refresh) | `appearance.ts:519-572` | Named presets are re-derived from the table on load |
| `parseAppearanceConfig` (strict IPC/import validation, error copy) | `appearance.ts:574-670` | 17 distinct error strings |
| `parseThemeVariantJson` / `serializeThemeVariant` (per-scheme theme files) | `appearance.ts:672-740` | |
| Color math: `hexToRgb`, `mixHex`, `alphaHex`, `contrastCorrectColor`, `solidFill`, `foregroundForFill` | `appearance.ts:743-885` | sRGB-space 8-bit arithmetic, JS rounding |
| `resolveThemeTokens(variant, scheme, systemHighContrast)` → 69 CSS custom properties | `appearance.ts:905-1167` | The runtime token engine |
| `colorContrastRatio`, `themeVariantSafetyIssues` (WCAG gates, error copy) | `appearance.ts:1169-1236` | |
| Font stacks `uiFontStack` / `codeFontStack` | `appearance.ts:893-903` | system/rounded/humanist; sf-mono/menlo/monaco |
| Applying a config: scheme resolution, reduce-motion folding, font vars, chat width, token emission, cache, change event | `renderer/lib/appearance-runtime.ts:185-298` | DOM attributes become typed runtime state in Rust |
| Appearance intent ownership (Command-K vs Settings vs native theme change races) | `renderer/lib/appearance-runtime.ts:21-183`, `renderer/lib/use-appearance-preference.ts` | Revision counter state machine |
| Secondary-window sync (pill, quick chat, bot bubbles) | `renderer/lib/pill-appearance.ts` | Later milestone |
| Generative UI allowlisted theme vars (54) | `renderer/shared/generative-ui-theme.ts` | Later milestone |
| macOS sidebar vibrancy follows `translucentSidebar` | `main/windows/main-window-options.ts:12-92` | `vibrancy: "sidebar"`, `visualEffectState: "followWindow"` |

### 1.2 Static tokens (CSS)

| Family | Source |
|---|---|
| Tailwind `@theme inline` bridge: color aliases, radii, shadows, type steps, easings | `renderer/styles.css:216-315` |
| `:root` light defaults: fonts, sizes, motion, z-index, all color fallbacks, bot avatars, charts, syntax, terminal, elevations | `renderer/styles.css:316-450` |
| `:root.dark` overrides | `renderer/styles.css:452-543` |
| Body: window gradient, font features `liga calt kern`, `font-synthesis: none`, antialiased, `user-select: none` | `renderer/styles.css:545-575` |
| Pointer cursors, Reduce Motion zeroing | `renderer/styles.css:597-626` |
| Squircle action rule and opt-outs (`circle`, `flush`, `.no-squircle`, `.squircle-action-group`) | `renderer/styles.css:859-900` |
| Text-entry focus (no outline) vs non-text focus ring (2px, offset `--keyboard-focus-offset` default 2px), pointer modality hides rings | `renderer/styles.css:903-929` |
| Scrollbars (thin, `color-mix(text-primary, transparent 60%)`, stable gutter), `.scroll-edge-mask` 14px fades | `renderer/styles.css:938-990` |
| `.scroll-area-header` blur 12px saturate 1.08 + 16px fade; `.glass-surface` `--glass-fill` blur 12px saturate 1.2 | `renderer/styles.css:1203-1227` |
| Container query names (`chat-toolbar`, `composer`, `settings-content`) and Settings page language | `renderer/styles.css:1229-1346` |
| Dialog/overlay/popover keyframes and side shifts | `renderer/styles.css:1603-1690`, `1843-1860` |
| Toast (Sonner) restyle | `renderer/styles.css:2064-2130` |
| Chat column: `--aiden-dock-gutter 6rem`, `--chat-column-gutter-min 1rem`, clamp formula, `.chat-content-column` | `renderer/styles.css:2596-2640` |
| Composer shell radius/squircle/focus mix | `renderer/styles.css:668-732` |
| Live, bot avatar, activity mark rules | `renderer/styles.css:2889-2900`, `3153-3170` |

### 1.3 Shared React primitives (component catalog source)

`renderer/components/ui.tsx` (2827 lines): `Toaster`, `TooltipProvider`, `Button`, `Input`, `Textarea`,
`Text`, `InlineMetadata`, `Badge`, `Callout`, `EmptyState`, `Status`, `Separator`, `Label`, `FieldSet`,
`Field`, `FieldRowButton`, `SettingsDisclosure`, `SplitView` (+`SidebarToggle`, hooks), `Sidebar`,
`SidebarFooter`, `SidebarList`, `SidebarListGroup`, `SidebarListItem`, `ScrollArea`,
`ScrollAreaFooterStack`, `Dialog`, `AlertDialog`, `DropdownMenu*` (Content/Label/Separator/Item/Sub/
SubTrigger/SubContent/CheckboxItem/RadioGroup/RadioItem), `Popover*`, `SurfaceCovered`,
`DismissHoverSurfaces`, `HoverCard*`, `ContextMenu*`, `Select*`, `Switch`, `RadioGroup`,
`RadioGroupItem`, `RadioChoiceCard`, `Command*` (Input/List/Empty/Group/Item/Separator),
`ErrorBoundaryView`.
`renderer/components/ui-primitives.tsx` (401): `Segmented`, `Tabs`, `Checkbox`, `Slider`, `Progress`,
`Tooltip`, `Disclosure`, `Kbd`, `Stat`, `DataTable`.
`renderer/components/ui-info-hint.tsx` (146): `InfoHint`.
`renderer/components/list-search-field.tsx`: `ListSearchField` (`LIST_SEARCH_THRESHOLD = 8`).
Domain primitives that every v0.1 surface uses: `renderer/components/aiden-activity-mark.tsx` (193,
spec `docs/activity-marks.md`), `renderer/components/provider-icon.tsx`,
`renderer/components/memory-card-icon.tsx`, `renderer/components/toolbar-presence.tsx`.

### 1.4 Interaction infrastructure

| Behavior | Source |
|---|---|
| Input modality (keyboard vs pointer rings) | `renderer/lib/input-modality.ts` |
| Layer stack and Escape order (`panel < sheet < modal/menu/popover`) | `renderer/lib/layer-stack.ts` |
| Presence (exit animations keep the element mounted) | `renderer/lib/use-presence.ts` |
| Focus return after overlays close | `renderer/lib/focus-return.ts` |
| Reduce Motion read path | `renderer/lib/use-reduce-motion.ts`, `appearance-runtime.ts:189` |
| Roving rows / focus regions / resize handle (shared with shell) | `renderer/lib/roving-rows.ts`, `focus-regions.ts`, `use-resize-handle.ts` |

### 1.5 Assets

- Icons: `lucide-react@^0.542.0`, 264 import sites, 190 distinct glyphs.
- SVG marks: `renderer/assets/provider-logos/*.svg` (~45), `renderer/assets/image-model-logos/*.svg`,
  `assets/mobile-nav-icons/*.svg`, `resources/aiden-sidebar-logo.png`, `resources/app-icon*.{png,icns}`.
- Fonts: none bundled. UI uses the system stack (`-apple-system`/SF Pro Text, SF Pro Rounded, Avenir
  Next); code uses `ui-monospace`/SF Mono, Menlo, Monaco.

### 1.6 Normative docs and lint

`DESIGN.md` (canonical contract, 660 lines), `GUI.md` + `gui/` (Untitled reference, subordinate),
`docs/design-guide.md`, `docs/settings-design-system.md`, `docs/chatgpt-desktop-ui-inspiration.md`
(historical; its 3px accent ring, no-press and `scale(.8)` notes are superseded per `DESIGN.md:204`),
`docs/chatgpt-ui-element-specimen.html`, `docs/activity-marks.md`, `scripts/check-aiden-rules.mjs`
(+ `aiden-rules-allowlist.json`).

---

## 2. Exact UX contract

Everything in this section is a parity requirement. Values are px at 1x (Rune points), sRGB.

### 2.1 Runtime color tokens

`resolve_theme_tokens` must emit, for every input, the **same 69 strings** the TS function emits
(`appearance.ts:1043-1166`): `--text-primary`, `--toolbar-icon`, `--text-secondary`, `--text-tertiary`,
`--text-quaternary`, `--surface-background`, `--surface-sidebar`, `--surface-popover`,
`--surface-context-bar`, `--surface-control{,-hover,-active}`, `--surface-input`, `--surface-well`,
`--surface-list-hover`, `--surface-list-selection`, `--border-field`, `--border-separator`, `--accent`,
`--accent-text`, `--accent-foreground`, `--accent-hover`, `--accent-active`, `--focus-ring`,
`--fill-accent{,-foreground,-hover,-active}`, `--fill-danger{,-foreground,-hover,-active}`,
`--support-{red,green,warning}{,-foreground}`, `--status-{accent,red,green,warning}{,-surface}`,
`--window-gradient-start/-end`, `--glass-fill`, `--syntax-{comment,keyword,string,number,title,variable}`,
`--terminal-{background,foreground,cursor,selection,black,red,green,yellow,blue,magenta,cyan,white}`,
`--theme-canvas`, `--theme-sidebar`.

Algorithm facts that must be preserved bit-for-bit:
- `contrast = clamp((variant.contrast + (hc ? 20 : 0)) / 100, 0, 1)`.
- Alphas are rounded with `Number(x.toFixed(3))`: control `0.055 + c·0.065`, input `0.035 + c·0.035`,
  well `0.018 + c·0.024`, list-hover `0.035 + c·0.04`; selection `0.12` light / `0.18` dark; border
  field `0.09 + c·0.12`; separator `0.055 + c·0.07`; hover = control + 0.045; active = control + 0.1.
- `alphaHex` prints `rgb(R G B / A.AAA)` with `toFixed(3)`; hex is upper-case `#RRGGBB`.
- `mixHex` interpolates 8-bit channels and rounds with `Math.round` then clamps 0–255.
- `contrastCorrectColor` walks 256 steps toward black and white, picks the candidate with the best
  minimum ratio, then fallbacks, then black/white.
- `solidFill`: deepen toward black in 1% steps up to 45% until white reaches 4.5:1; hover/active mix
  `[0.07, 0.14]` light, `[0.14, 0.22]` dark-with-black-content, `[0.1, 0.18]` dark-with-white-content,
  reversing at pure extremes.
- Status text is corrected against `surface ⊕ 8% tone` for every text surface, ≥ 4.75.
- Custom presets derive `raised`/`sidebar` from background/foreground (`appearance.ts:913-918`);
  `themeVariantSafetyIssues` uses slightly different mix amounts (`0.12`, `0.05/0.07`) — keep both.
- `applyAppearanceConfig` falls back to the `aiden` preset for a scheme whose variant fails safety
  (`appearance-runtime.ts:244-247`).

Default resolved values (aiden preset; also the static fallbacks before appearance mounts,
`styles.css:346-543`): see `DESIGN.md:8-43`. Examples the golden test pins: light
`--surface-control rgb(61 63 65 / 0.084)`, `--fill-accent #006AD6`, `--status-red #8C3631`; dark
`--fill-accent #3177C2`, `--accent-text #6AAFF8`, `--support-red-foreground #000000`.

### 2.2 Static color tokens (not computed)

| Token | Light | Dark | Source |
|---|---|---|---|
| `--surface-scrim` | `rgba(0,0,0,0.12)` | `rgba(0,0,0,0.28)` | `styles.css:362,470` |
| `--text-match` | = `--accent-text` | same | `styles.css:318` |
| `--bot-avatar-*` (lilac `#c6a9ff`, sky `#83d8ff`, mint `#88e8b1`, sun `#ffda7b`, periwinkle `#b2bcff`, coral `#ff9f9b`, peach `#ffc294`, aqua `#78e8df`, rose `#ffa3c7`, lime `#c6ec7e`, plum `#dda8f2`, graphite `#c5c5ce`, face `#292735`) | same both | | `styles.css:393-405` |
| `--chart-1..8` | `#1e88c7 #1f9d63 #b98200 #e0544e #8a5cf0 #138f88 #d64d86 #6f9a17` | sky, mint, sun, coral, lilac, aqua, rose, lime avatars | `styles.css:408-415,501-508` |
| `--live-spectrum-1..5`, `--live-glass-*` | owner-approved exceptions | | `styles.css:3153-3170` |

### 2.3 Derived colors computed in sRGB (never with `rune::Color::mix`)

| Use | Formula | Source |
|---|---|---|
| Settings card fill | `color-mix(in srgb, popover 72%, transparent)` = popover at α 0.72 | `styles.css:1240` |
| Composer focus-within | `color-mix(in srgb, popover 98%, text-primary)` (8-bit sRGB lerp 2%) | `styles.css:730-732` |
| Approval arrival tint | `color-mix(in srgb, popover 88%, status-accent)` | `styles.css:745` |
| Scrollbar thumb | `color-mix(in srgb, text-primary, transparent 60%)` = text α 0.40 | `styles.css:931-934` |
| Tailwind `/50`, `/70`, `/30` opacity modifiers (`bg-control/50`, `hover:border-primary/30`) | token α × modifier (Tailwind v4 `color-mix` with transparent) | `ui.tsx:115-121,151` |
| Body gradient | `linear-gradient(to bottom, gradient-start, gradient-end)` | `styles.css:553-560` |

`rune::Color` is linear light and `Color::mix` mixes in linear light, so every CSS `color-mix(in srgb …)`
above is computed in `aiden-theme` on 8-bit sRGB and only then converted (`rune::hex` + `.alpha`).
Windows keep Rune's default `srgb_blend(true)` so translucent tokens composite like Chromium.

### 2.4 Typography

Root size `s = uiFontSize` (12–18, default 14); `rem` stays 16 px (no root font-size is set), so all
Tailwind spacing is fixed px and does not scale with `s`.

| Step | size / line-height | weight in `Text` | Source |
|---|---|---|---|
| `heading1` | `s+10 / s+18` | 600 | `styles.css:294-295`, `ui.tsx:196` |
| `heading2` | `s+4 / s+10` | 600 | `styles.css:296-297` |
| `large-strong` | `s+2 / s+10` | 500 (`Text`). Settings group titles do not use it: they use `--text-strong` / `--text-strong--line-height` (14/20 at the default size) at weight 600 | `styles.css:298-299,1276-1280` |
| `regular` | `s / s+6` | 400 | |
| `strong` | `s / s+6` | 500 (`Text`), 600 where `font-semibold` | |
| `small` | `s-2 / s+2` | 400 | |
| `small-strong` | `s-2 / s+2` | 500 | |
| `mini` | `s-4 / s` | 400/500 | |
| Settings page H1 | `clamp(20, s·1.85, 32)`, lh 1.25, tracking −0.025em, 600 | | `styles.css:1253-1260` |
| Settings page description | `text-small` size, lh 1.5, margin-top 6 | | `styles.css:1262-1267` |
| Code | `codeFontSize` (10–18, default 12), mono stack | | `styles.css:576-579` |

The weights are those of `<Text>`. The classes `text-small-strong`, `text-strong` and
`text-large-strong` alone set only size and line height, so a label with one of them and no `font-*`
class is 400: `small_strong_plain`, `strong_plain`, `large_plain` in `aiden_ui::Type`. Text inside a
raw `<button>`, `<input>` or `<textarea>` takes neither: `font: inherit` is unlayered
(`styles.css:673`), so it is `s / s·1.5` at 400 (`Type::button`).

Families: UI stacks and code stacks exactly as `appearance.ts:893-903`. Features `liga 1, calt 1,
kern 1`; `tabular-nums` (`'tnum' 1`) on counters, timers, sizes. `fontSmoothing: true` ⇒ Chromium
`-webkit-font-smoothing: antialiased` ⇒ Rune `FontSmoothing::Off`; `false` ⇒ subpixel ⇒
`FontSmoothing::On` (`rune-text/src/raster/coretext_match.rs:18-28`). Truncation is single-line
ellipsis with a `title`/help showing the full text when cut.

### 2.5 Radii and shapes

`xs 4`, `sm 6`, `menu 8`, `control 12`, `card 12`, `popover 12`, `button 16 squircle`, `dialog 16`,
`sheet 24`, `composer 40 squircle`, `pill 9999` (`styles.css:265-275`). Nested: approval well
`40−16 = 24` squircle, approval icon tile `14` squircle, settings card `16`. Every button-like control
(`button`, `[role=button]`, `[data-slot=button]`, `.squircle-control`) is a 16 px squircle unless it
is a switch/radio/checkbox or opts out with `circle` (pill radius, round), `flush` (0) or
`no-squircle` (`styles.css:861-900`). Joined action groups round only outer corners.

### 2.6 Elevation (9 steps)

Parsed into `[rune::Shadow; N]` (x, y, blur = CSS blur radius, spread, color, inset):

| Token | Light | Dark |
|---|---|---|
| control | `0 1 2 -1 α.10`, `0 4 10 -8 α.16` | `0 1 3 -1 α.58`, `0 5 12 -9 α.78` |
| control-hover | `0 2 5 -2 α.16`, `0 7 14 -10 α.20` | `0 2 6 -2 α.70`, `0 8 16 -11 α.88` |
| control-pressed | inset `0 1 2 α.14` | inset `0 1 2 α.68` |
| popover | ring `0 0 0 .5 α.12`, `0 3 7.5 α.12`, `0 0 20 α.035` | ring white `α.14`, `0 3 8 α.58`, `0 0 20 α.16` |
| toast | `0 4 12 α.10` | `0 4 12 α.54` |
| dialog | ring `.5 α.14`, `0 16 32 -8 α.30` | ring white `α.14`, `0 16 32 -8 α.72` |
| modal | ring `.5 α.16`, `0 20 44 -10 α.38` | ring white `α.16`, `0 22 48 -10 α.78` |
| onboarding | `0 20 44 -10 α.38` | `0 22 48 -10 α.78` |
| composer | `0 2 8 α.12` | `0 2 8 α.45` |

(α = black unless “white”.) Control elevations never carry a 0.5 px hairline
(`button-appearance-contract.test.ts:50-56`). Rune draws a `spread: 0.5` shadow at its fractional
width, as Chromium does (pattern from opencode `Pal::ring_out`).

### 2.7 Motion

| Token | Value | Rust |
|---|---|---|
| `--motion-duration` | 200 ms | `Dur::SMALL` |
| `--motion-fast-duration`, `--motion-exit-duration` | 120 ms | `Dur::FAST`, `Dur::EXIT` |
| `--motion-large-duration` | 360 ms | `Dur::LARGE` |
| `--motion-easing` (standard) | `cubic-bezier(0.16, 1, 0.3, 1)` | `Easing::cubic(0.16,1.0,0.3,1.0)` |
| `--motion-large-easing` (emphasized) | `cubic-bezier(0.22, 1, 0.36, 1)` | |
| `--motion-decelerate-easing` | `cubic-bezier(0, 0, 0.2, 1)` | |
| `--motion-popup-scale` | 0.96 | |
| `--motion-press-distance` | 1 px (every `[data-slot=button]` `:active`) | `press_offset(0.0, 1.0)` |
| `pressFeedback` | `scale: 0.96` on `:active` | `press_scale(0.96)` |

Recipes: dialog enter `opacity 0→1, scale 0.96→1` over 200 ms standard, centered origin, no translate;
exit `→0, →0.96` over 120 ms decelerate (`styles.css:1603-1622,1843-1846`). Overlay (transparent,
unblurred) fades 160 ms `ease-out` in / 120 ms decelerate out. Popover/menu/select/tooltip enter
`translate(shift) scale(0.96) → identity`, opacity 0→1, 200 ms standard, origin = trigger side;
shift `top +4y`, `bottom −4y`, `left +4x`, `right −4x`; exit 100 ms decelerate to half shift,
`scale 0.99`, opacity 0 (`styles.css:1643-1684,1855-1860`). Composer context collapse 180 ms
`ease-out` translateY 8 px. Streaming reveal 120 ms decelerate. Composer shell focus fill 150 ms
`ease-out`. Under Reduce Motion every duration token is 0 and transitions/animations collapse
(activity marks freeze on their t=0 pose; image-scan keeps a 260 ms opacity fade)
(`styles.css:613-626`). Reduce Motion = setting `on`, or `system` and OS reduced motion; `off` wins
over the OS (`appearance-runtime.ts:261-263`). High-frequency keyboard actions (palette toggle,
roving list moves, tab switches) never animate. No `ease-in` exits. Continuous loops pause offscreen
and when the window is hidden.

### 2.8 Z-order

`sticky 20`, `dropdown 30`, `overlay 40` (Live ribbon 45, design overlay 45, bot bubble host 46, floating
browser/device 48), `modal 50`, `popover 60`, `toast 70` (Linux window controls 80), Live outline
`2147483000` (`styles.css:340-345`, `DESIGN.md:137-150`). In Rune these become paint-order tiers of
root overlay layers (`overlays mount at the root`, rune-kit lib docs).

### 2.9 Layout constants

| Constant | Value | Source |
|---|---|---|
| Sidebar width | default 260, min 220, max 340; arrows 16, Shift 40, Home/End bounds | `ui.tsx:625`, `DESIGN.md:112` |
| Compact breakpoint | window < 700 → sidebar overlays (`shadow-dialog`, focus trap, scrim) | `ui.tsx:627-680` |
| Top bar / sidebar header / scroll header | 52 (`h-13`) | `ui.tsx:850,988,1538` |
| Chat column max | 44/52/64 rem or none (704/832/1024 px) | `appearance.ts:125-134` |
| Dock gutter | `clamp(16, 50% − max/2 + 96, 96)`; Full uses `50% − 416 + 96` | `styles.css:2607-2629` |
| Inline visual wide | max 80 rem, gutter 1.5 rem | `styles.css:2611-2612` |
| Dialog widths | `min(92vw, 440)`, large 680, wide 860, full `96vw × 94vh`; `max-h 85vh`; padding 24×20 | `ui.tsx:1898-1903` |
| Settings | card radius 16, row inset 16, row gap 18, row min-height 64, padding 12×16, group mb 28, page heading mb 26 | `styles.css:1237-1300` |
| Container breakpoints | composer 560/520/460/420; chat-toolbar 600/560/500/460; settings 720/540/380 | `DESIGN.md:125-128` |
| Toast | top-center, offset 52, radius card, action 28 high, 12 inline padding | `ui.tsx:60`, `styles.css:2083-2125` |
| Scroll edge fade | 14 px | `styles.css:961` |
| Scroll header fade | 16 px | `styles.css:1209-1215` |

### 2.10 Component contract (per primitive)

| Component | Geometry | States | Keyboard/a11y |
|---|---|---|---|
| `Button` | sizes: small `min-h 28, px 12, gap 6, icon 16` (iconOnly 28²), medium `min-h 32, px 16, gap 6, icon 18` (32²), large `min-h 36, px 20, gap 8, icon 20` (36²); `text-strong`; squircle 16; disabled α .45, no pointer | variants filled/muted/transparent/glass/toolbar/bar/accent/destructive exactly as `ui.tsx:114-129` (rest/hover/active/focus-visible fills + shadows); `bar` also `aria-pressed/expanded` → list-selection; transitions 200 ms standard on bg/color/shadow/opacity/transform | Enter/Space; destructive sets the Live confirm guard |
| `Input` | h 32, radius control, 1 px `border-field`, fill `input`, px 12, `text-regular` | hover border = text-primary α .30; focus → fill `control`, caret only, **no ring/border**; invalid → `status-red-surface` fill; disabled α .45 | placeholder `text-secondary` |
| `Textarea` | as Input, `min-h 64` (compact 28), py 8, grows with content | same | |
| `SelectTrigger` | as Input, `min-h 32 py 4`; small `min-h 28 radius menu px 8 py 2`; chevron 16 tertiary | same | menu items `pl 28` with 14 px check at left 8 |
| `Badge` | pill, default `min-h 24 px 8 py 2 gap 6 small-strong`, compact `min-h 18 px 6 py 2 gap 4 mini 500`; icon 14 / 12 | gray/green/red/blue/warning = status surface + status text; never a border | |
| `Status` | pill `min-h 24 px 8 small-strong`; error → red surface | | |
| `Callout` | radius card, fill well, p 12, gap 4 | red/green/blue/warning surfaces | `role=alert` when error |
| `EmptyState` | centered, px 24 py 40 (inline py 24); title `strong`; description `small secondary mt 4 max-w 384`; action `mt 16` | | `role` alert/status |
| `Separator` | 1 px `border-separator` | | |
| `FieldSet` | default: `mb 28`; header `mb 12 px 16 gap 6`, title `large-strong`; card radius card, fill well. `settings()` variant (`styles.css:1237-1365`): card radius 16, fill `color-mix(surface-popover 72%, transparent)` + `elevation-control`, no border; header and title margin `0 4px 12px`; title `--text-strong` / its line height, weight 600 | | heading |
| `Field` | default: `p 16`, inset bottom separator `inset-x 16`, hidden on last; horizontal grid `minmax(120,.8fr) minmax(160,1.2fr)` gap 20; Switch rows `1fr auto`; stack under 540 container. `settings()` variant: padding `12px 16px`, min-h 64, gap 18 (`--settings-row-gap`), horizontal grid `minmax(0,1fr) minmax(0,1fr)` with controls right-aligned (flex-end), Switch rows `1fr auto`, stack under the 540 settings-content breakpoint | | `role=group`, labelled/described |
| `FieldRowButton` | `min-h 56 px 16 py 12 gap 12`, flush, first/last rows take card radius, inset separator | hover list-hover, active list-selection | inset ring (offset −2) |
| `SettingsDisclosure` | `min-h 56 px 16 py 12`, title large-strong, summary small secondary, chevron 16 rotates 180° (200 ms) | content stays mounted | toggles on click/Enter/Space |
| `Switch` | track 40×24 pill, `control-hover` + pressed shadow; thumb 20, white, `translate 2 → 18` | checked: `fill-accent` + control shadow, thumb `fill-accent-foreground`; hover track `control-active` | `role=switch` |
| `Checkbox` | 16², radius sm, `control-hover` + pressed shadow | checked `fill-accent`, check `fill-accent-foreground` | label click toggles |
| `RadioGroupItem` | 16 circle, fill `text-tertiary`; hover `text-secondary` | checked `fill-accent`, 6 px dot `fill-accent-foreground` | arrows |
| `RadioChoiceCard` | borderless card, selected fill list-selection, title strong 500, description small secondary | | label selects |
| `Segmented` | track radius control fill control p 2 gap 2; items h 28 radius menu | checked → popover fill + control shadow | arrows, labelled radiogroup |
| `Tabs` | triggers h 28 radius menu px 12 `text-small secondary` | hover/active → control fill, primary text | arrows, Home/End, loop |
| `Slider`/`Progress` | track h 4 pill control; range accent; thumb 16 circle popover + control shadow | progress via `scaleX` | step keys; indeterminate progress |
| `Tooltip` | radius menu, popover fill, `px 10 py 6`, `text-small primary`, popover shadow | open after 300 ms hover; within 400 ms of a close the next opens at once; not on programmatic focus return | |
| `InfoHint` | 18² circle trigger (Info 14), tertiary → hover control fill; content max-w 256, radius popover, `px 12 py 10`, small secondary, z toast | hover opens after 250 ms, closes 120 ms after leave; click pins | named “About <topic>”, Enter/Space, Escape returns focus |
| `ListSearchField` | `min-h 32 radius control fill input px 10 py 4 gap 8`, Search 16 tertiary; width 192 or full; focus-within → control fill | clear button when `clearable` | label `Search <noun>`, clear `Clear <noun> search`, placeholder “Search” |
| Menus (`DropdownMenu`, `ContextMenu`, `Select` content) | content `min-w 192 radius popover popover fill p 4 shadow-popover`, `max-h 288` for select; item `min-h 28 radius 8 px 8 py 4 gap 8 text-regular`; label `px 8 py 6 small-strong tertiary`; separator `my 4` | highlighted → `fill-accent` + foreground on all children; destructive → `fill-danger`; open sub-trigger looks highlighted; disabled α .45 | Radix keyboard model: arrows, typeahead, Enter/Space, Escape, Right/Left for subs |
| `Popover` | radius popover, popover fill, popover shadow, side offset 6 | | layer kind popover |
| `Dialog` | §2.9 widths, radius 16, popover fill, `shadow-modal` (`shadow-onboarding` at layer onboarding, z 70); title heading2 600; description `regular secondary mt 6`; body `mt 16` scrolls; footer `mt 20 gap 8` right-aligned: filled Cancel (“Cancel”, or “Close” when confirm hidden) + accent confirm (default “Done”) | overlay transparent, no blur; busy blocks dismissal unless allowed | Escape closes (not while IME composing), Enter submits when `submitOnEnter` and not composing, focus trapped, returns to opener |
| `AlertDialog` | as Dialog; confirm default “Confirm”; destructive confirm uses `fill-danger` | | initial focus on the safe action |
| `Toast` | radius card, popover fill, toast shadow, no border; action = small filled button. Behaviour from Sonner 2.0.7 (`ui.tsx:59-61`, read into `tokens.json`): position top-center, offset 52, lifetime 4000 ms, 3 visible, width 356, gap 14, stacked until hovered, hover expands the stack and pauses every timer, Sonner enter/exit motion, per-type icons with neutral fills (richColors neutralised, `styles.css:2064-2120`). Ported as a `ToastStack` state machine | | |
| `Sidebar` | glass surface (`--glass-fill` + blur 12 saturate 1.2), header h 52 `px 12`, search pill h 32 (`px 10 gap 8`, Search 16 tertiary), list scroll with 14 px edge fade | | Escape clears search |
| `SidebarListGroup` | `mt 20` (first 0), title `px 10 mb 6 small-strong 500 tertiary`, rows gap 2 | | |
| `SidebarListItem` | `min-h 36 radius control px 10 py 6 gap 10 text-regular`, icon 18 secondary | hover list-hover, active/focus/selected list-selection | `aria-current=page` |
| `ScrollArea` | header `min-h 52 px 16 gap 12`, scroll-area-header blur; follow-to-bottom (transcript spec) | | |
| `ErrorBoundaryView` | heading1 “Something went wrong”; “Aiden Agent could not render this screen. Try again or open Diagnostics in Settings.”; “Reference <id>”; button “Try again” | | |
| Activity marks | 24-unit view box drawn at 20 (inline), 16 (compact), 64 (Live); 6 chat marks + 5 helix; timing table in `docs/activity-marks.md` | frozen pose at t=0 under Reduce Motion, inactive, offscreen | decorative |

### 2.11 Focus contract

- One neutral ring: 2 px `--focus-ring` (= `--text-primary`, ≥ 3:1), offset +2 (inset −2 on flush rows,
  `FieldRowButton`, `.bot-panel-row`, Settings disclosure summary; +3 on swatches).
- Keyboard only: after a pointer press no ring draws until the next non-modifier key without
  ⌘/Ctrl/Alt; moving the mouse inside a menu/listbox switches to pointer
  (`input-modality.ts:17-46`).
- Text entry never shows a ring; it deepens its fill and shows the caret.
- Rings are never clipped: containers that host focusable children keep overflow visible.
- F6 cycles sidebar open chat → conversation → message box → panel tab (shell spec).

---

## 3. Rust/Rune design

### 3.1 Crates

```
rust/crates/
  aiden-theme/        headless, #![forbid(unsafe_code)], no Rune dependency
  aiden-icons/        Rune `Icon` statics: lucide subset, Aiden marks, provider logos
  aiden-ui/           Rune design-system foundation and shared components
rust/apps/
  aiden-sink/         component sink binary (Rune `--snap` stories) used by golden tests
rust/tools/reference-shots/   Node + Playwright script that renders the React sink to PNG/JSON
```

`aiden-theme` has no UI dependency so `aiden-serve` and the Remote API layer can parse/validate
appearance payloads, and its tests run on any CI runner without a GPU.

### 3.2 `aiden-theme`

```rust
// config.rs  — 1:1 with appearance.ts types (serde, camelCase, deny nothing: lenient normalize)
pub enum AppearanceMode { System, Light, Dark }
pub enum Scheme { Light, Dark }
pub enum PresetId { Aiden, Slate, Berry, Moss, Paper, Calm, Graphite, Dusk, Midnight, Monochrome }
pub enum ThemeSelection { Preset(PresetId), Custom }
pub enum UiFont { System, Rounded, Humanist }      pub enum CodeFont { SfMono, Menlo, Monaco }
pub enum ReduceMotionPref { System, On, Off }       pub enum DiffMarkers { Color, Symbols }
pub enum ChatWidth { Narrow, Default, Wide, Full }  pub enum InlineVisuals { Automatic, OnRequest, Off }
pub enum WorkDetails { Compact, Standard, Detailed, Verbose }
pub enum CollapseTiming { Completion, NextInput }  pub enum BusySend { Queue, Steer }
pub struct ThemeVariant { preset, accent: Hex, background: Hex, foreground: Hex, ui_font, code_font,
                          translucent_sidebar: bool, contrast: u8 }
pub struct AppearanceConfig { /* all 21 fields, show_tool_activity: Option<bool> */ }

// presets.rs — const PRESETS: [Preset; 10], include_str!("../../../../protocol/aiden-appearance-v1.json") parity
// normalize.rs — normalize(&serde_json::Value) -> AppearanceConfig; parse_strict(&Value) -> Result<_, AppearanceError>
//                parse_theme_variant_json(&str, Scheme) / serialize_theme_variant(&ThemeVariant, Scheme) -> String
// color.rs — Hex(u8,u8,u8), mix_hex, alpha_css, contrast_ratio, contrast_correct, solid_fill,
//            foreground_for_fill, js_round(f64), js_to_fixed(f64, digits) -> String
// resolve.rs — resolve_theme_tokens(&ThemeVariant, Scheme, high_contrast: bool) -> ResolvedTokens
//   ResolvedTokens { css: [(&'static str, String); 69] (ordered as TS), typed: Tokens }
//   Tokens { text_primary: Rgba, toolbar_icon, …, theme_sidebar }   // Rgba { r,g,b: u8, a: f32 }
// safety.rs — theme_variant_safety_issues(&ThemeVariant, Scheme) -> Vec<String>
// statics.rs — RADII, ELEVATION_{LIGHT,DARK}: [(&str, &[ShadowSpec])], MOTION, Z, CHART, BOT_AVATAR,
//              SCRIM, LAYOUT (sidebar, dialog widths, gutters), TypeScale::at(ui_font_size)
// mixes.rs — css color-mix helpers in sRGB: with_transparent(Rgba, pct), srgb_mix(a, b, pct)
// apply.rs — AppliedAppearance { config, scheme, high_contrast, reduce_motion: bool, tokens }
//            fn apply(config, system_dark, system_high_contrast, system_reduced_motion) -> AppliedAppearance
// intent.rs — AppearanceIntent revision machine (begin/is_current/run/rebase/reconcile_native)
```

Errors use a `thiserror` enum whose `Display` strings equal the TS messages (they reach the UI and
the Remote API). No `unwrap` on user data; numeric parse goes through `serde_json::Value::as_f64` +
`is_finite`. `js_to_fixed` implements ECMAScript `Number.prototype.toFixed` (ties round up, unlike
Rust's `{:.3}`), and `js_round` implements `Math.round` (half toward +∞).

### 3.3 `aiden-ui` (Rune)

Mirrors `opencode-ui`'s shape (`palette`, `style`, `focus`, `dialog`, `popover`, `popup`, `toast`,
`widgets`), with Aiden's dynamic font size and computed tokens.

```rust
// pal.rs
#[derive(Clone, Copy)] pub struct Pal {           // rune::Color fields, one per token in §2.1–2.3
    pub dark: bool, pub text: Color, pub toolbar_icon: Color, pub text2: Color, pub text3: Color,
    pub text4: Color, pub background: Color, pub sidebar: Color, pub popover: Color, pub control: Color,
    pub control_hover: Color, pub control_active: Color, pub input: Color, pub well: Color,
    pub list_hover: Color, pub list_selection: Color, pub scrim: Color, pub border_field: Color,
    pub separator: Color, pub accent: Color, pub accent_text: Color, pub fill_accent: Fill,
    pub fill_danger: Fill, pub status: [StatusInk; 4], pub support: [Support; 3], pub focus_ring: Color,
    pub glass: Color, pub gradient: [Color; 2], pub syntax: Syntax, pub terminal: Terminal,
    pub chart: [Color; 8], pub avatar: Avatars, pub elevation: Elevation, /* settings_card, composer_focus, … */
}
pub fn pal(applied: &AppliedAppearance) -> &'static Pal   // cached by (tokens hash, srgb blend) like opencode `pal()`
// style.rs
pub struct Type { pub heading1: TextStyle, …, pub mini: TextStyle, pub code: TextStyle, pub settings_h1: TextStyle }
impl Type { pub fn at(ui: f32, code: f32, ui_font: UiFont, code_font: CodeFont) -> Type }  // memoized per tuple
pub mod space { pub const S0_5: f32 = 2.0; … }   // Tailwind 4 px unit, fixed px
// motion.rs
pub struct Motion { pub reduced: bool }  impl Motion { fn small(&self)->Anim; fn fast(); fn exit(); fn large(); fn dialog_in()… }
// shape.rs
pub trait ShapeExt { fn squircle(self, r: f32) -> Self; fn flush(self) -> Self; fn circle(self) -> Self; }
// focus.rs  (copy of opencode-ui focus.rs with Aiden color)
pub trait FocusExt { fn focus_default(self, p:&Pal)->Self; fn focus_inset(self, p:&Pal)->Self; fn focus_offset(self,p:&Pal,o:f32)->Self; }
// layers.rs  LayerStack { open(kind, name, on_escape) -> LayerHandle, is_top, has_open(match), escape() }
// presence.rs  Presence { present, exiting } over Rune child_exit / Transition
// focus_return.rs  return_focus(candidates) → Tx::focus(key) with fallback to message box then root
// components/…  one module per §2.10 row; builders end in `.build(&Pal, &Type) -> El`
```

Root-view wiring (verified APIs, `apps/desktop/src/shell/view/mod.rs` in opencode-rune and
`crates/rune/src/runtime/cx.rs`): `cx.foreground(p.text)`, `cx.focus_ring(2.0, 2.0, p.focus_ring)`,
`cx.web_focus()` (DOM-order Tab stops), `cx.reduced_motion(applied.reduce_motion)`,
`cx.system_increased_contrast()` → `high_contrast` input, `cx.system_reduced_motion()` →
`system_reduced_motion` input, `Tx::set_font_families(sans, mono)` on font change,
`Tx::set_font_smoothing(mode)` on smoothing change.

### 3.4 CSS → Rune primitive mapping

| CSS mechanism | Rune API (rev 0d2cad2) | Notes |
|---|---|---|
| `background` | `El::fill` | |
| `border-radius` | `El::radius` / `El::corners` | |
| `corner-shape: squircle` | `ShapeExt::squircle(r)` = `radius(r × 9/16).continuous_corners()` | **approximation** fitted to the reference corner mask: Apple continuous ≠ CSS superellipse(2) (R2) |
| `border: 1px` | `El::border(1.0, c)` (snaps like CSS) | |
| `box-shadow` list | `El::box_shadow(Shadow{x,y,blur,spread,color,inset})` per layer | blur = CSS radius |
| `:hover`/`:active` fills | `hover_fill`, `press_fill`, `hover_border`, `press_border`, `hover_motion` | |
| `:active translateY(1px)` | `press_offset(0.0, 1.0)`; `scale .96` → `press_scale(0.96)` | Reduce Motion disables both |
| `:focus-visible` outline | `focus_ring(width, offset, color)`, `focus_ring_radius`, `no_focus_ring`, `focus_fill` | keyboard-only by design |
| `opacity`, transitions | `opacity`, `Anim::new(Curve::tween(s, Easing::cubic(..)))` | |
| `transform: scale/translate` enter/exit | `scale_motion`, `origin`, `Transition`, `child_exit` | |
| `backdrop-filter: blur(12px)` | `El::backdrop_blur(sigma)` | saturate(1.2/1.08) not available (R5) |
| macOS vibrancy sidebar | `El::system_material(SystemMaterial::Sidebar)` | follows window active state |
| `overflow-y: auto` | `El::scroll(ScrollSpec)`, `scroll_edge_fade(14.0)`, `rune_kit::ScrollBar` | |
| `mask-image` fades | `ScrollFade::strength(14.0)` / `clip_fade` | |
| virtualized lists | `El::virtual_rows`, `virtualize(estimate)` | |
| `@container` queries | `El::on_layout` width into state, or `cx.layout_with(key, f)` | |
| Radix popper placement | `El::anchored(key, Side, Align, gap)`, `anchored_fit`, `anchored_in` | |
| Portals / z-index | root overlay children (`rune_kit::root`, opencode `OverlayDispatcher::render_all`) | |
| Modal focus trap / click outside | `El::modal(click_outside, dismiss)`, `modal_trap()` | |
| `<input>`/`<textarea>` | `rune::text_input(&TextEdit, TextStyle)` + `placeholder`, `caret`, `selection_color`; IME in `rune-edit` | |
| ARIA | `role`, `label`, `labelled_by`, `described_by`, `checked`, `disabled`, `has_popup`, `live_region`, `range_value`, `position_in_set` | AccessKit |
| Tooltip | custom `aiden-ui::tooltip` over `rune_kit::Tooltip` overlay | `El::help` is AppKit-native on macOS, wrong look (R6) |
| SVG icons | `rune::Icon { name, view, body }` + `icon(&I, size)` | feature `svg` |
| `font-variant-numeric: tabular-nums` | `TextStyle::features("'tnum' 1")` | |
| `user-select: none` default | Rune text is unselectable unless `selection_scope` | |

### 3.5 Component catalog: React → Rune

| React (source) | `aiden-ui` module / builder | Built on |
|---|---|---|
| `Button` (`ui.tsx:88`) | `button::Button::new(label).variant(V).size(S).icon_only().press_feedback()` | `el()` + hover/press fills, `press_offset`, `continuous_corners` (not rune-kit Button: its metrics are opencode's) |
| `.squircle-action-group` | `button::ActionGroup` | per-half corners + inset ring (opencode `focus::split_half`) |
| `Input`, `Textarea` (`ui.tsx:140,162`) | `field::TextField`, `field::TextArea` | `rune::text_input`, own chrome |
| `Text`, `InlineMetadata` | `text::Text::new(s).variant(Step).color(Ink).truncate()` | `rune::text` + `help_when_truncated` |
| `Badge`, `Status`, `Callout`, `EmptyState`, `Separator`, `Label` | `badge`, `status`, `callout`, `empty_state`, `separator`, `label` | `el()` |
| `FieldSet`, `Field`, `FieldRowButton`, `SettingsDisclosure` | `settings::{FieldSet, Field, FieldRowButton, Disclosure}` | `el()`, `on_layout` for 540 stacking |
| `Switch`, `Checkbox`, `RadioGroup(+Item)`, `RadioChoiceCard` | `controls::{Switch, Checkbox, Radio, RadioChoiceCard}` | `el()` + a11y `checked`; thumb motion via `Transition` |
| `Segmented`, `Tabs` | `controls::{Segmented, Tabs}` | `focus_group`, `on_step` |
| `Slider`, `Progress` | `controls::{Slider, Progress}` | `on_step`, `range_value`, `scale_motion` for progress |
| `Tooltip`, `TooltipProvider` | `tooltip::Tooltip` + `TooltipClock` (300/400 ms) | rune-kit `Tooltip` overlay styled by Pal |
| `InfoHint` | `info_hint::InfoHint` (250/120 ms, pin on click) | popover |
| `Kbd`, `Stat`, `DataTable`, `Disclosure` | `data::{Kbd, Stat, DataTable, Disclosure}` | rune-kit `Table` for DataTable |
| `DropdownMenu*`, `ContextMenu*`, `Select*` | `menu::{Menu, MenuItem, Sub, CheckItem, RadioItem}`, `menu::context_menu`, `select::Select` | adapt opencode `popup/{state,keys,nav,search,submenu}` state machine; visuals from Pal |
| `Popover`, `HoverCard`, `DismissHoverSurfaces`, `SurfaceCovered` | `popover::{Popover, HoverCard}` + `popover::motion` (no knobs; fixed tokens) | `anchored` + `child_exit` |
| `Dialog`, `AlertDialog`, `keepOpenWhileComposing` | `dialog::{Dialog, AlertDialog, DialogSize::{Default,Large,Wide,Full}}` | `modal`, `modal_trap`, layer stack |
| `Command*` | `command::{CommandInput, CommandList, CommandItem}` | `rune::Latest` for ranking, virtual rows |
| `Toaster`/`toast` | `toast::{Toaster, toast()}` | opencode `toast/state.rs` pattern + rune-kit `ToastStack` |
| `SplitView`, `Sidebar*`, `ScrollArea` | `shell::{SplitView, Sidebar, SidebarListGroup, SidebarListItem, ScrollArea}` (visual shells; behavior in planner-shell crates) | `system_material`, `backdrop_blur`, `scroll`, `virtual_rows` |
| `ListSearchField` | `field::ListSearchField` | text_input |
| `ErrorBoundaryView` | `empty_state::error_view` | |
| `AidenActivityMark` | `marks::ActivityMark { kind, size, active }` | `canvas(Shape)` per circle + `rune_motion` `Keyframes`/`LoopTrack` with the doc's cubic easings |
| `ProviderIcon`, `MemoryCardIcon`, `AidenIcon` | `marks::{provider_icon, memory_card_icon, aiden_icon}` | `aiden-icons` |
| `ToolbarPresence`, `usePresence` | `presence::{Presence, ToolbarPresence}` | `child_exit`, width `Transition` |
| `useLayer`, `returnFocus` | `layers`, `focus_return` | mirrors opencode-kernel `OverlayStack` semantics |
| `input-modality` | Rune built-in keyboard-only rings; `modality` module only adds the menu-pointer rule if Rune lacks it | verify (R7) |

### 3.6 Reuse from opencode-rune (MIT; add to `THIRD_PARTY_NOTICES.md`)

- Copy/adapt: `crates/opencode-ui/src/focus.rs` (ring ext, split halves), `palette.rs` `pal()` cache
  pattern and `Pal::ring_out/ring_in`, `dialog.rs` sizing shape (Aiden values), `popover/motion.rs`
  (`opening/closing` Tx helpers minus knobs), `popup/*` (menu state, keys, typeahead, submenu),
  `toast/{state,view}.rs`, `scroller.rs`, `tooltip.rs`, `odometer.rs` (if counters animate).
- Mirror, do not copy: `opencode-kernel` `OverlayStack`/`OverlayDispatcher` (shell spec decides),
  the `stories` feature + `--snap` playground for `aiden-sink`, `shell/appearance` wiring.
- Not reused: `rune-theme-opencode` (OpenCode brand), opencode `style.rs` constants (Inter 13 px),
  rune-kit's prebuilt Button/TextField metrics.

### 3.7 State machines

- `AppearanceIntent` (port of `appearance-runtime.ts:21-183`): monotonically increasing revision;
  `begin()` invalidates in-flight work; native theme change carries its own revision; failure rebases
  an older pending save. Pure, tested in `aiden-theme`.
- `TooltipClock`: `Idle → Pending(300ms) → Open → Closing → Warm(400ms)`; a hover in `Warm` opens at
  once; programmatic focus return never opens.
- `InfoHint`: `Closed → HoverPending(250) → OpenHover → (leave) ClosePending(120)`; click → `Pinned`;
  Escape/Tab-out from inside → `Closed` + focus to trigger.
- `Presence`: `Present → Exiting(until exit anims settle or computed end) → Unmounted`; reduce
  motion ⇒ unmount next frame; re-present cancels.
- `LayerStack`: ordered entries `(kind, name, order)`; tiers `panel < sheet < modal|menu|popover`;
  Escape to topmost uncovered layer that handles it; IME composition Escape is swallowed.

### 3.8 Fonts and icons

- Fonts: no bundling (privacy/size, matches Electron). `Tx::set_font_families(sans, mono)` with the
  stack names from `uiFontStack/codeFontStack` (Rune accepts comma family lists, `tok.rs:30-33`);
  `Family::SystemMono` for `sf-mono`. Rune matches Core Text advances for the system font
  (`rune-text/src/core_text_tests.rs`). Linux: fontconfig resolution of the same lists.
- Icons: `rust/tools/ts-fixtures/design/icons.mjs` (offline) reads the installed `lucide-react`
  0.542.0 `dist/esm/icons/*.js` `__iconNode` arrays (`lucide-static` is not a repo dependency),
  serialises each to an SVG body (stroke 2, 24 view box, `currentColor`) and emits
  `rune::Icon { name, view: 24.0, body }` statics into `aiden-icons/src/lucide.rs` for the 190 used
  glyphs; provider/model logos from `renderer/assets/*` the same way. Generated file is
  checked in; no network at build time.

### 3.9 Parity harness (golden tests)

1. `rust/tools/reference-shots/` (Node, headless Playwright Chromium, never a window): serves the
   React `component-sink.html` and per-package stories via Vite on 127.0.0.1 and renders each story
   in {aiden light, aiden dark, monochrome dark} × {ui 12, 14, 18}. The sink rewrites
   `data-reduce-motion` on mount and reads appearance from `localStorage`, so the tool seeds
   `localStorage["aiden-agent.appearance-v1"]` (with `reduceMotion: "on"`) through
   `page.addInitScript` and asserts the resulting `data-reduce-motion`/`data-theme`. It captures
   element screenshots of each story section, `rects.json` from a per-story golden manifest
   (golden key → CSS selector and Rune key; React has no `data-golden` attributes) and `tree.json`
   from CDP `Accessibility.getFullAXTree`, under the golden render contract of master plan 5.4
   (scale 2, opaque `#f6f7f9`/`#181b21` base, `translucentSidebar` off). Container stories use the
   `window.aidenAPI` stub and shared story fixtures (master plan 5.3). Files go to
   `rust/parity/reference/<shard>/<story>/` and are checked in.
2. `aiden-sink` renders the same story keys offscreen (`--snap`, `--settle`, `--crop KEY`), or in-process
   through `rune::render::{Gpu::test_headless, Offscreen, write_png}` (`runtime/tests/one_snap.rs`).
3. Tests compare rects exactly (±0.5 px; text widths ±1 px) via `Runtime::presented(key)` and
   pixels by tolerance (per-pixel ΔE2000 ≤ 2 outside text, SSIM ≥ 0.985 overall). Squircle corners
   are masked until R2 is resolved. Pixel and rect goldens run on macOS only in v0.1; Linux runs
   tree goldens (master plan 5.7).

---

## 4. Test mapping

Primary files in this area: **20 TS test files, 155 test cases**. Shared files owned by other specs
are listed after.

| TS file (cases) | Rust target | Kind | Milestone |
|---|---|---|---|
| `renderer/shared/appearance.test.ts` (29) | `aiden-theme/tests/appearance.rs` (same names, same loops over presets × schemes × contrast {0,default,100} × hc) + `resolved_tokens_fixture.rs` (120 token maps generated once from TS) ; the 4 source-grep cases (L498, L532, L654, L677) become `aiden-ui/tests/token_usage.rs` assertions on built `El` styles | unit + fixture | v0.1 |
| `renderer/lib/reduced-motion.test.ts` (2) | `aiden-theme/tests/reduce_motion.rs` + `aiden-ui` Runtime test that motion tokens collapse | unit | v0.1 |
| `renderer/lib/appearance-intent.test.ts` (6) | `aiden-theme/tests/intent.rs` | unit | v0.1 |
| `renderer/lib/dialog-motion-contract.test.ts` (4) | `aiden-ui/tests/dialog_motion.rs` (3; sample `presented_pose` at t=0/100/200 ms; overlay fill transparent; modal vs dialog elevation); provider-editor focus case → settings spec | Runtime | v0.1 |
| `renderer/lib/button-appearance-contract.test.ts` (4) | `aiden-ui/tests/button.rs` (3; icon-only/labeled same corners, selection controls round, control elevation has no 0.5 px ring); the docs-grep case is dropped (doc lint) | Runtime | v0.1 |
| `renderer/lib/text-entry-focus-contract.test.ts` (3) | `aiden-ui/tests/text_entry_focus.rs` (focus changes fill, never ring/border) | Runtime | v0.1 |
| `renderer/lib/scrollbar-gutter-contract.test.ts` (1) | `aiden-ui/tests/scroll_area.rs` (content width stable when bar appears) | Runtime | v0.1 |
| `renderer/components/ui-primitives.test.tsx` (13) | `aiden-ui/tests/primitives.rs` (keys via `Runtime::key_*`, a11y via `accessibility_json`) | Runtime | v0.1 |
| `renderer/components/ui-info-hint.test.tsx` (8) | `aiden-ui/tests/info_hint.rs` | Runtime | v0.1 |
| `renderer/lib/input-modality.test.ts` (4) | `aiden-ui/tests/modality.rs` | Runtime | v0.1 |
| `renderer/lib/use-presence.test.tsx` (5) | `aiden-ui/tests/presence.rs` | Runtime | v0.1 |
| `renderer/lib/layer-stack.test.tsx` (14) | `aiden-ui/tests/layers.rs` | unit + Runtime | v0.1 |
| `renderer/lib/focus-return.test.tsx` (11) | `aiden-ui/tests/focus_return.rs` | Runtime | v0.1 |
| `renderer/components/aiden-activity-mark.test.tsx` (6) | `aiden-ui/tests/activity_mark.rs` (shape count ≤ 11, frozen pose, phase offsets) | unit + Runtime | v0.1 |
| `renderer/lib/streaming-motion-contract.test.ts` (4) | owned by transcript spec | Runtime | v0.1 (transcript) |
| `renderer/lib/pill-appearance.test.ts` (8) | `aiden-theme/tests/secondary_sync.rs` | unit | later |
| `renderer/shared/generative-ui-theme.test.ts` (4) | `aiden-theme/tests/generative_vars.rs` | unit | later |
| `renderer/lib/assistant-motion-contract.test.ts` (5) | Live / scheduled tasks specs | Runtime | later |
| `scripts/check-aiden-rules.test.mjs` (23) | `rust/xtask` `check-aiden-rules` (raw color literal outside `aiden-theme`, literal easing outside `aiden-ui::motion`, brain icon, text-input ring) + its tests | unit | v0.2 |
| `tests/e2e/accessibility.spec.ts` (1) | `aiden-sink` a11y tree golden (`Runtime::a11y_json`) per core surface | golden | v0.2 |

New (no TS counterpart, parity enforcement): `aiden-ui/tests/golden_*.rs` per §3.9 — one per v0.1
story (~30 stories).

Shared, ported by other specs (for coverage accounting): `roving-rows.test.tsx` (12),
`use-resize-handle.test.tsx` (14), `focus-regions.test.tsx` (13), `focus-recovery.test.ts` (4) —
shell; `scroll-area-follow.test.tsx` (26) — transcript; `chat-top-bar-presence.test.tsx` (7) — shell.

v0.1 count from this area: 14 files, 108 cases (appearance 29, reduced-motion 2, appearance-intent 6,
dialog-motion 3/4, button 3/4, text-entry 3, scrollbar 1, ui-primitives 13, info-hint 8,
input-modality 4, presence 5, layer-stack 14, focus-return 11, activity-mark 6), plus
streaming-motion (4) through the transcript spec. Dropped as source-grep-only: 1 docs-grep case in
`button-appearance-contract`; reassigned: 1 provider-editor case in `dialog-motion-contract`.

---

## 5. v0.1 cut

Goal: every pixel on the v0.1 path (launch → sidebar of chats → open chat → send → streamed reply with
tool calls and approvals → Settings basics) is drawn by `aiden-ui` with tokens identical to Electron.

In v0.1:
- `aiden-theme` complete: types, presets, normalize/strict parse, theme-file import/export, resolver,
  safety, statics, sRGB mixes, apply, intent, mobile fixture parity.
- Theme switching live: mode (System/Light/Dark), all 10 presets, contrast, Increase Contrast, UI and
  code font size and family, font smoothing, Reduce Motion, chat width, translucent sidebar (vibrancy).
- `aiden-ui`: Pal/Type/Motion/Shape/Focus, Button (all variants/sizes), ActionGroup, TextField,
  TextArea, Text, InlineMetadata, Badge, Status, Callout, EmptyState, Separator, Label, FieldSet,
  Field, FieldRowButton, SettingsDisclosure, Switch, Checkbox, Radio, RadioChoiceCard, Segmented, Tabs,
  Slider, Tooltip, InfoHint, Kbd, ListSearchField, Menu (dropdown + context, sub, check/radio items),
  Select, Popover, Dialog, AlertDialog, Toast, ScrollArea chrome, Sidebar chrome + list items,
  ErrorBoundaryView, ActivityMark (6 chat marks plus `helix-twist`, 1.5 s, step 0.375,
  `styles.css:3023`, for the sidebar "Working" status), ProviderIcon, layers, presence, focus
  return, the Command list primitive (`CommandInput`, `CommandList`, `CommandGroup`, `CommandItem`,
  `CommandEmpty`; used by the model popover and the workspace picker), `HoverCard` (tasks chip),
  `ToastStack`, and `settings()` variants of FieldSet and Field. Each gets a sink story.
- Platform rendering (master plan D24): Linux text uses `FontSmoothing::WindfoilChromium`; the
  `fontSmoothing` On/Off mapping applies on macOS only. `SystemMaterial::Sidebar` only on macOS.
- `TextArea` turns spellcheck on (master plan D28).
- `aiden-icons`: lucide subset used by those surfaces, provider logos, Aiden mark.
- `aiden-sink` with v0.1 stories and the golden harness (light, dark, monochrome dark × 12/14/18).

Later milestones (explicit):
- v0.2: Command palette surface, DataTable, Stat, Progress, Disclosure, Live helix marks other
  than `helix-twist`, bot avatar sprites, `check-aiden-rules` xtask, a11y tree goldens, Linux pixel goldens,
  superellipse corners in Rune (R2).
- v0.3+: secondary windows (pill, quick chat, bot bubbles) appearance sync; generative UI theme vars
  and sandbox; Design Studio / Images Studio canvas tokens (`--xy-*`); terminal ANSI palette consumer;
  Live glass and spectrum; onboarding art; image-scan choreography; chart palette consumers.

---

## 6. Risks and open questions

Risks:
- **R1 Rune pin not cached.** Rev `15041b21` is absent from `~/.cargo/git/db`; this spec read
  `0d2cad2`. First build needs network to fetch the pin (with the patched winit, wgpu-hal, naga,
  parley_engine, accesskit forks at the same rev). Re-verify every API in §3.4 at the pin.
- **R2 Squircles.** Rune offers circular and Apple continuous corners (`clip.wgsl:6-29`), not CSS
  `corner-shape: squircle` (superellipse, exponent 4). Every button and the 40 px composer are visibly
  affected. v0.1 uses `continuous_corners()` with a radius factor tuned against goldens behind one
  `ShapeExt::squircle`: `SQUIRCLE_FIT = 9/16` (a 9 pt continuous corner for the 16 px button
  matches the 2x reference mask row by row within 1.4 px; the raw 16 pt clamped 28-36 pt buttons
  to a capsule). The `aiden-ui` golden binary's `button_corner_matches_the_css_squircle` crops
  one corner and fails on a capsule. v0.2 proposes a superellipse corner kind upstream in Rune.
- **R3 Number formatting.** TS uses `toFixed`/`Math.round`; Rust's defaults round ties differently.
  Without `js_to_fixed`/`js_round` the token strings drift by 0.001 and break the fixture test.
- **R4 Text metrics.** Chromium shapes SF with HarfBuzz; Rune matches Core Text, including the `trak`
  table. If Chromium does not apply `trak`, labels will be wider/narrower by fractions of a point and
  truncate differently. The rect goldens decide; fallback is `TextStyle::features("'trak' 0")`.
  CSS `line-height: normal` (code blocks) vs Rune's 1.25× default also needs measuring.
- **R5 Backdrop saturate.** `backdrop-filter: blur(12px) saturate(1.2)` has no saturate stage in
  Rune's `backdrop_blur`; sidebar glass over content will be slightly less saturated.
- **R6 Tooltips.** Done: `aiden_ui::tooltip::help_look` gives `El::help` main's `Tooltip` look and its
  300/400 ms timing, and shows it on keyboard focus. The view of every window with `.help` hints sets
  it with `Cx::help_look`; without it macOS draws its own after 0.5 s and never for the keyboard.
- **R7 Input modality nuances.** Rune draws rings for keyboard focus only, but Aiden's rule that a
  moving pointer inside a menu switches to pointer modality, and that modifier chords keep the
  current modality, must be verified against Rune; otherwise `aiden-ui::modality` overrides it with
  `no_focus_ring` until the next navigation key.
- **R8 Container queries.** Rune has no `@container`; each responsive component measures itself
  with `on_layout`, adding a one-frame layout pass on first show (mitigate with `--settle` in goldens
  and `cx.layout_with`).
- **R9 Golden fragility.** Pixel goldens depend on macOS version fonts; pin the runner image and keep
  rect JSON as the primary signal.
- **R10 Scope creep from rune-kit.** rune-kit components carry opencode metrics; using them as-is
  silently changes sizes. Only behavior/state machines may be reused, visuals always from `Pal`.

Open questions:
1. Do we accept the continuous-corner approximation for v0.1, or block v0.1 on an upstream Rune
   superellipse corner?
2. Should `aiden-theme` own the appearance intent machine, or should Settings (planner-settings)?
3. Where do `layers`/`focus_return` live: `aiden-ui` (this spec) or a shell kernel crate mirroring
   `opencode-kernel` (planner-shell)? One owner is needed before implementation.
4. Is `-apple-system` resolvable by Rune's family lookup, or must `aiden-ui` map `system` to Rune's
   default sans slot explicitly (and `rounded` to "SF Pro Rounded")?
5. Is the reference React sink (`component-sink.html`) complete enough for every v0.1 story, or do
   we add stories to it (that edits `renderer/`, which this port must not touch)? If not editable,
   the harness uses Playwright to mount components on a scratch page built from `renderer/` sources.
6. Linux: Electron's Linux title bar and fonts differ; are Linux pixel goldens required for v0.1?
