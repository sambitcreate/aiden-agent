# Aiden Desktop UI Unification Plan & 100% Coverage Ledger

> **Status:** Implementation Completed (Waves 1–5 Landed; Guardrails Enforced in CI)
> **Scope:** **478** desktop UI files audited across `renderer/`, root Electron `.html` shells, and `main/` HTML/CSS/Shadow-DOM generators; **440** migrated. The **38** `renderer/design/` files (design mode) are audited only, not migrated: see [Design mode exclusion](#design-mode-exclusion).
> **Companion Spec:** [`DESIGN.md`](../../DESIGN.md) (canonical token & component specification)
> **Lint Gate:** `npm run check:aiden-rules` (`scripts/check-aiden-rules.mjs` — **11** enforced rules; the three unification rules skip `renderer/design/`)

---

## Executive Summary — Implementation Completed (Waves 1–5)

All five unification waves defined below have been implemented across the desktop codebase and locked in with automated CI rules:

| Wave | Scope Delivered | Status |
|---|---|---|
| **Wave 1** | Token & Global CSS Foundation (`styles.css`, `appearance.ts`, `generative-ui-theme.ts`, `generative-ui-theme-snapshot.ts`): `--keyboard-focus-offset` fixes, `data-shape="circle"\|"flush"` squircle opt-out, `--radius-xs/sm`, `--z-*` ladder, `--surface-scrim`, `--motion-fast-duration`/`--motion-exit-duration`/`ease-decelerate`, static `--terminal-*`/`--theme-*` defaults, pruned duplicate `--bot-avatar-*` & unused tokens, fixed `aiden-dialog-in` (`10ms`→`--motion-duration`), side-aware `[data-side]` popovers, `0` CSS `ease-in` exits, compositor `.live-outline`/`.terminal-drawer`/`aiden-agent-event-in` | **Completed** |
| **Wave 2** | Shared Primitives & Core Dialogs (`ui.tsx`, `ui-primitives.tsx`, `list-search-field.tsx`, `agent-slider.tsx`, `onboarding-flow.tsx`, `settings-view.tsx`, `profile-view.tsx`, etc.): `RadioChoiceCard`, `FieldRowButton`, `Badge size="compact"` + `shrink-0 whitespace-nowrap`, `@container` `Field`, `Tooltip` `transform-origin`, compositor `Progress` `scaleX`, `bg-scrim` `SplitView`, Monochrome-Dark-safe `AgentSlider`/`Switch` thumbs, `Text` scale & semantic `color="red"` | **Completed** |
| **Wave 3A & 3B** | Core Chat, Composer, Assistant, Bots Workbench, Remote Views & all 17+ Settings pages: `.settings-responsive.settings-page` on Bot Workbench/dialogs, `BtwCard`/`AssistantLive`/`Composer` unification, `18px` font scaling + `"1 request"` pluralization, `tabular-nums`, `AidenActivityMark` replacing agent-activity spinners, unified Settings cards/separators/search/radio cards | **Completed** |
| **Wave 4** | Studios (outside design mode), Secondary Windows & Main Templates: opaque `CanvasNodeChrome` selection, dark `<MiniMap>` tokens, `images.css` `:root` migration + focus/filmstrip fixes, `<img>` `onError` fallbacks, Pill/Quick Chat/Bot Bubbles token & Reduce Motion parity, adaptive `main/` OAuth/Generative-UI templates | **Completed** |
| **Wave 5** | Automated Guardrails (`scripts/check-aiden-rules.mjs`: `no-decorative-status-border`, `no-stacked-focus-ring`, `no-raw-color-literal`; `literal-motion` ratcheted `12 → 10`), Component Sink expansion, `DESIGN.md` promotion, supporting doc sync, and 6 Aiden-adapted UI/motion skills in `.agents/skills/` | **Completed** |

### Design mode exclusion

Design mode (`renderer/design/`, design mode v2 from #1039 and its follow-ups) is owned and migrated separately. This unification leaves all **38** of its UI files exactly as `main` has them, so the Slice 5 rows for `renderer/design/` (rows 8–45), and the design-mode citations in P0-2, P0-3, P0-9, P0-13 and Pillar 6, record audit findings that are still open, not completed work. `no-decorative-status-border`, `no-stacked-focus-ring` and `no-raw-color-literal` skip `renderer/design/` (17 stacked `focus-visible:ring-2` sites remained there when this landed); every older rule still checks it. The studio canvas shared with Images (`renderer/canvas/`) is in scope.

### UI that landed after the audit

These desktop UI files reached `main` after the 478-file audit (2026-12-02) and before this work merged. They were not line-audited; they pass all 11 rules, and the token sweep moved their radii and motion to `rounded-pill` and `--motion-duration`/`ease-standard`:

| File | Notes |
|---|---|
| `renderer/components/settings/dictation-history-settings.tsx` | Skeleton bars on `rounded-pill`. |
| `renderer/components/settings/dictation-linux-paste-settings.tsx` | Clean. |
| `renderer/components/settings/dictation-vocabulary-settings.tsx` | Clean; shares the Vocabulary `FieldSet` with the custom dictionary, whose add form stacks by container width (`@[540px]:`). |
| `renderer/main/bots/bot-panel-header.tsx` | Clean on tokens; keeps explicit `focus-visible:outline-*` classes that the global focus outline already covers. |
| `renderer/main/bots/bot-panel-overview.tsx` | Status dot and skeletons on `rounded-pill`; rows use main's `bot-panel-row` inset-focus hook. |
| `renderer/pill/pill-error-notice.tsx` | Retry and Dismiss on `rounded-pill` and motion tokens. |

### Post-Unification Quantitative Metrics (Before → After)

| Metric | Baseline Audit | Post-Unification | Enforcement |
|---|---:|---:|---|
| Enforced rules in `scripts/check-aiden-rules.mjs` | 8 | **11** (PASS, 23/23 tests) | `npm run check:aiden-rules` |
| Decorative status borders (`no-decorative-status-border`) | 0 (untracked) | **0** | Automated AST lint |
| Stacked `focus-visible:ring-*` (`no-stacked-focus-ring`) | 25+ sites | **0** outside design mode (17 in `renderer/design/`, skipped) | Automated AST lint |
| `focus-visible:outline-accent` on non-text controls | 2 | **0** | Audited clean |
| Raw Tailwind color utilities (`no-raw-color-literal`) | 5 | **0** un-allowlisted (`1` allowlisted: `code-block.tsx` white SVG paper; `1` inline allowance: the off `Switch` thumb, kept white because `bg-popover` vanished on the Dark track) | Automated AST lint |
| `literal-motion` allowlist budget (`renderer/styles.css`) | `max: 12` | **`max: 10`** | Ratcheted in `aiden-rules-allowlist.json` |
| CSS `ease-in` exit animations in `renderer/*.css` | 7 | **0** | Compositor/decelerate exits |
| Unguarded `animate-spin` / `animate-pulse` in `renderer/` | 80 / 19 | **0 / 0** | Audited clean (`motion-safe:` guarded) |

*(Sections 1–4 below preserve the complete 478/478 baseline audit inventory, root-cause architecture, and per-file unification ledger.)*

---

## 1. 100% UI File Coverage Proof & Quantitative Rollup

### 1.1 Authoritative Inventory Reconciliation

Programmatic full-repo discovery (`renderer/` unlimited depth, root `.html`, and `main/` UI generators, excluding `*.test.*` and `*.spec.*`) established an exact desktop UI surface of **478 files**:

| Inventory Layer | Exact Count | Breakdown |
|---|---:|---|
| Non-test `renderer/` `.tsx` files | **439** | All React desktop components, views, studios, overlays, and `renderer/lib/*.tsx` |
| Non-test `renderer/` `.css` files | **10** | `renderer/styles.css` + 9 feature/secondary stylesheets |
| Non-test `renderer/` `.html` files | **0** | All HTML shells live at repo root |
| Root Electron `.html` window shells | **6** | `main-window.html`, `pill.html`, `quick-chat.html`, `bot-bubbles.html`, `component-sink.html`, `visual-snapshot.html` |
| Theme, appearance, motion & sprite `.ts` files under `renderer/` | **15** | 9 under `token-architect`, 3 under `slice-5-design-studio`, 3 under `slice-7` addendum (`use-reduce-motion.ts`, `activity-marks.ts`, `bot-sprite.ts`) |
| **Core Desktop UI Manifest Subtotal** | **470** | **100% of `renderer/` UI + root shells** |
| Outside-`renderer/` Desktop UI generators (`main/`) | **8** | `generative-ui-html.ts`, `generative-ui-kit.ts`, `visual-viewer-document.ts`, `visual-snapshot-main.ts`, `browser/service.ts` (L2260), `browser/grab-runtime/overlay.ts`, `mcp-oauth-loopback.ts`, `design-canvas/bridge-source.ts` |
| **Total Authoritative Desktop UI Files** | **478** | **0 unmapped files, 0 cross-slice overlaps** |

*Note on non-UI `.ts` files also verified during inspection:* `audit-design-studio` additionally read and marked **Clean** all **19** pure-logic `.ts` modules under `renderer/design/` and `renderer/canvas/` (64 total files in report: 45 UI + 19 logic), and `audit-secondary-windows` additionally read and marked **Clean** **2** pure-logic `.ts` modules under `renderer/bot-bubbles/` (`bot-head-status.ts`, `head-layout.ts`; 33 total files in report: 31 UI + 2 logic). Accounting for those 21 non-UI logic files yields **499 total files inspected** across the 8 audit reports, with **478 / 478 (100.0%)** of desktop UI files verified.

### 1.2 Slice-by-Slice Audit Rollup (478 UI Files)

| Slice ID | Audited Scope | Total UI Files | Clean | Minor Drift | Major Drift | Clean % |
|---|---|---:|---:|---:|---:|---:|
| `token-architect` | Token Architect (Design Tokens & Runtime) | **10** | 6 | 3 | 1 | 60.0% |
| `slice-1-core-a-l` | Slice 1: Core Components (A–L + aiden-ui + assistant + bots) | **122** | 65 | 49 | 8 | 53.3% |
| `slice-2-core-m-z` | Slice 2: Core Components (M–Z + sidebar + spending + usage + onboarding-art) | **101** | 48 | 39 | 14 | 47.5% |
| `slice-3-settings` | Slice 3: Settings & Profile Views | **72** | 18 | 30 | 24 | 25.0% |
| `slice-4-bots-main` | Slice 4: Bots Views, Main Views & renderer/lib TSX | **68** | 38 | 18 | 12 | 55.9% |
| `slice-5-design-studio` | Slice 5: Design Mode & Studio Canvas | **45** | 24 | 12 | 9 | 53.3% |
| `slice-6-images-studio` | Slice 6: Images Studio, Visual Viewers & Component Sink | **29** | 12 | 15 | 2 | 41.4% |
| `slice-7-secondary-windows` | Slice 7: Secondary Windows, Root HTML Shells & Extra/Main UI Templates | **31** | 13 | 15 | 3 | 41.9% |
| **Total** | **All Desktop UI Surfaces (0 Missed)** | **478** | **224** | **181** | **73** | **46.9%** |

### 1.3 Quantitative Drift Baseline (Automated Static Scans)

| Drift Metric | Measured Total | Notes & Root Interpretation |
|---|---:|---|
| **Hardcoded hex colors** | **493** total / **119** non-token | 374 live in token definitions (`appearance.ts` 229, `styles.css` 121, `generative-ui-theme.ts` 24); 119 across 14 non-token files (top: `bot-sprite.ts` 49 intentional sprite art, `terminal-drawer.tsx` 21 fallbacks, `profile-share-card.tsx` 16, `onboarding-art.css` 8, `live-ribbon-wave.tsx` 6). 3 PR numbers (`#554`) excluded. |
| **Hardcoded literal `rgb()`/`rgba()`** | **103** total / **9** non-token | 94 in `styles.css` / `appearance.ts`; 9 across 5 non-token files (`live-ribbon-wave.tsx` 4 alpha masks, `terminal-drawer.tsx` 2, `onboarding-art/*.css` 3). |
| **True raw Tailwind color utilities** | **5** | `bg-white` (2: `agent-slider.tsx:302`, `ui.tsx:2506`), `bg-black` (1: `browser-recording-card.tsx:92`), `bg-black/10` (1: `ui.tsx:737`), `bg-[#fff]` (1: `code-block.tsx:109`). *(46 `text-red`/`bg-red`/`text-green`/`bg-green` map to Aiden `@theme inline` tokens.)* |
| **Arbitrary `rounded-[...]` / CSS radii** | **16** / **55** distinct | 16 `rounded-[...]` in 12 TSX files (`rounded-[2px..2rem]`) + 208 `rounded-*` utilities + 55 CSS `border-radius` values (missing `--radius-xs`/`--radius-sm`). |
| **Arbitrary `text-[...]` / raw `text-xs`/`sm`** | **14** / **20** | 8 arbitrary `px` in `settings-view.tsx` & `profile-view.tsx` (`13px`–`22px`), 6 `em` in `markdown.tsx` / `activity-feed.tsx` / `themed-mark.tsx`; plus 13 `text-xs` & 7 `text-sm` bypassing `--ui-font-size`. |
| **Arbitrary `shadow-[...]` / `z-[...]`** | **3** / **10** | `shadow-[...]` in `bot-advanced.tsx`, `agent-slider.tsx`; `z-[45..80]` across 5 files (plus `z-index: 75` in `design-canvas.css`, `2147483000` in `styles.css`). |
| **Text-input accent focus rings** | **0 violations** | `check-aiden-rules.mjs` `text-input-focus-ring` passes with 0 entries; 2 non-input `focus-visible:outline-accent` violations exist (`message-bubble.tsx:379`, `rich-link.tsx:185`). |
| **Brain icons / illustrations** | **0 violations** | Verified by AST rule `no-brain-icon` and full `renderer/` scan. |
| **`node scripts/check-aiden-rules.mjs`** | **PASS (0 errors)** | **105** allowlist entries (95 `no-source-grep-test`, 5 `network-allowlist`, 3 `no-local-structural-guard`, 1 `literal-motion` `max:12`, 1 `no-dialog-dom-sniff`) + **4** inline allowances. |
| **CSS custom property hygiene** | **0** undefined / **6** unused | 0 truly undefined `var(--...)` in `renderer/`; 7 local-only secondary CSS vars; 6 unused `@theme inline` tokens (`--color-*-foreground`, `--shadow-toast`); 14 duplicate `--bot-avatar-*` lines in `.dark`; 15 runtime tokens missing static CSS defaults. |
| **Motion & compositor audit** | **80** spins / **22** hot paths | `103` `animate-spin` in 47 files (**80** unguarded by `motion-safe:`/`motion-reduce:`), `53` `animate-pulse` in 27 files (**19** unguarded), `101` literal `duration-*`, `79` `ease-out`, `18` TSX + `7` CSS `ease-in` exits, **22** layout/paint-thrashing hot-path animations across 15 files, `0` `transition-all`. |
| **Adversarial resilience (`break-ui`)** | **32** findings (**12** Broken) | **12 Broken**, **13 Ugly**, **7 Fragile** across 26 files — viewport queries inside narrow panes, `overflow-hidden` focus clipping, `--ui-font-size: 18px` overflow/clipping, missing `Badge` `shrink-0`/`whitespace-nowrap`, `tabular-nums` jitter, deep Design Layers squeeze, and 8 bare `<img>` elements without `onError`. |

---

## 2. Root-Cause Unification Pillars

Most of the 254 files with drift trace back to **6 technical root-cause pillars** plus a **7th Governance & Workflow pillar**. Fixing these shared hubs eliminates ~70% of downstream surface inconsistencies automatically.

### Pillar 1: Global CSS & Token Layer Foundation (`renderer/styles.css`, `appearance.ts`, `generative-ui-theme.ts`)
1. **Fix `--keyboard-focus-offset` `!important` shadowing bug (`renderer/styles.css:865-868`):**
   - `outline-offset: var(--keyboard-focus-offset, 2px) !important` silently overrides 8+ component rules that set raw `outline-offset: -2px` or `3px` (`styles.css:55,79,82,2203,2316,2605`, `bot-bubbles.css:68`, `studio-canvas.css:17`) and breaks `focus-visible:-outline-offset-2` in `bot-routines.tsx`, `bot-workbench.tsx`, `bot-advanced.tsx`, `bot-sidebar.tsx`.
   - Migrate all inset/outset overrides onto `--keyboard-focus-offset: -2px` / `3px`, eliminate `overflow-hidden` clipping around focusable rows (`web-search-settings.tsx`, `thinking-control.tsx`, `bot-routines.tsx`, `image-library.tsx`, `images.css` filmstrip), and remove stacked `focus-visible:ring-2` / `ASSISTANT_LIVE_FOCUS_CLASS` / `focus-visible:outline-none` on non-text controls across 30+ files.
2. **Scope the global `16px squircle` button rule (`renderer/styles.css:830`):**
   - Unlayered `:root :is(button, [role="button"], ...)` hijacks full-width flush settings rows, folder list rows, backdrop scrim `<button>` (`ui.tsx:737`), `10px` React Flow `<Handle role="button" className="image-port">`, thumbnail buttons, and pill-shaped composer buttons (`todo-panel.tsx`, `pill-app.tsx`).
   - Add an explicit opt-out class (e.g. `.no-squircle` / `data-plain-button`) or shared `FieldRowButton` primitive for flush list rows, non-button backdrops, and circular canvas ports.
3. **Add missing semantic tokens so components stop hardcoding:**
   - **Micro & bubble radii:** `--radius-xs: 4px`, `--radius-sm: 6px`, `--radius-bubble: 16px` (or `20px`).
   - **Z-index ladder:** `--z-sticky: 10`, `--z-chrome: 20`, `--z-panel: 30`, `--z-popover-inline: 40`, `--z-floating: 45`, `--z-overlay: 50`, `--z-onboarding: 60`, `--z-modal-top: 70`, `--z-window-controls: 80`.
   - **Motion durations & decelerate utility:** `--motion-fast-duration: 150ms`, `--motion-exit-duration: 120ms`, `--motion-panel-duration: 300ms`, plus `--ease-decelerate: var(--motion-decelerate-easing)` in `@theme inline`.
   - **Surface, scrim, HUD & opacity tokens:** `--surface-scrim`, `--surface-card-settings`, `--elevation-hud` (with dark-mode hairline edge for `.aiden-live-trigger` & `.gemini-live-hud`), `--live-glass-danger` (fixing contrast on `.live-ribbon-end` & `.oa-live-pill-end`), `--opacity-disabled: 0.45`.
   - **Static CSS defaults for runtime-only tokens:** Define baseline `:root` & `:root.dark` fallbacks for the 12 `--terminal-*` tokens and 3 `--theme-*` tokens so `terminal-drawer.tsx` drops its 21-hex fallback table.
4. **Prune duplicate & stale token definitions:**
   - Remove the 14 duplicate `--bot-avatar-*` lines in `:root.dark` (`styles.css:476-489`), unused `--bot-avatar-marker`, unused `--theme-raised` (`appearance.ts:1166`), and the 5 unused `@theme inline` `*-foreground` tokens (`styles.css:258-266`) + `--shadow-toast`.
   - Consolidate the 4 scattered `:root` / 2 `:root.dark` blocks in `styles.css`; fix Settings H1 (`26px` fixed → `--ui-font-size`-scaled) and unify `FieldSet` (`14px` inside `.settings-page` vs `16px` outside) with `SettingsDisclosure` (`16px`).
   - Sync `generative-ui-theme-snapshot.ts`, `generative-ui-theme.ts`, and `main/services/generative-ui-{html,kit}.ts` from stale `#6b6b68`/`#181817`/`#0b7de5` to Aiden's `#535862`/`#3D3F41`/`#006AD6`.

### Pillar 2: Shared `ui.tsx` & `ui-primitives.tsx` Primitive Consolidation
1. **Fix token leaks inside `ui.tsx` & `ui-primitives.tsx` itself:**
   - `SwitchPrimitive.Thumb` (`ui.tsx:2506`): `bg-white` → `bg-popover` (or `--surface-switch-thumb`).
   - `SplitView` compact backdrop (`ui.tsx:737`): `bg-black/10` raw `<button>` → `<div aria-hidden className="bg-scrim ...">` (or explicit opt-out).
   - `SelectTrigger size="small"` (`ui.tsx:2436`): `rounded-lg` → `rounded-menu`.
   - `Status` (`ui.tsx:308`) & `Text color="red"` (`ui.tsx:206`): align from `bg-control text-red` / `--support-red` to `bg-status-red-surface text-status-red` / `text-status-red`.
   - Deduplicate `Button variant="glassAccent"` vs `"accent"` (`ui.tsx:129-132`); expose `heading2`, `large-strong`, `mini` on `Text`; add `muted` prop / `data-message-bubble` on `SafeMessageBubble`; add `size="compact"` (`h-4.5 px-1.5 text-mini`) to `Badge` (eliminating 8+ hand-rolled micro-badges).
2. **Promote 5 missing composite primitives to replace duplicated local implementations:**
   - **`ListSearchField`**: Fix inverted `border-field bg-background focus-within:bg-input` polarity (`list-search-field.tsx:17`) to borderless filled `bg-input focus-within:bg-control` (zero focus outline), add `fullWidth` option, and replace all 8 custom search bars (`settings-view.tsx`, `shortcut-settings.tsx`, `mcp-settings.tsx`, `web-search-settings.tsx`, `image-generation-settings.tsx`, `keyboard-shortcuts-dialog.tsx`, `files-panel.tsx`, `scheduled-tasks-view.tsx`).
   - **`RadioChoiceCard`**: Borderless `rounded-card bg-well hover:bg-list-hover has-[[data-state=checked]]:bg-list-selection` (no `cursor-pointer`, no double ring), unifying 5 divergent patterns across 7 Settings pages.
   - **`FieldRowButton`**: Flush full-width clickable row inside `FieldSet` (`border-radius: 0`, first/last inherit `--settings-card-radius`, inset `after:bg-separator`, `[--keyboard-focus-offset:-2px]`), unifying `bot-routines.tsx`, `bot-advanced.tsx`, `bot-open-work-page.tsx`, `web-search-settings.tsx:327`, and `remote-folder-list.tsx`.
   - **`ComposerStatusPill` & `ComposerPopoverTray`**: Unify `TodoPanel` (`todo-panel.tsx`) with `SubagentComposerPill` (`subagent-composer-pill.tsx`), and `ComposerHistoryPopover` / `ComposerMentionPicker` / `ComposerSlashPalette`.
   - **`InlineActionButton`**: Unify `copy-button.tsx`, `code-block.tsx:76`, and `fork-message-button.tsx`.
3. **Retire legacy native HTML controls & spinners:**
   - Migrate 14 `<select className="browser-select">` → `Select`; 6 raw `<input type="checkbox">` (`browser-settings`, `form-fill-approval`, `link-open-dialog`, `peer-project-clone-dialog`) → `Checkbox`/`Switch`; 2 `<input type="range">` → `Slider`; 2 `<input type="time">` (`bot-interruptions-page.tsx`) → `Input`; raw `<details>` → `SettingsDisclosure`/`Disclosure`; `Loader2`/`LoaderCircle` initial-read spinners (20+ files) → `Skeleton` / `AidenActivityMark`; bare `.focus()` calls (9 files) → `returnFocus()`; DOM `[role="menu"]` sniffs → `hasOpenLayer()`.

### Pillar 3: Settings, Onboarding & Bot Workbench `.settings-surface` Unification
1. Apply `.settings-responsive.settings-page` consistently to **Onboarding** (`onboarding-flow.tsx`, `onboarding-bots-step.tsx`) and **Bot Workbench / Bot dialogs** (`bot-workbench.tsx`, `bot-advanced.tsx`, `bot-peers.tsx`, `bot-routine-models.tsx`) so `FieldSet` cards get `--settings-card-fill` + `@container settings-content (max-width: 540px)` reflow instead of falling back to unstyled `bg-well` or viewport breakpoints.
2. Eliminate cross-page Settings drift across all 17+ pages:
   - Single `28px` group rhythm (`FieldSet mb-7`; drop parent `gap-6`/`gap-5`/`gap-4` wrappers that cause 44–52px gaps).
   - Single-layer `FieldSet` cards (remove nested `.settings-card` inside `<details>` in `providers-settings`, `provider-editor`, `custom-model-options`, and remove `bg-popover shadow-control` in `web-search-settings` & `model-manager-view`).
   - 16px inset separators only (remove double `border-t` in `diagnostics-settings`, `about-settings`, and full-bleed `<Separator />` / `border-b`).
   - Uniform `size="small"` (`28px`) trailing row controls (remove `h-10` overrides and inconsistent `size="medium"` `SelectTrigger`/`Button`s).
   - Replace 16 files' viewport `sm:` / `max-[540px]:` classes with `@container settings-content`; remove 11 `cursor-pointer` overrides; fix `<Callout color="neutral">` (`tts-settings.tsx:496`), broken `open:rotate-180` (`web-search-settings.tsx:1954`), unicode `●`/`⚠` (`telegram-settings.tsx`), and hardcoded `#138af2` + literal `px` font sizes (`settings-view.tsx`, `profile-view.tsx`).

### Pillar 4: Studios, Secondary Windows & Main-Process Templates Parity
1. **Design Studio & Studio Canvas:** Composite `--surface-list-selection` over opaque `var(--surface-popover)`/`tint` in `CanvasNodeChrome`; add dark-mode `--xy-minimap-*` tokens in `studio-canvas.css`; lower presentation `main` from `z-index: 75` to `45` so `z-50` dialogs/CommandPalette stay reachable; replace `TweakNumber`/`TweakColor` raw inputs with focus-visible `Slider` & swatch; unify `FormatBar`, `PageTextBar`, and `DesignPresentBar` onto `glass-surface squircle-control rounded-button`, `size="small" variant="bar"`, and `h-4` dividers; apply `code-font-sized` to `HighlightedCode`; integrate `CommentBox` with `useLayer` + `returnFocus`.
2. **Images Studio & Visual Viewers:** Rewrite `renderer/images/images.css` from `@theme inline` `--color-*`/`--radius-*` to live `:root` tokens (`--surface-*`, `--text-*`, `--border-*`, `--accent`) + Tailwind radius classes; fix workflow card double focus ring and pointer `::after` leak; fix `.image-port` circle and filmstrip/library focus-ring clipping; back floating error `<Callout>` in `workflow-editor.tsx` with `bg-popover shadow-popover` and align toolbars to `variant="bar"`; fix `ViewerPanel` `<dl>` `text-small`, `visual-snapshot/main.tsx` preset + `reduceMotion`, and `visual-viewer/main.tsx` `installInputModality()`.
3. **Secondary Windows & Main Templates:** Upgrade `pill-app.tsx` raw buttons to `Button` + `motion-safe:animate-pulse`; migrate `quick-chat/floating-composer.tsx` & `floating-chat-app.tsx` to `<Textarea>`, `--ui-font-size`-scaled `text-regular`/`text-small`, `variant="destructive"` mic, and `border-separator`; fix `bot-bubbles.css` `--keyboard-focus-offset: 3px`, `reduce-motion` gating, `hasOpenLayer("menu")`, and `300ms` `TooltipProvider`; update `main/services/generative-ui-{html,kit}.ts`, `visual-snapshot-main.ts`, and `mcp-oauth-loopback.ts` (adaptive light/dark Aiden palette).

### Pillar 5: Motion Feel, Removal & Compositor Performance (`animate`, `review-animations`, `remove-animations`, `animation-performance`)
1. **Fix dialog/popover feel, origin anchoring, and sluggish `ease-in` exits:**
   - **Dialog entrance bug (`renderer/styles.css:1541-1561, 1764-1774`):** `aiden-dialog-in` runs for **`10ms`** (sub-frame at 60Hz) and over-scales from `0.9` instead of `--motion-popup-scale` (`0.96`), while `aiden-dialog-out` exits with `120ms ease-in`. Replace with `var(--motion-duration) var(--motion-easing)` enter from `var(--motion-popup-scale)` and `120ms var(--motion-decelerate-easing)` exit.
   - **Directional Radix popovers & Tooltip origin (`renderer/styles.css:1581-1600, 1776-1780`, `renderer/components/ui-primitives.tsx:250-255`):** Replace hardcoded `translateY(-4px)` in `aiden-popover-in/out` (which fights `data-side="top"|"left"|"right"`) with `data-side`-driven `--popover-shift-x/y` CSS variables, and add `origin-[var(--radix-tooltip-content-transform-origin)]` + `data-slot="tooltip-content"` to `Tooltip`.
   - **Eliminate all 7 CSS `ease-in` exits (`renderer/styles.css:1708, 1768, 1774, 1780, 1794, 1815, 1935`)** plus 18 TSX `ease-in` hits → `var(--motion-decelerate-easing)` at `100–140ms`.
2. **Eliminate all 22 layout/paint-thrashing hot-path animations across 15 files (compositor-only `transform` + `opacity`):**
   - **`.live-outline` (`renderer/styles.css:3422-3479`):** Replace 60fps `@property --live-outline-angle` `conic-gradient` + `filter: blur(14px)` (which lacks a hidden-document pause) with a static oversized gradient rotated via `transform: rotate(360deg)` on the compositor + `:root[data-document-hidden] .live-outline { animation-play-state: paused !important; }`.
   - **Transcript column dock reflow (`renderer/styles.css:2591-2593`):** Remove `transition: margin-left 300ms ease-out, max-width 300ms ease-out` on `[data-chat-card-inset] .chat-content-column`; settle column width immediately and animate Quick View via `transform: translateX(...)`.
   - **Streaming activity row blur (`renderer/styles.css:1645-1669, 1924-1937`):** Strip `filter: blur(1px)` from `aiden-agent-event-in/out`; animate pure `opacity` + `translateY`.
   - **Interruptible `.terminal-drawer` (`renderer/styles.css:1494-1539, 1701-1710`):** Replace colliding `transition: height` + `@keyframes aiden-terminal-drawer-in/out` (`height`) with a single interruptible `transform: translateY` + `opacity` transition using `@starting-style`.
   - **Voice Pill 60fps layout & Live Ribbon blur (`renderer/pill/pill-app.tsx:162-188`, `renderer/components/assistant/live-ribbon-wave.tsx:80, 146-171`):** Replace 60fps `bar.style.height` writes in `pill-app.tsx` with `transform: scaleY(...)`/`clip-path` (or `<canvas>`) gated by `prefersReducedMotion()`; remove per-frame `ctx.filter = "blur(5px)"` and the 1s `setTimeout` Reduce Motion polling loop in `live-ribbon-wave.tsx`.
   - **Shimmer, progress, pointers & panels:** Move `aiden-thinking-shimmer` (`renderer/styles.css:1623-1632, 1823-1845`) off `background-position`; migrate `Progress` (`renderer/components/ui-primitives.tsx:219-222`, `renderer/components/settings/model-manager-view.tsx:40`) from `width` to `transform: scaleX`; migrate `.bot-computer-pointer` (`renderer/styles.css:89-90`) and `.device-mini-player-settle` (`renderer/styles.css:2612-2614`) from `left`/`top`/`width`/`height` to `transform: translate3d`; trim `24px` `backdrop-filter` (`renderer/styles.css:1158-1160`) over live canvases/transcripts to `12px`.
3. **Remove noisy read-path spinners & close `:root[data-reduce-motion]` leaks:**
   - Replace agent-activity `Loader2`/`LoaderCircle` spins (`renderer/components/sidebar/chat-row.tsx:314`, `renderer/components/chat-row-status.tsx:57`, `renderer/components/todo-panel.tsx:16, 239`, `renderer/components/fork-summary-card.tsx:42`, `renderer/pill/pill-app.tsx:656`, `renderer/quick-chat/floating-composer.tsx:438, 572`) with `<AidenActivityMark>`.
   - Remove passive read-path `RefreshCw`/`Loader2` spins (`renderer/components/command-palette.tsx:838, 886, 964, 1053, 1141, 1157`, `renderer/components/files-panel.tsx:635`, `renderer/components/review-panel.tsx:480, 635`, `renderer/components/artifacts-panel.tsx:904`, `renderer/components/browser-panel.tsx:432, 533`, `renderer/components/chat-sidebar.tsx:411, 424, 1777`); shorten `.streaming-reveal` (`renderer/styles.css:1853-1863`) from `450ms → 120ms` and simplify `.chat-title-reveal-character` (`renderer/styles.css:1603-1612`) to single-node fade.
   - Prefix all **80** unguarded `animate-spin` and **19** unguarded `animate-pulse` utilities with `motion-safe:`; fix `renderer/bot-bubbles/bot-bubbles.css:71-73, 108` Reduce Motion contradiction & ungated `.bot-bubble-ring`; stamp `data-reduce-motion="true"` in `renderer/visual-snapshot/main.tsx`.
   - **Ratchet `literal-motion` allowlist (`scripts/aiden-rules-allowlist.json:8`) from `max: 12 → 10`** by migrating `.reasoning-body` (`renderer/styles.css:1871`) and `.aiden-live-trigger` (`renderer/styles.css:2738`) onto `var(--motion-duration) var(--motion-easing)`.

### Pillar 6: Adversarial Layout & Data Resilience (`break-ui`)
1. **Migrate narrow-pane viewport queries to `@container`:**
   - Convert `Field` (`renderer/components/ui.tsx:412`) from viewport `max-[540px]:` to `@container` queries and attach `.settings-responsive.settings-page` on `renderer/main/bots/bot-workbench.tsx:234` (preventing 2-column crush inside the 340–360px side panel).
   - Migrate `renderer/main/bots/bot-routine-editor.tsx:276` (`max-[420px]:`), `renderer/components/settings/dictation-dictionary-settings.tsx:51` (`sm:`), `renderer/components/settings/web-search-settings.tsx:989, 1848, 1919`, `renderer/components/settings/hooks-settings.tsx:696, 776`, `renderer/components/settings/codex-provider-settings.tsx:525`, and `renderer/components/settings/peer-add-device-sheet.tsx:120` to `@container`; cap `renderer/design/design-tweaks-panel.tsx:811` with `max-w-[calc(100%-1.5rem)]`.
2. **Harden `Badge`, long identifiers, and `min-w-0` flex headers:**
   - Add `shrink-0 whitespace-nowrap min-h-6 py-0.5` to `Badge` (`renderer/components/ui.tsx:236`) so multi-badge rows never compress or clip vertically.
   - Add `min-w-0` + `title` tooltips on truncated primary identifiers in `renderer/components/settings/skills-settings.tsx:223-236`, `renderer/components/settings/mcp-settings.tsx:414-419, 672-678`, `renderer/components/settings/providers-settings.tsx:380-390`, `renderer/components/settings/web-search-settings.tsx:336-348`, `renderer/components/composer.tsx:3116, 3130, 3138, 3148`, `renderer/components/settings/dictation-dictionary-settings.tsx:96, 102`, and `renderer/components/usage/model-scoreboard.tsx:112-118`.
3. **Fix `--ui-font-size: 18px` scaling, fixed heights, and singular pluralization:**
   - `renderer/components/composer.tsx:3560`: replace fixed `h-8 w-34` on `.composer-permission-control` (`"Full acce…"`) with `min-h-8 w-auto min-w-34 max-w-52 py-1`.
   - `renderer/components/usage/model-scoreboard.tsx:27, 62`: fix `"1 requests"` pluralization bug (`=== 1 ? "request" : "requests"`) and replace fixed `w-[108px]` with `min-w-[108px] w-auto`.
   - `renderer/pill/pill-app.tsx:597, 683` + `main/windows/pill-window.ts:14-15`: clamp pill `--ui-font-size` (`clamp(12px, var(--ui-font-size), 15px)`) and add `line-clamp-2` + `title` so multi-line errors do not overflow the fixed `280×56px` window.
   - Scale Quick Chat (`renderer/quick-chat/floating-composer.tsx:366, 404, 450`, `renderer/quick-chat/floating-chat-app.tsx:1080, 1157, 1253, 1262`) and Settings nav/H1 (`renderer/main/settings-view.tsx`, `renderer/styles.css:1192, 2104`) onto `--ui-font-size`, and switch fixed `h-5`/`h-6`/`h-7` on text controls (`renderer/components/ui.tsx:111, 236`, `renderer/main/bots/bot-sidebar.tsx:142`, `renderer/components/sidebar/inbox-view.tsx:458, 487, 505`) to `min-h-*`.
4. **Stabilize live counters, deep layer trees, keyboard grid reflow, unbounded lists & broken images:**
   - Add `tabular-nums` to 6 jittering numeric counters (`renderer/images/viewer/viewer-panel.tsx:78`, `renderer/components/settings/web-search-settings.tsx:284, 1738, 1790`, `renderer/components/settings/mcp-settings.tsx:399, 511`, `renderer/images/image-library.tsx:133, 135`, `renderer/main/bots/bot-open-work-page.tsx:238`, `renderer/quick-chat/floating-chat-app.tsx:1255`).
   - Clamp Design Layers indent to `Math.min(depth, 6) * 12`, collapse idle hover actions (`hidden group-hover/layer:flex group-focus-within/layer:flex`), switch to `min-h-8`, and prepend the full layer name to `title` (`renderer/design/design-side-panel.tsx:593, 597, 620-621, 644-680`).
   - Fix `O(N)` `getBoundingClientRect()` arrow-key reflow + add paging in `renderer/images/library-grid.tsx:57-61, 86-113` (and adopt `useListLimit` on unbounded `chat-sidebar.tsx`, `dictation-dictionary-settings.tsx`, `skills-settings.tsx`, `mcp-settings.tsx`); eliminate `overflow-hidden` focus clipping (`bot-routines.tsx:90`, `bot-page-shell.tsx:64`, `web-search-settings.tsx:286, 327, 1722`, `peer-add-device-sheet.tsx:116`, `images.css:264-296`, `design-tweaks-panel.tsx:811, 824`, `ui.tsx:466`).
   - Add `onError` semantic placeholders (`bg-well text-tertiary` + `ImageOff`) to all **8** bare `<img>` surfaces (`renderer/images/library-grid.tsx:107`, `renderer/images/history-panel.tsx:93`, `renderer/images/workflow-grid.tsx:38`, `renderer/images/viewer/viewer-panel.tsx:162`, `renderer/images/nodes/output-node.tsx:25`, `renderer/images/nodes/image-input-node.tsx:13`, `renderer/quick-chat/floating-composer.tsx:369`, `renderer/design/design-tweaks-panel.tsx:385`).

### Pillar 7: Governance, Lint Ratchet, Component Sink & Workflow
1. **Extend `scripts/check-aiden-rules.mjs` with new automated rules:**
   - `no-raw-color-literal` (ban `#hex`, literal `rgb()`, and `bg-white`/`bg-black`/`bg-zinc-*` outside allowlisted token/sprite files)
   - `no-decorative-status-border` (ban `border-red*`, `border-status-*`, `border-support-*`)
   - `no-stacked-focus-ring` (ban `focus-visible:ring-*` on elements governed by global `--focus-ring`, and warn on raw `outline-offset` in CSS instead of `--keyboard-focus-offset`)
   - Ratchet `literal-motion` allowlist (`scripts/aiden-rules-allowlist.json:8`) from `max: 12 → 10`
2. **Expand `renderer/component-sink/component-sink.tsx`:** Showcase `AidenActivityMark`, `ProviderIcon`, `MemoryCardIcon`, `.squircle-action-group`, `RadioChoiceCard`, `ListSearchField`, `FieldRowButton`, Appearance `contrast` / `reduceMotion` / `uiFontSize` controls, plus a dev-only `"Demo data / Worst case"` `break-ui` toggle.
3. **Sync canonical docs:** Keep [`DESIGN.md`](../../DESIGN.md) as single visual source of truth; add an explicit "Superseded Rules" callout to `docs/chatgpt-desktop-ui-inspiration.md`; sync `docs/design-guide.md` (`size="full"` `94vh`) and `docs/settings-design-system.md` (dynamic Settings H1 scaling).
4. **Governance & Workflow (Aiden UI & Motion Skills):** Every UI unification PR and new desktop surface is governed by the 6 Aiden-adapted skills in `.agents/skills/`:
   - **Capture durable taste & design corrections:** [`.agents/skills/learn-taste/SKILL.md`](../../.agents/skills/learn-taste/SKILL.md) (routes session corrections into `DESIGN.md`, this plan, `.agents/skills/`, or `scripts/check-aiden-rules.mjs`)
   - **Adversarial stress-testing before merge:** [`.agents/skills/break-ui/SKILL.md`](../../.agents/skills/break-ui/SKILL.md) (long strings, `@container` squeeze, `18px` font, Monochrome Dark, `data-reduce-motion`, Tab focus traversal)
   - **Motion authoring, review, subtraction & frame budget:** [`.agents/skills/animate/SKILL.md`](../../.agents/skills/animate/SKILL.md), [`.agents/skills/review-animations/SKILL.md`](../../.agents/skills/review-animations/SKILL.md), [`.agents/skills/remove-animations/SKILL.md`](../../.agents/skills/remove-animations/SKILL.md), and [`.agents/skills/animation-performance/SKILL.md`](../../.agents/skills/animation-performance/SKILL.md)

---

## 3. Master Prioritized Backlog & Phased Unification Waves

### 3.1 Top P0 Blockers (Theme Breakage, Accessibility, Silent Token Failures)

| ID | Issue & Exact Citations | Impact | Exact Replacement | Wave |
|---|---|---|---|---|
| **P0-1** | `styles.css:867` `outline-offset: var(--keyboard-focus-offset, 2px) !important` overrides 8 CSS rules + 4 Bot files (`bot-routines.tsx:76`, `bot-workbench.tsx:234`, `bot-advanced.tsx:558`, `bot-sidebar.tsx:77`, `bot-bubbles.css:68`, `studio-canvas.css:17`) | Broken/clipped keyboard focus outlines | Use `--keyboard-focus-offset: -2px / 3px` on elements; remove `overflow-hidden` clipping | Wave 1 & 3A |
| **P0-2** | Double stacked `focus-visible:ring-*` over global `!important` outline (`assistant-live.tsx:28`, `settings-view.tsx:343`, `approval-mode-settings.tsx:159`, `context-settings.tsx:71`, `aiden-mcp-settings.tsx:179`, `hooks-settings.tsx:157`, `workspace-settings-dialog.tsx:275,782,793`, 10 sites in `design/*.tsx`, `images.css:177`) | Concentric double rings + pointer `::after` leak | Remove manual `focus-visible:ring-*` / `outline-none`; suppress button ring on card `::after` patterns | Wave 1–4 |
| **P0-3** | Zero keyboard focus indicator on native inputs (`design-tweaks-panel.tsx:574,608` range/color; `bot-interruptions-page.tsx:41,50` time) | Unreachable / invisible keyboard focus | Replace with `Slider` / `Input`; exempt non-text `range`/`color` from `input:focus-visible { outline: none }` | Wave 1, 3A, 4 |
| **P0-4** | `focus-visible:outline-accent` (`message-bubble.tsx:379`, `rich-link.tsx:185`) & `focus:border-transparent` on `<Input>` (`onboarding-flow.tsx:617`, `composer.tsx:3451`, `keyboard-shortcuts-dialog.tsx:116`, `shortcut-settings.tsx:351`) | Violates neutral `--focus-ring` & resting-border rules | Remove inline focus overrides; fix `ListSearchField` fill polarity | Wave 2 & 3A |
| **P0-5** | `AgentSlider` thumb `bg-white` (`agent-slider.tsx:302`) & `Switch` thumb `bg-white` (`ui.tsx:2506`) + `SplitView` `bg-black/10` (`ui.tsx:737`) | Thumb vanishes on Monochrome Dark `#FFFFFF` track | `bg-popover shadow-control` (or `bg-fill-accent-foreground`); `bg-scrim` on `SplitView` | Wave 2 |
| **P0-6** | `bg-secondary` ink painted as thumbnail background (`assistant-live.tsx:326`) & undefined `text-regular-strong` (`composer-slash-palette.tsx:211`) | Dark/white ink slab in Light/Dark; zero CSS emitted | `bg-control` surface; `text-strong` typography token | Wave 3A |
| **P0-7** | `ProfileShareCard` 16 hardcoded hexes (`profile-share-card.tsx:22–61`), `profile-view.tsx:267` `#138af2`, `terminal-drawer.tsx:102–126` hex fallbacks + tab borders (`:544`) | Ignores all 10 theme presets & custom fonts; decorative tab borders | Read live `getComputedStyle` tokens; define `--terminal-*` CSS fallbacks; borderless `bg-list-selection` tabs | Wave 1, 2, 3A |
| **P0-8** | Unscoped `.settings-card` / missing `.settings-responsive.settings-page` (`onboarding-flow.tsx`, `onboarding-bots-step.tsx`, `bot-workbench.tsx`, `bot-advanced.tsx`, `bot-peers.tsx`, `bot-routine-models.tsx`) | Unstyled transparent cards & broken 360px side-panel stacking | Wrap Bot Workbench/dialogs in `.settings-responsive.settings-page`; use `rounded-card bg-well` in Onboarding | Wave 2 & 3A |
| **P0-9** | Selected `CanvasNodeChrome` translucent `bg-list-selection` (`canvas-node-chrome.tsx:32`), `MiniMap` dark washout (`studio-canvas.css:2`), presentation `z-index: 75` covering `z-50` portals (`design-canvas.css:131`) | Transparent unreadable cards; broken dark minimap; unreachable `⌘K`/dialogs | Composite selection gradient over opaque `bg-popover`; add `--xy-minimap-*` tokens; use `z-45` on `main` | Wave 4 |
| **P0-10** | `images.css` consumes `@theme inline` `--color-*`/`--radius-*` absent on `:root`, plus translucent floating `<Callout>` over dot grid (`workflow-editor.tsx:217`) | Un-themed/un-updatable studio vars; illegible alert | Migrate `images.css` to `--surface-*`/`--text-*`/`--border-*`; wrap floating `<Callout>` in `bg-popover shadow-popover` | Wave 4 |
| **P0-11** | Full primitive bypasses & broken dialogs (`btw-card.tsx:87–178`, `bot-peers.tsx:122,179` `confirmHidden`, `peer-project-clone-dialog.tsx:112`, `tts-settings.tsx:496` `color="neutral"`, `web-search-settings.tsx:1954` `open:rotate-180`, `live-audio-settings.tsx:96`, `telegram-settings.tsx:442,472`) | Broken destructive UX, unstyled alerts, non-rotating chevrons | Migrate to `Button`, `AlertDialog confirmVariant="destructive"`, `Checkbox`, `Callout color="gray|red|warning"`, `SettingsDisclosure`, `Badge` | Wave 2–3B |
| **P0-12** | Motion feel & compositor regressions (`styles.css:1541,1765` `10ms`/`scale(0.9)` dialog; `styles.css:1645` `blur(1px)` streaming rows; `styles.css:3422` 60fps `.live-outline` gradient+blur; `styles.css:2591` transcript reflow; `styles.css:1494` colliding terminal height; `pill-app.tsx:162` 60fps `style.height`; 80 unguarded spins + read-path `Loader2`) | Sub-frame dialog snap, dropped frames on streaming/Live/dock, Reduce Motion leaks | `var(--motion-duration)` + `0.96` scale; compositor `transform`/`opacity`; `@starting-style` drawer; `AidenActivityMark` + `motion-safe:`; ratchet `literal-motion` `12→10` | Wave 1, 3A, 4, 5 |
| **P0-13** | Adversarial `break-ui` structural failures (`ui.tsx:236` `Badge` missing `shrink-0 whitespace-nowrap`; `ui.tsx:412` viewport `max-[540px]:` in 340px `bot-workbench.tsx:234`; `composer.tsx:3560` `w-34` clip at 18px; `model-scoreboard.tsx:27,62` `"1 requests"` + `w-[108px]` clip; `pill-app.tsx:597,683` 56px overflow; `design-side-panel.tsx:593-680` depth-6 squeeze; `library-grid.tsx:57` `O(N)` arrow reflow; 8 bare `<img>`s) | Clipped labels/buttons at 18px & narrow panes, broken pluralization, raw broken-image chrome | `@container` queries; `Badge` `shrink-0 whitespace-nowrap min-h-6`; fluid `min-w-*`/`min-h-*`; pill font clamp; depth-6 clamp; `tabular-nums` (6 counters); `onError` fallbacks | Wave 2–4 |

### 3.2 Phased Execution Waves

| Wave | Target Scope | Files Touched (Est.) | Verification Gate |
|---|---|---:|---|
| **Wave 1: Token & Global CSS Foundation** | `renderer/styles.css`, `renderer/shared/appearance.ts`, `renderer/shared/generative-ui-theme.ts`, `renderer/lib/generative-ui-theme-snapshot.ts` | 4 | `npm run type-check`, `npm run check:aiden-rules`, `appearance.test.ts` |
| **Wave 2: Shared Primitives & Core Dialogs** | `ui.tsx`, `ui-primitives.tsx`, `ui-info-hint.tsx`, `list-search-field.tsx`, `agent-slider.tsx`, `keyboard-shortcuts-dialog.tsx`, `workspace-settings-dialog.tsx`, `onboarding-flow.tsx`, `onboarding-bots-step.tsx`, `peer-project-clone-dialog.tsx`, `settings-view.tsx`, `profile-view.tsx` + new `RadioChoiceCard` / `FieldRowButton` / `ComposerStatusPill` | 12 | `npm run dev:sink`, `ui` & `settings-design` tests, keyboard focus sweep |
| **Wave 3A: Core Chat, Composer, Assistant, Bots & Sidebar** | Remaining drift files in `slice-1-core-a-l`, `slice-2-core-m-z`, `slice-4-bots-main` (`btw-card`, `assistant-live`, `composer*`, `browser-*`, `terminal-drawer`, `profile-share-card`, `bot-workbench`, `bot-routines`, `bot-advanced`, `bot-peers`, `remote-*`, etc.) | 130 | Unit/contract tests + E2E chat/composer/bots specs via `test:e2e:space` |
| **Wave 3B: Settings 17-Page Consolidation** | All drifted `renderer/components/settings/*.tsx` (52 files) onto unified `FieldSet`, `SettingsDisclosure`, `ListSearchField`, `RadioChoiceCard`, `size="small"` row controls, `@container settings-content`, `text-status-*` | 52 | `settings-design.test.tsx`, `provider-model-visibility.test.tsx`, E2E settings specs |
| **Wave 4: Studios, Secondary Windows & Main Templates** | `slice-5-design-studio`, `slice-6-images-studio`, `slice-7` + `main/` drifted files | 55 | `design`, `images`, `pill`, `quick-chat`, `bot-bubbles`, `generative-ui` tests & E2E |
| **Wave 5: Lint Ratchet, Sink & Doc Sync** | `scripts/check-aiden-rules.mjs`, `renderer/component-sink/component-sink.tsx`, `docs/chatgpt-desktop-ui-inspiration.md`, `docs/design-guide.md`, `docs/settings-design-system.md` | 1 (+ lint/docs) | `npm run check:aiden-rules`, `npm run lint`, `npm run type-check`, `npm run test:ci-policy` |

**Wave Totals:** Wave 1 (**4**) + Wave 2 (**12**) + Wave 3A (**130**) + Wave 3B (**52**) + Wave 4 (**55**) + Wave 5 (**1**) = **254** drifted UI files (+ **224** already Clean = **478** total).

---

## 4. Complete 478-File Audit & Unification Tracker

Every desktop UI file in the repository at audit time is listed below by slice. Design mode rows (Slice 5, `renderer/design/`) record findings only; see [Design mode exclusion](#design-mode-exclusion).

### Token Architect (Design Tokens & Runtime) (`token-architect` — 10 UI files: 6 Clean, 3 Minor, 1 Major)

*Detailed line-level citations in phase scratch report `token-architect.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/lib/appearance-runtime.ts` | Clean | — | Clean | Authoritative runtime token injector & data-* attribute manager |
| 2 | `renderer/lib/generative-ui-theme-snapshot.ts` | Minor Drift | Wave 1 | Color/Theme | Stale warm-gray #6b6b68 secondary fallback instead of #535862; #f6f7f9 canvas fallback |
| 3 | `renderer/lib/ghostty-terminal/appearance-fonts.ts` | Clean | — | Clean | Canvas glyph-width verifier ensuring true monospace fonts for Ghostty |
| 4 | `renderer/lib/ghostty-terminal/theme.ts` | Clean | — | Clean | Converts resolved --terminal-* tokens to Ghostty packed RGB + 256 palette |
| 5 | `renderer/lib/pill-appearance.ts` | Clean | — | Clean | Secondary window appearance sync bridge for pill & quick-chat |
| 6 | `renderer/lib/use-appearance-preference.ts` | Clean | — | Clean | Syncs appearance preferences cleanly via APPEARANCE_CHANGE_EVENT |
| 7 | `renderer/lib/use-theme.ts` | Clean | — | Clean | Hydrates cached appearance and reconciles monotonic theme intent |
| 8 | `renderer/shared/appearance.ts` | Minor Drift | Wave 1 | Color/Theme | Emits unused --theme-raised; 3-decimal alpha precision differs slightly from styles.css |
| 9 | `renderer/shared/generative-ui-theme.ts` | Minor Drift | Wave 1 | Color/Theme, Geometry/Squircle, Typography | GENERATIVE_UI_DEFAULT_THEME_VARS omits 10 of 46 variables (--surface-background, 4 --radius-*, fonts, motion) and omits --fill-danger* for guest kit |
| 10 | `renderer/styles.css` | Major Drift | Wave 1 | Focus/A11y, Color/Theme, Geometry/Squircle | Shadowed outline-offset !important (L867); 14 duplicate --bot-avatar-* in .dark; 6 unused @theme tokens; missing --terminal-*/--theme-*/--radius-xs,sm/--z-* fallbacks; .aiden-live-trigger/.gemini-live-hud dark-mode shadow parity |

### Slice 1: Core Components (A–L + aiden-ui + assistant + bots) (`slice-1-core-a-l` — 122 UI files: 65 Clean, 49 Minor, 8 Major)

*Detailed line-level citations in phase scratch report `audit-core-a-l.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/components/activity-feed.tsx` | Minor Drift | Wave 3A | Focus/A11y, Color/Theme, Typography | L48 `text-[0.9em]`; L252 `focus-visible:outline-none`; L29 `text-red` alias |
| 2 | `renderer/components/agent-model-popover.tsx` | Clean | — | Clean | Uses `Popover`, `Button`, `Text`, semantic tokens |
| 3 | `renderer/components/agent-notice-card.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading | L42 `rounded-xl` (vs `rounded-card`); L85 hardcoded `duration-200` |
| 4 | `renderer/components/agent-slider.tsx` | Major Drift | Wave 2 | Color/Theme, Geometry/Squircle | **P0** L302 `bg-white` thumb invisible on `#FFFFFF` `--fill-accent` in Monochrome Dark; L240/296 `rounded-full` |
| 5 | `renderer/components/aiden-activity-mark.tsx` | Clean | — | Clean | Semantic `currentColor`, honors Reduce Motion |
| 6 | `renderer/components/aiden-icon.tsx` | Clean | — | Clean | Vector mark using `currentColor` |
| 7 | `renderer/components/aiden-ui/aiden-ui-block.tsx` | Minor Drift | Wave 3A | Primitive/Behavior | L266 nested `<TooltipProvider>` violating single-root-provider rule |
| 8 | `renderer/components/aiden-ui/chart.tsx` | Clean | — | Clean | Reads live `--chart-1..8`, `--text-secondary`, `--border-separator`, `--surface-popover` (`#1e88c7`/`#fff` are stylesheet-absent fallbacks) |
| 9 | `renderer/components/aiden-ui/components.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Primitive/Behavior | L411 timeline dot uses `rounded-full bg-accent` (vs `rounded-pill bg-fill-accent`); all other 40+ catalog components cleanly delegate to shared primitives |
| 10 | `renderer/components/app-controls-panel.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Settings/Layout | L219 `rounded-2xl bg-control` card container (vs `rounded-card bg-well`) |
| 11 | `renderer/components/approval-card-parts.tsx` | Clean | — | Clean | Shared `AskCard`/`ApprovalActions`; L114 seam divider is intentional |
| 12 | `renderer/components/approval-code-well.tsx` | Clean | — | Clean | `rounded-control bg-well`, semantic tokens |
| 13 | `renderer/components/artifacts-panel.tsx` | Minor Drift | Wave 3A | Motion/Loading | L904 `RefreshCw animate-spin` lacks `motion-reduce:animate-none`; local `SkeletonRows` (L685) |
| 14 | `renderer/components/ask-user-question-composer.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | L195/213/336/363/373 `.ask-user-question-*` CSS overrides `Button` geometry + `150ms ease-out`; L213 missing `iconOnly`; L300 raw `<textarea>` + `rounded-2xl`; L416 `.ask-user-question-key` duplicates `<Kbd>`; L301 missing `aria-hidden` |
| 15 | `renderer/components/ask-user-question-expiry-notice.tsx` | Clean | — | Clean | Uses `Callout`, `Text`, semantic tokens |
| 16 | `renderer/components/ask-user-question-recap.tsx` | Minor Drift | Wave 3A | Focus/A11y, Settings/Layout | L47 `.ask-user-question-recap-card` (`styles.css:778`) adds decorative `inset 0 0 0 1px var(--border-separator)` card outline |
| 17 | `renderer/components/assistant/aiden-live-mark.tsx` | Clean | — | Clean | Delegates to `AidenActivityMark` |
| 18 | `renderer/components/assistant/assistant-dock.tsx` | Minor Drift | Wave 3A | Motion/Loading, Primitive/Behavior | L328 hardcoded `duration-300 ease-out`; L338 raw `<button className="aiden-live-trigger">` (`styles.css:2738` literal bezier + `13px`) |
| 19 | `renderer/components/assistant/assistant-live.tsx` | Major Drift | Wave 3A | Focus/A11y, Color/Theme, Typography | **P0** L326 `bg-secondary` (text-ink token painted as background!); **P0** L28-29 `ASSISTANT_LIVE_FOCUS_CLASS` double focus ring (8 sites); 11 raw `text-sm`/`text-xs`; L156/217/246/430 custom errors vs `<Callout>`; L266 literal `"i"` vs `<Info>`; L324 `duration-150`; `.gemini-live-*` raw radii/shadow/color-mix/1px inset border |
| 20 | `renderer/components/assistant/live-app-control-layer.tsx` | Clean | — | Clean | Documented `.live-outline` glow exception |
| 21 | `renderer/components/assistant/live-ribbon-wave.tsx` | Clean | — | Clean | Reads live `--live-spectrum-1..5`, `--accent`, `--live-glass-ink`; honors `prefersReducedMotion()` |
| 22 | `renderer/components/assistant/live-ribbon.tsx` | Clean | — | Clean | Uses `Button`, `DropdownMenu*`, and documented `.live-ribbon-*` dark-glass tokens |
| 23 | `renderer/components/attach-workspace-dialog.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Primitive/Behavior | L240 raw `<button>` list rows (inherits 16px global button radius; `disabled:opacity-50` vs `45`) |
| 24 | `renderer/components/bot-avatar.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | L282 arbitrary `rounded-[2rem]`; L299 `rounded-full` (sprite palette is documented exception) |
| 25 | `renderer/components/bot-needs-you-badge.tsx` | Clean | — | Clean | Uses `Badge` & semantic tokens |
| 26 | `renderer/components/bot-unread-dot.tsx` | Clean | — | Clean | Uses semantic fill token |
| 27 | `renderer/components/bots/access-request-card.tsx` | Clean | — | Clean | Uses `AskCard`, `ApprovalActions`, `BotAvatar` |
| 28 | `renderer/components/bots/bot-issue-card.tsx` | Clean | — | Clean | Uses `BotNoticeCard`, `Button` |
| 29 | `renderer/components/bots/bot-notice-card.tsx` | Clean | — | Clean | Exemplary shared notice card: soft status icon fill, zero decorative borders, `rounded-card`, `LiveGuard` |
| 30 | `renderer/components/bots/connect-card.tsx` | Minor Drift | Wave 3A | Color/Theme, Typography | L31 `text-strong` (a font-size token, `--text-strong`) used on icon wrapper where color token `text-primary` was intended |
| 31 | `renderer/components/bots/handoff-card.tsx` | Clean | — | Clean | Uses `BotNoticeCard`, `Button`, `BotAvatar` |
| 32 | `renderer/components/bots/lesson-cards.tsx` | Clean | — | Clean | Uses `SuggestionCard`, `ReceiptLine` |
| 33 | `renderer/components/bots/needs-you-slot.tsx` | Clean | — | Clean | Uses `Button iconOnly`, `Text` |
| 34 | `renderer/components/bots/plan-card.tsx` | Clean | — | Clean | Uses `AskCard`, `BotNoticeCard`, `Button`, `Text`, `text-strong` |
| 35 | `renderer/components/bots/receipt-line.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 36 | `renderer/components/bots/routine-proposal-card.tsx` | Clean | — | Clean | Uses `SuggestionCard`, `BotNoticeCard`, `ReceiptLine`, `Button` |
| 37 | `renderer/components/bots/routines-skipped-card.tsx` | Clean | — | Clean | Uses `ReceiptLine` |
| 38 | `renderer/components/bots/settings-change-cards.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | L174 raw `rounded-sm` on diff highlight lines (vs `rounded-menu`) |
| 39 | `renderer/components/bots/skill-proposal-card.tsx` | Clean | — | Clean | Uses `SuggestionCard`, `ReceiptLine`, `rounded-control bg-control`, `text-status-green`/`text-status-red` |
| 40 | `renderer/components/bots/suggestion-card.tsx` | Clean | — | Clean | Uses `BotNoticeCard`, `ReceiptLine`, `Button` |
| 41 | `renderer/components/bots/wake-up-chip.tsx` | Clean | — | Clean | Uses `ReceiptLine` |
| 42 | `renderer/components/browser-annotation-editor.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Primitive/Behavior | L131 raw `<select className="browser-select">` (`radius: 7px; h: 29px`) bypassing `Select` |
| 43 | `renderer/components/browser-annotation-styles.tsx` | Minor Drift | Wave 3A | Primitive/Behavior | L23/25/27 raw `<select className="browser-select">`; L30 raw `<input type="range">` bypassing `Slider` |
| 44 | `renderer/components/browser-floating-frame.tsx` | Clean | — | Clean | Uses `Button`, semantic tokens |
| 45 | `renderer/components/browser-menu-button.tsx` | Clean | — | Clean | Uses `Button`, `DropdownMenu*`, semantic tokens |
| 46 | `renderer/components/browser-panel.tsx` | Major Drift | Wave 3A | Motion/Loading, Primitive/Behavior | L457 nested `<TooltipProvider>`; L426-435 raw `.browser-tab-*` buttons (`8px`/`6px` radii); L604/608/609 raw `<select>` & `<input type="number">`; L432/533 `Loader2 animate-spin` without `motion-reduce:animate-none` + spinner on initial read |
| 47 | `renderer/components/browser-recording-card.tsx` | Minor Drift | Wave 3A | Color/Theme | L92 hardcoded `bg-black` + `max-h-[360px]` on `<video>` |
| 48 | `renderer/components/browser-settings.tsx` | Major Drift | Wave 3A | Color/Theme, Primitive/Behavior | 9 raw `<select className="browser-select">` (L42–117); 2 raw `<input type="checkbox">` (L88/95); L38 raw `text-red` alert instead of `<Callout color="red">` |
| 49 | `renderer/components/btw-card.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Settings/Layout, Primitive/Behavior | **P0** 4 raw `rounded-full` `<button>`s (L103/113/122/170); L91/146 `border-field/60` dividers (vs `border-separator`); L98 raw badge `<span>`; L135/147 `rounded-2xl`; L148 raw `<textarea>`; L170 `disabled:opacity-40` |
| 50 | `renderer/components/busy-send-button.tsx` | Minor Drift | Wave 3A | Motion/Loading | L77 hardcoded `duration-150` without `ease-standard` or `duration-(--motion-duration)` |
| 51 | `renderer/components/chat-approval-card.tsx` | Clean | — | Clean | Uses `AskCard`, `ApprovalActions`, semantic tokens |
| 52 | `renderer/components/chat-context-panel.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Primitive/Behavior | L67-74 local `Chip` & L119-127 cache badge duplicate `<Badge>`; L143/160 `rounded-full` |
| 53 | `renderer/components/chat-find-bar.tsx` | Minor Drift | Wave 3A | Focus/A11y, Primitive/Behavior | L116 bare `target.focus()` instead of `returnFocus` |
| 54 | `renderer/components/chat-pull-requests.tsx` | Minor Drift | Wave 3A | Focus/A11y, Motion/Loading, Primitive/Behavior | L190/195/208/577 ad-hoc badges; L346/852 raw `<button>` (L854 `focus-visible:outline-none`); L261/304/541 `animate-spin` missing `motion-reduce:animate-none`; L541/1031 read spinners; L524/817 ad-hoc red boxes |
| 55 | `renderer/components/chat-row-context.tsx` | Clean | — | Clean | Context provider, no styling drift |
| 56 | `renderer/components/chat-row-status.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Primitive/Behavior | L34/44/67 raw `rounded-full` pills duplicating `<Badge>`; L57 arbitrary `animate-[spin_1.5s_linear_infinite]` |
| 57 | `renderer/components/chat-sidebar.tsx` | Minor Drift | Wave 3A | Motion/Loading, Primitive/Behavior | L411/424/1777 `Loader2 animate-spin` missing `motion-reduce:animate-none`; L2569 inline Beta pill duplicating `<Badge>`; L2256/2534 loading copy in `EmptyState` |
| 58 | `renderer/components/chat-task-chips.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 59 | `renderer/components/chat-top-bar.tsx` | Clean | — | Clean | Uses `Button variant="bar"`, `Text`, semantic tokens |
| 60 | `renderer/components/classifier-approval.tsx` | Clean | — | Clean | Uses `AskCard`, `ApprovalCodeWell`, semantic tokens |
| 61 | `renderer/components/code-block.tsx` | Minor Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | L69 `rounded-lg` (vs `rounded-card`); L76 raw `<button>` using `inlineActionButtonClassName` (`duration-150 ease-out`, `focus-visible:outline-none`) (L109 `bg-[#fff]` SVG paper is documented exception) |
| 62 | `renderer/components/command-palette.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | L139/732 raw `<kbd className="... rounded-md">` duplicating `<Kbd>`; L714 `rounded-md`; L718 raw `rounded-full` Back `<button>`; L838/886/964/1053/1141/1157 `RefreshCw animate-spin` missing `motion-reduce:animate-none` |
| 63 | `renderer/components/composer-context-bar.tsx` | Clean | — | Clean | Semantic surface tokens, zero drift |
| 64 | `renderer/components/composer-history-popover.tsx` | Minor Drift | Wave 3A | Motion/Loading | L150/157 hardcoded `duration-100`; L125 duplicated composer popover tray shell |
| 65 | `renderer/components/composer-live-button.tsx` | Clean | — | Clean | Uses `Button`, `AidenActivityMark`, semantic tokens |
| 66 | `renderer/components/composer-mention-picker.tsx` | Minor Drift | Wave 3A | Motion/Loading, Primitive/Behavior | L95 hardcoded `duration-100`; L146 raw `<button>` dismiss control |
| 67 | `renderer/components/composer-slash-palette.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Motion/Loading | **P0** L211 undefined token `text-regular-strong` (emits 0 CSS!); L196/204 `duration-100`; L208 `size-[18px]`; L282 `rounded-lg` |
| 68 | `renderer/components/composer.tsx` | Major Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | L3539 `rounded-full` on `<Button iconOnly>`; L3581-3715 hand-rolled approval radiogroup popover (`rounded-dialog shadow-control-hover`, `duration-100 ease-out`, `focus-visible:outline-none`); L3091/3202 `rounded-t-xl duration-200 ease-out`; L3236/3264/3325 raw remove `<button>`s; L3250/3549/3748/3750 missing `motion-reduce:animate-none`; L3451 `focus:border-transparent` on `Textarea` |
| 69 | `renderer/components/computer-use-access-approval.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading | L109/330 `rounded-full` (vs `rounded-pill`); L117/148/160 `animate-spin` missing `motion-reduce:animate-none` |
| 70 | `renderer/components/context-breakdown.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Typography, Motion/Loading | L74/98/107/109/130/185/187 `rounded-full` (L185 re-implements `<Progress>`); L206-212 raw `<button>` with `duration-150 ease-out`; L271 arbitrary `text-[calc(var(--ui-font-size)*3)]` |
| 71 | `renderer/components/context-meter.tsx` | Clean | — | Clean | Semantic tokens, clean SVG |
| 72 | `renderer/components/context-tiles.tsx` | Clean | — | Clean | Semantic tokens |
| 73 | `renderer/components/copy-button.tsx` | Minor Drift | Wave 3A | Focus/A11y, Color/Theme, Motion/Loading | L14-17 `inlineActionButtonClassName` (`duration-150 ease-out`, `focus-visible:outline-none`, raw `<button>`); L114/116 `text-green`/`text-red` aliases |
| 74 | `renderer/components/design-mode-banner.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 75 | `renderer/components/device-android-fold-controls.tsx` | Clean | — | Clean | Uses `Button`, semantic tokens |
| 76 | `renderer/components/device-ax-overlay.tsx` | Clean | — | Clean | Semantic tokens |
| 77 | `renderer/components/device-clipboard-controls.tsx` | Clean | — | Clean | Uses `Button`, semantic tokens |
| 78 | `renderer/components/device-duo-controls.tsx` | Clean | — | Clean | Uses `Button`, semantic tokens |
| 79 | `renderer/components/device-duo-viewport.tsx` | Clean | — | Clean | Uses `device-*` tokens |
| 80 | `renderer/components/device-erase-control.tsx` | Clean | — | Clean | Uses `Button`, `AlertDialog`, semantic tokens |
| 81 | `renderer/components/device-event-log-panel.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 82 | `renderer/components/device-feature-sections.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 83 | `renderer/components/device-floating-placeholder.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 84 | `renderer/components/device-host-diagnostics.tsx` | Clean | — | Clean | Uses `Button`, `Text`, semantic tokens |
| 85 | `renderer/components/device-mini-player.tsx` | Minor Drift | Wave 3A | Focus/A11y, Primitive/Behavior | L160 arbitrary `z-[48]` z-index layering |
| 86 | `renderer/components/device-multitouch-layer.tsx` | Clean | — | Clean | Semantic tokens |
| 87 | `renderer/components/device-phone-viewport.tsx` | Clean | — | Clean | Semantic tokens |
| 88 | `renderer/components/device-record-control.tsx` | Clean | — | Clean | Uses `Button`, semantic tokens |
| 89 | `renderer/components/device-screenshot-control.tsx` | Clean | — | Clean | Uses `Button`, semantic tokens |
| 90 | `renderer/components/device-tools-panel.tsx` | Minor Drift | Wave 3A | Primitive/Behavior | L293-318 local `Segmented` (`div role="group"` + `Button`s inside `.device-tools-segmented`) duplicates shared Radix `Segmented` from `ui-primitives.tsx` |
| 91 | `renderer/components/device-viewer.tsx` | Minor Drift | Wave 3A | Focus/A11y, Primitive/Behavior | L462 bare `toolsTriggerRef.current?.focus()` instead of `returnFocus` |
| 92 | `renderer/components/device-workspace-tabs.tsx` | Clean | — | Clean | Uses `ContextMenu*`, `Input`, semantic tokens |
| 93 | `renderer/components/devices-panel.tsx` | Minor Drift | Wave 3A | Color/Theme, Primitive/Behavior | L414/440 `text-red` alias; L353 icon-only refresh `Button` omits `iconOnly`; L73 local `Empty` bypasses `<EmptyState>` |
| 94 | `renderer/components/disclosure-collapse-boundary.tsx` | Clean | — | Clean | Headless layout lifecycle component |
| 95 | `renderer/components/draft-work-in.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle | L134/137 `bg-accent` / `bg-accent-foreground` instead of `bg-fill-accent` / `bg-fill-accent-foreground`; L132/137 `rounded-full` |
| 96 | `renderer/components/draft-worktree-send-view.tsx` | Clean | — | Clean | Exemplary: `rounded-card bg-status-red-surface`, `text-status-red`, `Button`, `AidenActivityMark`, `pauseWhenUnseen` |
| 97 | `renderer/components/environment-overview.tsx` | Minor Drift | Wave 3A | Focus/A11y, Motion/Loading | L44 `ROW` uses `duration-150 ease-out` & `focus-visible:outline-none`; L176/439 `animate-pulse` lacks `motion-reduce:animate-none` |
| 98 | `renderer/components/environment-panel.tsx` | Minor Drift | Wave 3A | Motion/Loading | L2482 & L2784 hardcoded `duration-300 ease-out` (while L2415 uses `duration-(--motion-large-duration)`) |
| 99 | `renderer/components/event-presence.tsx` | Clean | — | Clean | Uses `.agent-event-presence` token class |
| 100 | `renderer/components/files-panel.tsx` | Minor Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | L644 `text-red`; L678 `rounded-lg duration-150 focus-visible:outline-none`; L635 `animate-spin` & L139-153 `animate-pulse` lack `motion-reduce:animate-none`; L615-625 duplicates `ListSearchField`; L792 ad-hoc red banner |
| 101 | `renderer/components/follow-through-chips.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | L115/129/261/339 `rounded-lg`; L133/135 `rounded-full bg-accent`; L172 hardcoded `duration-200` |
| 102 | `renderer/components/fork-message-button.tsx` | Minor Drift | Wave 3A | Focus/A11y, Motion/Loading, Primitive/Behavior | L47-62 raw `<button>` duplicating `copy-button.tsx` (`duration-150 ease-out`, `focus-visible:outline-none`, `opacity-50` vs `45`) |
| 103 | `renderer/components/fork-summary-card.tsx` | Minor Drift | Wave 3A | Motion/Loading | L44 arbitrary `animate-[spin_1.5s_linear_infinite]`; L101 hardcoded `duration-150 ease-out` |
| 104 | `renderer/components/form-fill-approval.tsx` | Minor Drift | Wave 3A | Color/Theme, Primitive/Behavior | L55-61 raw `<input type="checkbox" className="accent-accent">` bypassing shared `<Checkbox>` |
| 105 | `renderer/components/git-branch-picker.tsx` | Minor Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Motion/Loading | L308 raw trigger `duration-150 ease-out focus-visible:outline-none`; L313/427 `animate-spin` lacks `motion-reduce:animate-none`; L348 raw `rounded-full` badge; L480 raw `<button>` with `focus-visible:outline-none` |
| 106 | `renderer/components/git-commit-dialog.tsx` | Minor Drift | Wave 3A | Motion/Loading, Primitive/Behavior | L212 hardcoded `duration-150`; L235/258 `RefreshCw animate-spin` lacks `motion-reduce:animate-none`; L234/239/244 ad-hoc callouts |
| 107 | `renderer/components/git-push-dialog.tsx` | Minor Drift | Wave 3A | Focus/A11y, Motion/Loading, Primitive/Behavior | L359/570 `RefreshCw animate-spin` lacks `motion-reduce:animate-none`; L371 raw `<button>` with `focus-visible:outline-none`; L400 raw badge; L344/528/539/550 ad-hoc callouts |
| 108 | `renderer/components/goal-bar.tsx` | Clean | — | Clean | Exemplary: soft status fills, shared squircle `Button`, `rounded-card bg-well`, zero decorative borders |
| 109 | `renderer/components/grabbed-element-chip.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Primitive/Behavior | L432 arbitrary `rounded-[4px]` on thumbnail; L361 duplicated dismiss `<button>` |
| 110 | `renderer/components/guided-provider-chooser.tsx` | Minor Drift | Wave 3A | Settings/Layout, Primitive/Behavior | L142-147 native `<details className="settings-card">` bypassing `<SettingsDisclosure>` / `<Disclosure>` |
| 111 | `renderer/components/history-nav.tsx` | Clean | — | Clean | Uses `Button iconOnly size="small" variant="bar"`, `aria-disabled:opacity-45` |
| 112 | `renderer/components/hook-proposal-approval.tsx` | Clean | — | Clean | Uses `rounded-control bg-well`, `bg-status-warning-surface`, `ApprovalCodeWell`, `HookScriptCoverage` |
| 113 | `renderer/components/hook-script-coverage.tsx` | Clean | — | Clean | Uses `Callout color="warning"`, `rounded-control bg-well`, `Text` |
| 114 | `renderer/components/html-artifact-frame.tsx` | Clean | — | Clean | Uses `.aiden-inline-visual*`, `rounded-dialog bg-popover shadow-modal`, `Button`, `Callout`, `AidenActivityMark` |
| 115 | `renderer/components/image-generation-placeholder.tsx` | Clean | — | Clean | Documented `.image-scan*` exception; honors `useReduceMotion` & `observeOffscreen` |
| 116 | `renderer/components/image-model-logo.tsx` | Clean | — | Clean | Delegates to `ThemedMark` & `MarkInitial` |
| 117 | `renderer/components/keyboard-regions.tsx` | Clean | — | Clean | Headless keyboard navigation handler |
| 118 | `renderer/components/keyboard-shortcuts-dialog.tsx` | Minor Drift | Wave 2 | Focus/A11y | L108-118 search wrapper uses `border border-field bg-background focus-within:bg-input` (inverted fill polarity + resting border) & L116 fights `Input` styles; duplicates `ListSearchField` |
| 119 | `renderer/components/link-open-dialog.tsx` | Minor Drift | Wave 3A | Color/Theme, Primitive/Behavior | L69-75 raw `<input type="checkbox" className="accent-accent">` bypassing shared `<Checkbox>` |
| 120 | `renderer/components/list-search-field.tsx` | Minor Drift | Wave 2 | Focus/A11y | L17-26 shared search wrapper uses `border border-field bg-background focus-within:bg-input` + raw `<input>` instead of borderless filled `bg-input focus-within:bg-control` |
| 121 | `renderer/components/live-guard.tsx` | Clean | — | Clean | Headless attribute/context guard |
| 122 | `renderer/components/local-provider-dialog.tsx` | Minor Drift | Wave 3A | Color/Theme, Settings/Layout, Primitive/Behavior | L87-94 native `<details className="settings-card">` bypassing `<SettingsDisclosure>`; L83 `color="red"` alert text |

### Slice 2: Core Components (M–Z + sidebar + spending + usage + onboarding-art) (`slice-2-core-m-z` — 101 UI files: 48 Clean, 39 Minor, 14 Major)

*Detailed line-level citations in phase scratch report `audit-core-m-z.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/components/markdown.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Typography | `rounded-lg` on code copy/block chrome (`:181`); prose `calc(var(--ui-font-size)+1px)` (`:52`) is deliberate. |
| 2 | `renderer/components/match-text.tsx` | Clean | — | Clean | Pure semantic highlight span. |
| 3 | `renderer/components/memory-card-icon.tsx` | Clean | — | Clean | Compliant SD-card icon (no brain icons). |
| 4 | `renderer/components/message-actions.tsx` | Clean | — | Clean | Uses shared `Button` / `Tooltip` / semantic tokens. |
| 5 | `renderer/components/message-attachments.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | Raw Tailwind radii `rounded-lg` / `rounded-xl` / `rounded-full` (`:42, 373, 386`). |
| 6 | `renderer/components/message-bubble.tsx` | Major Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | P0 `focus-visible:outline-accent` (`:379`); P2 `rounded-lg`/`rounded-2xl` (`:102, 297`) & `duration-150 ease-out` (`:328`). |
| 7 | `renderer/components/message-list.tsx` | Clean | — | Clean | Uses `<Callout color="red">` (which remaps `.text-red` to `text-status-red` at `ui.tsx:260`) and shared primitives. |
| 8 | `renderer/components/model-list-panel.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading | P2 `rounded-xl` (`:156`) and `duration-150` (`:156`). |
| 9 | `renderer/components/model-picker.tsx` | Clean | — | Clean | Uses shared primitives and semantic tokens. |
| 10 | `renderer/components/new-chat-headline.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P2 `rounded-full` (`:33`). |
| 11 | `renderer/components/onboarding-art/apps-using-aiden-art.tsx` | Clean | — | Clean | Uses `art-kit`, theme tokens, `oa-anim-pop`, structural inline layout only. |
| 12 | `renderer/components/onboarding-art/art-kit.tsx` | Clean | — | Clean | Shared vignette primitives; CSS-tokenized. |
| 13 | `renderer/components/onboarding-art/bot-open-work-art.tsx` | Clean | — | Clean | Uses `art-kit` and theme tokens; no raster images. |
| 14 | `renderer/components/onboarding-art/bot-peers-art.tsx` | Clean | — | Clean | Uses `art-kit` and theme tokens; no raster images. |
| 15 | `renderer/components/onboarding-art/bot-routine-models-art.tsx` | Clean | — | Clean | Uses `art-kit` and theme tokens; no raster images. |
| 16 | `renderer/components/onboarding-art/bot-watches-art.tsx` | Clean | — | Clean | Uses `art-kit` and theme tokens; no raster images. |
| 17 | `renderer/components/onboarding-art/chats-that-run-chats-art.tsx` | Clean | — | Clean | Uses `art-kit`, theme tokens, `oa-anim-pop`. |
| 18 | `renderer/components/onboarding-art/control-art.css` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle | P1 light-mode dark-glass `--support-red` contrast (`:82–83`); P2 `border-radius: 999px` (`:444`); swatch dot halo `rgb(255 255 255 / 0.55)` (`:411`). |
| 19 | `renderer/components/onboarding-art/control-art.tsx` | Clean | — | Clean | Uses theme tokens, `THEME_PRESETS`, `AidenActivityMark`, `ProviderIcon`, `oa-anim-*`. |
| 20 | `renderer/components/onboarding-art/create-art.css` | Clean | — | Clean | All colors via theme tokens + `--oa-tint` (`rgb(0 0 0 / 0.2)` pointer drop-shadow at `:126` is minor). |
| 21 | `renderer/components/onboarding-art/create-art.tsx` | Clean | — | Clean | Uses `art-kit`, `--syntax-*`, `AidenActivityMark`, `oa-anim-*`. (`#554` etc. are PR numbers, not hex colors.) |
| 22 | `renderer/components/onboarding-art/extend-art.css` | Minor Drift | Wave 3A | Color/Theme, Primitive/Behavior | P2 hardcoded `#fff` on `.oa-slider-thumb` (`:27`) instead of `var(--surface-popover)`. |
| 23 | `renderer/components/onboarding-art/extend-art.tsx` | Clean | — | Clean | Pure SVG `<Landscape />` + `ProviderIcon` + `McpPresetIcon`; no raster `<img>` (`trail.png` is label text). |
| 24 | `renderer/components/onboarding-art/feature-art.tsx` | Clean | — | Clean | Maps each tile to 1 `--bot-avatar-*` tint via `--oa-tint`. |
| 25 | `renderer/components/onboarding-art/onboarding-art.css` | Minor Drift | Wave 3A | Color/Theme | P2 hardcoded `#fff` + `rgb(0 0 0 / 0.25)` on `.oa-toggle::after` (`:156–157`). Traffic light dots (`:104–106`) & alpha masks (`:51, 56`) are deliberate exceptions. |
| 26 | `renderer/components/onboarding-art/quick-chat-art.tsx` | Clean | — | Clean | Uses `art-kit`, theme tokens, `oa-anim-type`/`oa-anim-press`. |
| 27 | `renderer/components/onboarding-bots-step.tsx` | Major Drift | Wave 2 | Settings/Layout | P0 unscoped `settings-card` (`:75`) renders unstyled outside `.settings-page`. |
| 28 | `renderer/components/onboarding-feature-gallery.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading | P2 `duration-150` / `duration-300 ease-out` (`:474, 478, 490`); `<Text variant="small" className="text-mini">` (`:459`). |
| 29 | `renderer/components/onboarding-flow.tsx` | Major Drift | Wave 2 | Focus/A11y, Color/Theme, Geometry/Squircle | P0 unscoped `settings-card` (`:656, 676, 719, 725`); P0 forbidden `focus:border-transparent` + `h-10` on `<Input>` (`:617`); P1 `LoaderCircle animate-spin` (`:589`), raw `<details>` with `cursor-pointer`, raw alert `div` (`:572`); P2 `heading1`+`text-heading2` (`:512, 604, 645, 708`), `z-60`, `rounded-full` (`:527`). |
| 30 | `renderer/components/open-in-editor-picker.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P2 arbitrary `rounded-[4px]` / `rounded-[3px]` (`:198, 202, 228`). |
| 31 | `renderer/components/provider-icon.tsx` | Clean | — | Clean | Canonical provider/model mark primitive. |
| 32 | `renderer/components/provider-key-dialog.tsx` | Clean | — | Clean | Uses shared `Dialog`, `Input`, `Button`, `Callout`. |
| 33 | `renderer/components/queued-messages.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P2 `rounded-lg` / `rounded-xl` (`:45, 114`). |
| 34 | `renderer/components/quick-view-section.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Primitive/Behavior | P1 hand-rolled native `<button>` for `headerAction` (`:200–209`) duplicating `Button variant="transparent" size="small" iconOnly`. |
| 35 | `renderer/components/read-aloud-button.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 3 hand-rolled `<button className="squircle-control">` (`:78, 98, 117`), `Loader2 animate-spin` (`:44–46`), `role="alert"` in `text-secondary` (`:133`); P2 `duration-150 ease-out` (`:90, 109`). |
| 36 | `renderer/components/reasoning-block.tsx` | Minor Drift | Wave 3A | Motion/Loading | P2 `duration-150` (`:83, 89, 103`). |
| 37 | `renderer/components/reasoning-visibility-control.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 native `<button role="switch" className="rounded-pill">` (`:16–33`) bypasses squircle control rule via `role="switch"`; P2 `duration-150 ease-out` (`:25`). |
| 38 | `renderer/components/remote-bots-section.tsx` | Minor Drift | Wave 3A | Motion/Loading | P1 `Loader2 animate-spin` (`:168`). |
| 39 | `renderer/components/remote-connection-popover.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | P1 `<Text color="secondary" className="mt-2 text-red">` (`:168`), raw `<details>` (`:187`); P2 `rounded-lg`/`rounded-full` (`:50, 66, 148, 165, 188`), `duration-150` (`:192`). |
| 40 | `renderer/components/remote-new-chat-pickers.tsx` | Minor Drift | Wave 3A | Motion/Loading | P1 `Loader2 animate-spin` (`:275`). |
| 41 | `renderer/components/remote-pairing-request-sheet.tsx` | Clean | — | Clean | Uses shared sheet/dialog/button primitives and semantic tokens. |
| 42 | `renderer/components/review-panel.tsx` | Major Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | P1 diff fills `bg-support-green/[0.09]` / `bg-support-red/[0.09]` (`:233, 244–245`), truncated banner `bg-popover text-support-warning` (`:649`), mixed `text-red`/`text-support-red` (`:488, 658, 673`), hand-rolled `tablist` (`:734–766`) & alert boxes (`:403, 516, 649, 697`); P2 `rounded-lg`/`rounded-full` (`:202, 347, 505, 682`), `duration-150` (`:341`), `RefreshCw animate-spin` (`:480, 635`). |
| 43 | `renderer/components/rich-link.tsx` | Major Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | P0 `focus-visible:outline-accent` (`:185`); P2 `rounded-[2px]` (`:185`). |
| 44 | `renderer/components/scheduled-task-approval.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P1 `<Fact icon={Cpu} label="Model">` (`:196`) instead of `ProviderIcon`; P2 `rounded-full` (`:67`). |
| 45 | `renderer/components/scheduled-task-editor.tsx` | Minor Drift | Wave 3A | Motion/Loading, Primitive/Behavior | P1 local segmented control (`:769–786`), raw `<details>` (`:1057`), raw error banner (`:128`); P2 `duration-150` (`:1059`). |
| 46 | `renderer/components/scheduled-task-link-panel.tsx` | Clean | — | Clean | Uses shared primitives and semantic tokens. |
| 47 | `renderer/components/scheduled-tasks-view.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 hand-rolled search field (`:571–600`) instead of `ListSearchField`, separate split buttons (`:466–475`) instead of `.squircle-action-group`; P2 `duration-150` (`:648, 762`), `rounded-full` (`:616, 653`). |
| 48 | `renderer/components/sidebar-organize-menu.tsx` | Minor Drift | Wave 3A | Primitive/Behavior | P1 hand-rolled micro-badge pill (`:88`) (primitive gap: `Badge` lacks compact size). |
| 49 | `renderer/components/sidebar-primary-nav.tsx` | Clean | — | Clean | Uses shared sidebar row & button primitives. |
| 50 | `renderer/components/sidebar-remote.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 `Loader2 animate-spin` (`:201`), hand-rolled `rounded-button [corner-shape:squircle]` (`:49`), hand-rolled micro-badges (`:106, 118`). |
| 51 | `renderer/components/sidebar/chat-row.tsx` | Minor Drift | Wave 3A | Typography, Motion/Loading, Primitive/Behavior | P1 `Loader2 animate-[spin_1.5s_linear_infinite]` (`:314`), hand-rolled `<kbd>` (`:248, 441`) & micro-badges (`:251, 340, 444`); P2 off-ladder `text-[calc(var(--ui-font-size)-1px)]` (`:454`). |
| 52 | `renderer/components/sidebar/inbox-triage-menu.tsx` | Clean | — | Clean | Uses shared menu primitives and semantic tokens. |
| 53 | `renderer/components/sidebar/inbox-view.tsx` | Minor Drift | Wave 3A | Primitive/Behavior | P2 DOM-sniffing `[role="menu"], [role="dialog"]` (`:97, 117`) instead of `hasOpenLayer()`. (`cubic-bezier` at `:592` has explicit `check-aiden-rules: allow`.) |
| 54 | `renderer/components/sidebar/remote-chat-row-menu.tsx` | Clean | — | Clean | Uses shared menu primitives. |
| 55 | `renderer/components/sidebar/row-group.tsx` | Clean | — | Clean | Semantic spacing/layout wrapper. |
| 56 | `renderer/components/sidebar/section-header.tsx` | Clean | — | Clean | Semantic typography and controls. |
| 57 | `renderer/components/sidebar/selection-bar.tsx` | Clean | — | Clean | Uses shared buttons, tokens, and motion classes. |
| 58 | `renderer/components/sidebar/sidebar-overflow-menu.tsx` | Clean | — | Clean | Uses shared popover/menu primitives. |
| 59 | `renderer/components/spending/spending-amount-select.tsx` | Clean | — | Clean | Pure composition of shared `Select` primitives. |
| 60 | `renderer/components/spending/spending-limit-notice.tsx` | Clean | — | Clean | Uses `BotNoticeCard` (`iconTone="warning"`), borderless soft-fill status, shared `Button`s. |
| 61 | `renderer/components/started-chats-chip.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P2 `rounded-full` (`:102, 103`). |
| 62 | `renderer/components/streaming-markdown-reveal.tsx` | Clean | — | Clean | Semantic wrapper, respects reduced motion. |
| 63 | `renderer/components/subagent-chips.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 hand-rolled micro-badge (`:437`); P2 `rounded-full` (`:120, 125, 138, 437`), `duration-150` (`:327, 369, 430`). |
| 64 | `renderer/components/subagent-composer-pill.tsx` | Major Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | P1 `bg-status-warning-surface` paired with `text-support-warning` (`:504, 530`) & dropped warning color at `@max-[30rem]` (`:538`), hand-rolled micro-badge (`:358`); P2 `hover:shadow-modal` (`:503`), `duration-150` (`:351, 380, 503, 549`), `rounded-full` (`:254, 260, 266, 358`). |
| 65 | `renderer/components/subagent-detail.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Primitive/Behavior | P1 `<Callout className="bg-status-warning-surface">` + `text-support-warning` (`:483–485`) instead of `<Callout color="warning">`; P2 `rounded-full` (`:248`). |
| 66 | `renderer/components/subagent-helper-chat-expanded.tsx` | Minor Drift | Wave 3A | Primitive/Behavior | P2 DOM-sniffing `[role="menu"], [role="dialog"]` (`:35`) instead of `hasOpenLayer()`. |
| 67 | `renderer/components/subagent-helper-chat.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Primitive/Behavior | P1 `<Callout className="... bg-status-warning-surface">` (`:448`) instead of `color="warning"`, hand-rolled warning alert `div` (`:626`); P2 `rounded-full`/`rounded-sm` (`:410, 419`). |
| 68 | `renderer/components/subagent-live-announcer.tsx` | Clean | — | Clean | Accessible `sr-only` live region. |
| 69 | `renderer/components/subagent-mcp-mutation-approval.tsx` | Minor Drift | Wave 3A | Color/Theme, Primitive/Behavior | P1 hand-rolled warning alert box (`:50`) instead of `<Callout color="warning">`. |
| 70 | `renderer/components/subagent-owner-focus-boundary.tsx` | Clean | — | Clean | Focus management utility, no visual drift. |
| 71 | `renderer/components/subagent-roster.tsx` | Minor Drift | Wave 3A | Motion/Loading | P2 `duration-150` (`:112, 137`). |
| 72 | `renderer/components/subagent-run-grant-approval.tsx` | Clean | — | Clean | Uses shared approval card and button primitives. |
| 73 | `renderer/components/subagent-shell-approval.tsx` | Clean | — | Clean | Uses shared approval card and button primitives. |
| 74 | `renderer/components/subagent-status-groups.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 hand-rolled micro-badge (`:85`); P2 `rounded-full` (`:85`), `duration-150` (`:33, 184`). |
| 75 | `renderer/components/subagent-workspace-write-approval.tsx` | Clean | — | Clean | Uses shared approval card and button primitives. |
| 76 | `renderer/components/subagents-panel.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P2 `rounded-full` (`:474`). |
| 77 | `renderer/components/terminal-drawer.tsx` | Major Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | P0 decorative borders on tabs (`:544–548`), 12 hardcoded hex/rgb fallbacks (`:102–126`); P2 accent resize handle hover (`:527`), `rounded-md`/`rounded-full` (`:554, 560, 571`), `duration-150` (`:571`). |
| 78 | `renderer/components/themed-mark.tsx` | Clean | — | Clean | Deliberate CSS mask + proportional initial tile using semantic tokens. |
| 79 | `renderer/components/thinking-control.tsx` | Major Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Motion/Loading | P0 `overflow-hidden` (`:46`) clips `outline-offset: 2px` keyboard focus ring on `[role="radio"]` (`:104`); P1 `rounded-pill` inside `rounded-dialog` + `shadow-control-hover` instead of `shadow-popover`; P2 `duration-150` (`:46, 104`). |
| 80 | `renderer/components/todo-panel.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | P1 native `<button className="... rounded-pill ...">` (`:182, 233`) silently overridden to squircle by `styles.css:830`, `Loader2 animate-spin` (`:16, 239`); P2 `hover:shadow-modal` (`:235`), `duration-150` (`:184, 235`), `rounded-full` (`:334`). |
| 81 | `renderer/components/toolbar-presence.tsx` | Clean | — | Clean | Uses semantic tokens and shared sizing. |
| 82 | `renderer/components/transcript-image.tsx` | Clean | — | Clean | Uses semantic tokens and `.image-scan` rules. |
| 83 | `renderer/components/turn-footer.tsx` | Clean | — | Clean | Uses shared metadata/action controls. |
| 84 | `renderer/components/ui-info-hint.tsx` | Minor Drift | Wave 2 | Geometry/Squircle, Primitive/Behavior | P1 native `<button className="... rounded-full ...">` (`:71–81`, overridden to squircle by `styles.css:830`); P2 arbitrary `z-[70]`. |
| 85 | `renderer/components/ui-primitives.tsx` | Minor Drift | Wave 2 | Geometry/Squircle | P2 raw Tailwind radii `rounded-lg` / `rounded-full` / `rounded-md` (`:132, 188, 294`). |
| 86 | `renderer/components/ui.tsx` | Major Drift | Wave 2 | Color/Theme, Geometry/Squircle, Motion/Loading | P0 hardcoded `bg-black/10` + squircle-clipped native `<button>` scrim (`:737`), hardcoded `bg-white` on `SwitchPrimitive.Thumb` (`:2506`); P1 `Status` primitive uses `bg-control`+`text-red` (`:308–323`); P2 `duration-150` (`:468, 484`), raw radii (`:1984, 2435, 2506, 2535, 2540, 2639`), fragmented z-indices (`z-[60]`, `z-[70]`). |
| 87 | `renderer/components/usage-data.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | P2 `rounded-full` (`:234`), arbitrary `z-[45]`. |
| 88 | `renderer/components/usage/activity-heatmap.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Typography | P2 `<Text as="h2" className="text-large-strong font-medium">` (`:56`) overrides `variant="large-strong"`, arbitrary `rounded-[2px]` (`:110, 152`). |
| 89 | `renderer/components/usage/model-scoreboard.tsx` | Minor Drift | Wave 3A | Typography | P2 `<Text as="h2" className="text-large-strong font-medium">` (`:54`), arbitrary `w-[108px]` (`:62`) & `pl-[30px]` (`:146`). |
| 90 | `renderer/components/usage/profile-share-card.tsx` | Major Drift | Wave 3A | Color/Theme, Typography | P0 16 hardcoded hex colors (`:22–46`) & hardcoded system `FONT_FAMILY` (`:60–61`) bypassing active Aiden theme presets and custom UI font. |
| 91 | `renderer/components/usage/token-mix.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Typography | P2 `<Text as="h2" className="text-large-strong font-medium">` (`:20`), `rounded-full` (`:58`) vs `rounded-pill` (`:38, 68, 71`). |
| 92 | `renderer/components/visual-actions-menu.tsx` | Clean | — | Clean | Uses shared menu/button primitives. |
| 93 | `renderer/components/web-extract-recap.tsx` | Clean | — | Clean | Uses shared tokens and primitives. |
| 94 | `renderer/components/window-controls.tsx` | Clean | — | Clean | Documented `z-[80]` window chrome layer; semantic tokens. |
| 95 | `renderer/components/workbench-panel.tsx` | Minor Drift | Wave 3A | Motion/Loading | P2 `duration-150` (`:334`). |
| 96 | `renderer/components/workspace-folder-missing-notice.tsx` | Clean | — | Clean | Uses `Callout` / shared buttons / semantic tokens. |
| 97 | `renderer/components/workspace-path-label.tsx` | Clean | — | Clean | Semantic typography. |
| 98 | `renderer/components/workspace-picker.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Motion/Loading | P1 `Loader2 animate-spin` (`:249, 455`), hand-rolled `role="progressbar"` (`:712–724`), hand-rolled alert `<p>` (`:728`), hand-rolled `<kbd>` (`:397`); P2 `rounded-full` (`:718, 721`). |
| 99 | `renderer/components/workspace-settings-dialog.tsx` | Major Drift | Wave 2 | Focus/A11y, Geometry/Squircle, Motion/Loading | P0 double focus ring (`focus-visible:ring-2 focus-visible:ring-focus-ring`) on 3 buttons (`:275, 782, 793`) + dead `rounded-[11px]` (`:275`); P2 `duration-150 ease-out` (`:275`), `rounded-full`/`rounded-sm` (`:757, 782, 793`). |
| 100 | `renderer/components/workspace-terminal-provider.tsx` | Clean | — | Clean | State/context provider; no styling drift. |
| 101 | `renderer/components/workspace-tool-launcher.tsx` | Clean | — | Clean | Uses shared buttons, menus, and semantic tokens. |

### Slice 3: Settings & Profile Views (`slice-3-settings` — 72 UI files: 18 Clean, 30 Minor, 24 Major)

*Detailed line-level citations in phase scratch report `audit-settings.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/components/settings/about-settings.tsx` | Minor Drift | Wave 3B | Color/Theme, Settings/Layout | Full-bleed `border-t` on `Field` (`:218`), viewport `max-[540px]:` (`:188,222,245,290`), `text-red` instead of `text-status-red` (`:327`) |
| 2 | `renderer/components/settings/agent-slider-settings.tsx` | Minor Drift | Wave 3B | Motion/Loading | Plain-text `"Loading..."` (`:134`) instead of skeleton, `h-7` override on `<Input>` (`:859`) |
| 3 | `renderer/components/settings/aiden-live-voice-settings.tsx` | Clean | — | Clean | Follows `SettingsPage`, `FieldSet`, `Field`, `SelectTrigger size="small"`, `Switch` |
| 4 | `renderer/components/settings/aiden-mcp-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Geometry/Squircle, Settings/Layout | Double focus ring on `RadioGroupItem` (`:179`), raw `rounded-lg` (`:174,201`), `bg-control` selected radio card + `cursor-pointer` (`:174`), viewport `max-[540px]:` (`:268,372,380`) |
| 5 | `renderer/components/settings/app-control-settings.tsx` | Minor Drift | Wave 3B | Primitive/Behavior | Default medium `SelectTrigger` (`:79`), `role="alert"` error styled as neutral `text-secondary` (`:70`) |
| 6 | `renderer/components/settings/appearance-settings.tsx` | Minor Drift | Wave 3B | Color/Theme, Primitive/Behavior | Custom `.appearance-page-status` alert banner (`:148`) instead of `<Callout color="red">`; custom `.appearance-*` CSS in `styles.css` uses literal radii/timings (see P2-8). Swatch `style={{}}` (`:223,226`) is a valid exception. |
| 7 | `renderer/components/settings/approval-mode-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Geometry/Squircle, Primitive/Behavior | Double focus ring on `RadioGroupItem` (`:159`), raw `rounded-lg` (`:154`), `bg-control` selected radio card + `cursor-pointer` (`:154`), medium `SelectTrigger` (`:195`) |
| 8 | `renderer/components/settings/approval-rules-settings.tsx` | Minor Drift | Wave 3B | Primitive/Behavior | Selected `CommandItem` uses `bg-control` (`:396`) instead of `bg-list-selection`; disabled row uses `opacity-55` |
| 9 | `renderer/components/settings/bot-bubbles-settings.tsx` | Clean | — | Clean | Exemplary `FieldSet` + `Field` + trailing `Switch` |
| 10 | `renderer/components/settings/bot-computer-base-screen.tsx` | Clean | — | Clean | Structural aspect-ratio `style={{}}` (`:44`) allowed |
| 11 | `renderer/components/settings/bot-computers-settings.tsx` | Minor Drift | Wave 3B | Primitive/Behavior | Default medium `SelectTrigger` (`:347,368`), plain-text loading (`:165`) |
| 12 | `renderer/components/settings/builtin-provider-editor.tsx` | Minor Drift | Wave 3B | Settings/Layout, Primitive/Behavior | Raw `<details className="settings-card p-3">` with `cursor-pointer` (`:323–324`) instead of `<SettingsDisclosure>` |
| 13 | `renderer/components/settings/codex-provider-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Geometry/Squircle | Native `<button>` option cards with `focus-visible:outline-none` fighting global outline + `duration-150 ease-out` + squircle-overridden `rounded-control` (`:534`), zero-contrast `bg-well` icon box inside `bg-well` card (`:346`), viewport `sm:` (`:344,381,525,551`), `color="red"` support red (`:589,598`) |
| 14 | `renderer/components/settings/compaction-budget-settings.tsx` | Minor Drift | Wave 3B | Primitive/Behavior | Medium `h-8` `<Button>`s (`:79,80,83`) inside `SettingsDisclosure` where Settings rows use `size="small"` |
| 15 | `renderer/components/settings/computer-use-settings.tsx` | Minor Drift | Wave 3B | Color/Theme | Status icons use `text-red`/`text-green`/`text-support-warning` (`:23,29,36,42`) instead of `text-status-*` |
| 16 | `renderer/components/settings/context-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Geometry/Squircle, Primitive/Behavior | Double focus ring on `RadioGroupItem` (`:71`), raw `rounded-lg` (`:66`), `bg-control` selected radio card + `cursor-pointer` (`:66`) |
| 17 | `renderer/components/settings/custom-model-options.tsx` | Major Drift | Wave 3B | Settings/Layout, Primitive/Behavior | Raw `<details className="settings-card">` nesting `<FieldSet>` = double card elevation + `cursor-pointer` (`:79–88`), unpadded `<Button>` directly in `FieldSet` (`:208`), medium `SelectTrigger` (`:132`) |
| 18 | `renderer/components/settings/device-workspace-settings.tsx` | Clean | — | Clean | Follows `SettingsPage` + `FieldSet` + `Field` + `Switch` |
| 19 | `renderer/components/settings/diagnostics-settings.tsx` | Major Drift | Wave 3B | Settings/Layout | Double separators (`border-t border-separator` on `<Field>` which already draws `after:bg-separator`, `:135,170`), full-bleed `border-t` (`:188`), viewport `max-[540px]:` (`:118,144,174`) |
| 20 | `renderer/components/settings/dictation-dictionary-settings.tsx` | Minor Drift | Wave 3B | Color/Theme, Settings/Layout | Title Case `"Custom Dictionary"` (`:31`), viewport `sm:` (`:51`), `color="red"` (`:81`) |
| 21 | `renderer/components/settings/dictation-shortcut-settings.tsx` | Minor Drift | Wave 3B | Settings/Layout, Primitive/Behavior | Title Case `"Dictation Shortcut"` (`:249`), unpadded `<Callout>` inside `FieldSet` (`:283`), viewport `max-[540px]:` (`:327`) |
| 22 | `renderer/components/settings/gemini-live-settings.tsx` | Minor Drift | Wave 3B | Color/Theme, Settings/Layout, Primitive/Behavior | `text-support-green`/`text-support-warning` icons (`:251,253`) instead of `text-status-*`, `mb-4` Callout spacing (`:140`) vs `mb-7` |
| 23 | `renderer/components/settings/gemini-voice-setup-dialog.tsx` | Minor Drift | Wave 3B | Color/Theme, Motion/Loading, Primitive/Behavior | Literal `duration-150` (`:93`), hand-rolled `Recommended` pill (`:111`) instead of `<Badge>`, `shadow-control` on icon box (`:102`), `color="red"` (`:181`) |
| 24 | `renderer/components/settings/harness-runtime-section.tsx` | Clean | — | Clean | Uses `FieldSet`, `Field`, `Badge`, `Button size="small"`, `Callout` cleanly (`outline-none` on `tabIndex={-1}` container is valid) |
| 25 | `renderer/components/settings/hooks-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Geometry/Squircle, Settings/Layout | Double focus ring `focus-visible:ring-2` + squircle-overridden `rounded-control` on native `<button>` (`:157`), medium `Button`s (`:411,419,598,601,1154`), `sm:grid-cols-2` (`:696,776`), `mb-5` Callouts (`:1134,1139`), `bg-control/60` code well (`:93`) |
| 26 | `renderer/components/settings/image-generation-settings.tsx` | Major Drift | Wave 3B | Settings/Layout, Primitive/Behavior | Full-bleed `<Separator />` inside `FieldSet` (`:262`), custom search `<Input className="pl-8">` (`:740–758`) instead of `ListSearchField`, ad-hoc filter chip buttons (`:762–771`), medium `SelectTrigger` (`:613`), plain-text loading (`:231`) |
| 27 | `renderer/components/settings/limits-settings.tsx` | Major Drift | Wave 3B | Settings/Layout, Primitive/Behavior | Double vertical group gap (`gap-6` + `FieldSet mb-7` = 52px, `:113`), medium `SelectTrigger` (`:142,197`), viewport `sm:max-w-48` (`:142,197`) |
| 28 | `renderer/components/settings/links-settings.tsx` | Clean | — | Clean | Follows `SettingsPage`, `FieldSet`, `Field`, `SelectTrigger size="small"`, `Switch` |
| 29 | `renderer/components/settings/live-app-control-settings.tsx` | Clean | — | Clean | Clean `FieldSet` + `Field` + `Switch` |
| 30 | `renderer/components/settings/live-audio-settings.tsx` | Major Drift | Wave 3B | Color/Theme, Settings/Layout, Typography | Raw Tailwind `text-sm text-support-red` (`:96`) and unpadded `<Text>` + `<p>` placed directly inside `FieldSet` (`:95–96`) |
| 31 | `renderer/components/settings/live-chat-access-settings.tsx` | Clean | — | Clean | Clean `FieldSet` + `Field` + `Switch` |
| 32 | `renderer/components/settings/live-voice-approval-settings.tsx` | Clean | — | Clean | Clean `FieldSet` + `Field` + `Switch` |
| 33 | `renderer/components/settings/local-voice-settings.tsx` | Major Drift | Wave 3B | Color/Theme, Settings/Layout, Primitive/Behavior | Unpadded `<Callout>`s inside `FieldSet` (`:142,256`), `color="red"` (`:143`), medium `Button`s (`:208,217,268`), Title Case `"On-Device Engine"` (`:128`), redundant `gap-6` wrapper (`:283`) |
| 34 | `renderer/components/settings/mcp-exposure-controls.tsx` | Minor Drift | Wave 3B | Color/Theme | `color="red"` (`:166`) uses `--support-red` instead of `text-status-red` |
| 35 | `renderer/components/settings/mcp-mac-app-setup.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Geometry/Squircle | Raw `rounded-md` (`:173`), raw `<details className="px-4 py-3">` doubling horizontal padding around inner `Field`s + `cursor-pointer` + redundant `focus-visible:outline` (`:22,275–287`), `color="red"` (`:297`) |
| 36 | `renderer/components/settings/mcp-oauth-client-fields.tsx` | Clean | — | Clean | Uses `Field` + `Input` cleanly |
| 37 | `renderer/components/settings/mcp-oauth-metadata-field.tsx` | Minor Drift | Wave 3B | Color/Theme | `text-support-red` (`:19`) instead of `text-status-red` |
| 38 | `renderer/components/settings/mcp-preset-icons.tsx` | Clean | — | Clean | Brand glyph SVG paths using `currentColor` (`fill="white"` is `<clipPath>` mask geometry) |
| 39 | `renderer/components/settings/mcp-preset-setup.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Geometry/Squircle | Raw `rounded-md` (`:269`), raw `<details className="px-4 py-3">` doubling horizontal padding + `cursor-pointer` + redundant `focus-visible:outline` (`:346–377`), `color="red"` (`:464`) |
| 40 | `renderer/components/settings/mcp-provider-auth-fields.tsx` | Minor Drift | Wave 3B | Primitive/Behavior | Default medium `SelectTrigger` (`:38`) |
| 41 | `renderer/components/settings/mcp-secret-fields.tsx` | Clean | — | Clean | Uses `Field` + `Input` cleanly |
| 42 | `renderer/components/settings/mcp-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Geometry/Squircle | Raw `rounded-lg` (`:408,654`), custom `h-10` search wrapper with `focus-within:bg-popover` & `duration-150 ease-out` (`:480–495`), squircle-overridden `rounded-card` + redundant `focus-visible:outline-2` on `<button>` card (`:650`), ad-hoc filter chips (`:498–507`), `color="red"` (`:428,577,1099`) |
| 43 | `renderer/components/settings/mcp-sign-in-controls.tsx` | Minor Drift | Wave 3B | Color/Theme, Primitive/Behavior | `text-support-green` (`:49`) instead of `text-status-green` / `<Badge color="green">` |
| 44 | `renderer/components/settings/memory-facts-section.tsx` | Minor Drift | Wave 3B | Settings/Layout, Primitive/Behavior | Medium `SelectTrigger` (`:87`), viewport `max-[540px]:` + defeated `grid-cols-[minmax(0,1fr)_auto]` (`:118`), unpadded footer `<Text>` inside `FieldSet` (`:138`) |
| 45 | `renderer/components/settings/memory-settings.tsx` | Minor Drift | Wave 3B | Settings/Layout | Double vertical group spacing (`gap-6` + `FieldSet mb-7` = 52px, `:51`) |
| 46 | `renderer/components/settings/model-manager-view.tsx` | Major Drift | Wave 3B | Color/Theme, Geometry/Squircle, Settings/Layout | Off-system `bg-popover` cards bypassing `FieldSet`/`.settings-card` (`:69`), hand-rolled progress bars with `duration-150` instead of `<Progress>` (`:22–43`), `text-support-red` on `<Trash2>` (`:129`), non-semantic `<Text variant="heading1">` (`:256`), bare search `<Input>` (`:262`), Title Case headers, `color="red"` (`:267`) |
| 47 | `renderer/components/settings/peer-add-device-sheet.tsx` | Minor Drift | Wave 3B | Geometry/Squircle, Settings/Layout | Viewport `max-[540px]:` (`:120`), `rounded-control` vs `rounded-card` mismatch on adjacent cards (`:271` vs `:294`) |
| 48 | `renderer/components/settings/peer-hosts-settings.tsx` | Minor Drift | Wave 3B | Settings/Layout, Motion/Loading | Initial-load `Loader2 animate-spin` (`:302`) instead of skeleton, viewport `max-[540px]:` (`:137,294`) |
| 49 | `renderer/components/settings/provider-connector-key-sharing.tsx` | Clean | — | Clean | Clean `FieldSet` + `Field` + `Switch` + `Badge` |
| 50 | `renderer/components/settings/provider-editor.tsx` | Major Drift | Wave 3B | Color/Theme, Settings/Layout, Primitive/Behavior | Raw `<details className="settings-card mb-6">` nesting `<FieldSet>` = double card elevation + `cursor-pointer` (`:488–493`), unpadded `<Text>` inside `FieldSet` (`:483`), zero-contrast `bg-well` icon box inside `bg-well` (`:545`), `color="red"` (`:424`) |
| 51 | `renderer/components/settings/provider-model-visibility.tsx` | Minor Drift | Wave 3B | Geometry/Squircle, Settings/Layout | Conflicting `variant="small"` + `text-mini` (`:185,189`), full-bleed `border-t` (`:85,177`), bare search `<Input>` (`:164`) |
| 52 | `renderer/components/settings/provider-setup-row.tsx` | Minor Drift | Wave 3B | Settings/Layout | `bg-well` icon tile (`:30`) has zero contrast when rendered inside a `bg-well` `FieldSet` |
| 53 | `renderer/components/settings/providers-settings.tsx` | Major Drift | Wave 3B | Color/Theme, Geometry/Squircle, Settings/Layout | Raw `<details className="settings-card">` nesting inner `.settings-card`s = double card elevation + `cursor-pointer` (`:428–586`), full-bleed `<Separator />` (`:94,370`) & `border-t` (`:473`), `<Text as="h2" variant="small-strong">` instead of `FieldSet` title (`:360`), `sm:` breakpoints (`:490,506,524`), `text-red` (`:648`), plain-text loading (`:356`) |
| 54 | `renderer/components/settings/quick-chat-settings.tsx` | Clean | — | Clean | Follows `SettingsPage`, `FieldSet`, `Field`, `SelectTrigger size="small"`, `Switch` |
| 55 | `renderer/components/settings/remote-access-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Settings/Layout | Initial-load `Loader2` spinner (`:467`), custom radio choice card with `cursor-pointer` + no hover (`:531`), medium `Button` (`:538`) & `SelectTrigger` (`:732`), `text-red`/`text-green` (`:623,746,748`), raw `<details>` with full-bleed `border-t` + `duration-150` (`:703,708`) & `cursor-pointer` + redundant focus outline (`:891`), viewport `max-[540px]:` (`:635,859`). QR `#000000`/`#ffffff` (`:258`) is valid. |
| 56 | `renderer/components/settings/remote-connection-requests-field.tsx` | Clean | — | Clean | Clean `FieldSet` + `Field` + `Button size="small"` |
| 57 | `renderer/components/settings/scheduled-tasks-settings.tsx` | Minor Drift | Wave 3B | Settings/Layout, Primitive/Behavior | `mb-4` Callout (`:73`), medium `SelectTrigger` (`:110,134`), `bg-background` code well (`:204`), full-bleed `<Separator />` (`:274`), `bg-red`/`bg-green` status dots (`:279,281`) |
| 58 | `renderer/components/settings/settings-page.tsx` | Clean | — | Clean | Canonical Settings page header & layout primitive |
| 59 | `renderer/components/settings/shortcut-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Settings/Layout | Custom `h-9` search wrapper + `<Input className="... hover:border-0 focus:border-0 focus:bg-transparent">` (`:343–353`), 48px double vertical gap (`gap-5` + `FieldSet mb-7`, `:332`), hand-rolled `ShortcutRow`/`BuiltInKeyRow` (`:88,157`), medium recorder button beside small Reset (`:111`), `text-red`/`color="red"` (`:146,357`), plain-text loading (`:284`) |
| 60 | `renderer/components/settings/sidebar-view-picker.tsx` | Clean | — | Clean | Conforms to Appearance's `.appearance-width-*` system (minor note: `.appearance-sidebar-beta` hand-rolls a pill via CSS instead of `<Badge>`) |
| 61 | `renderer/components/settings/simulator-settings.tsx` | Minor Drift | Wave 3B | Primitive/Behavior | `mb-3` override on `SettingsDisclosure` (`:213`), plain-text loading (`:149`) |
| 62 | `renderer/components/settings/simulator-ssh-hosts.tsx` | Minor Drift | Wave 3B | Settings/Layout | Viewport `max-[540px]:` (`:117`) |
| 63 | `renderer/components/settings/skills-settings.tsx` | Major Drift | Wave 3B | Geometry/Squircle, Settings/Layout, Typography | Uneven 44px section gap (`gap-4` + `FieldSet mb-7`, `:110`), raw `.settings-card` with `px-3.5` + full-bleed `<Separator />` (`:157–161,216–220`), `<Text variant="strong">` section heading instead of `FieldSet` `settings-group-title` (`:198`) |
| 64 | `renderer/components/settings/storage-settings.tsx` | Clean | — | Clean | Uses `FieldSet`, `Field`, `SelectTrigger size="small"`, and `var(--chart-1..8)` per design guide |
| 65 | `renderer/components/settings/telegram-settings.tsx` | Major Drift | Wave 3B | Color/Theme, Settings/Layout, Primitive/Behavior | Raw unicode `"● Connected"`/`"○ Disconnected"` (`:442`) and `"⚠ Security notice"` (`:472`) instead of `<Badge>`/`<Callout>`/lucide icons, `text-regular` field descriptions (`:301,347,413,420,441,457,467,475,639`), unpadded `<Callout>` in `FieldSet` (`:450`), `<Disclosure>` instead of `<SettingsDisclosure>` (`:481`), medium `Button`s (`:289,435,438`), `text-red` (`:467`) |
| 66 | `renderer/components/settings/tts-settings.tsx` | Minor Drift | Wave 3B | Color/Theme, Primitive/Behavior | **Invalid** `<Callout color="neutral">` (`:496` — undefined color key in `ui.tsx:255`), `previewError` styled as neutral `color="secondary"` (`:412`), medium `Button`s (`:315,322,398,507`), plain-text loading (`:246`) |
| 67 | `renderer/components/settings/voice-settings.tsx` | Minor Drift | Wave 3B | Settings/Layout | Double vertical group spacing (`gap-6` + `FieldSet mb-7` = 52px, `:83,247`) |
| 68 | `renderer/components/settings/web-page-settings.tsx` | Minor Drift | Wave 3B | Color/Theme, Geometry/Squircle, Settings/Layout | `h-10` overrides on `<Input>` and `size="small"` `<Button>` (`:180,186,195`), viewport `min-[540px]:` (`:162`), `color="red"` (`:204,235`) |
| 69 | `renderer/components/settings/web-search-key-pool.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Geometry/Squircle | `bg-accent/5` selected radio card + `duration-150` (`:388`), `h-10` overrides on `<Input>` & `size="small"` `<Button>` (`:333,344,350`), `duration-150 ease-out` + `focus-visible:shadow-control` on reorderable `<li>` (`:100`), viewport `min-[540px]:` (`:318`), `color="red"` (`:415`) |
| 70 | `renderer/components/settings/web-search-settings.tsx` | Major Drift | Wave 3B | Focus/A11y, Color/Theme, Geometry/Squircle | Focus outline clipped by `overflow-hidden` on full-width `<button>` rows (`:286,327,1722`), broken `open:rotate-180` on `<ChevronDown>` (`:1954`), off-system `bg-popover shadow-control` cards (`:286,381,515,1722,2035`), `bg-accent/5` radio cards (`:843,864,884,1852,1870`), custom `h-10` search field (`:1573`), `h-10` `<Input>`s (`:945,1065,1084`), full-bleed `border-b` (`:327,2039`), 52px+ double spacing + `pb-8` (`:1689`), medium `SelectTrigger` (`:1930,1982`), `duration-150`, `text-red`/`text-green`, viewport `min-[540px]:`/`min-[560px]:` |
| 71 | `renderer/main/profile-view.tsx` | Minor Drift | Wave 2 | Color/Theme, Geometry/Squircle, Typography | Hardcoded fallback accent hex `#138af2` (`:267,275`), literal `text-[16px]` (`:94`) & `text-[22px]` (`:187`), `bg-accent/12` (`:94`) instead of `bg-status-accent-surface`, raw `rounded` (`:338`) |
| 72 | `renderer/main/settings-view.tsx` | Major Drift | Wave 2 | Focus/A11y, Geometry/Squircle, Typography | Literal `text-[15px]`/`text-[16px]`/`text-[13px]` across entire nav (`:294,303,322,333,343,360`), double focus ring `focus-visible:ring-2` (`:343`), squircle-overridden `rounded-[13px]` (`:343`), custom `h-10` search wrapper with `bg-background`/`focus-within:bg-input`/`shadow-control`/`duration-150 ease-out` (`:306–324`) |

### Slice 4: Bots Views, Main Views & renderer/lib TSX (`slice-4-bots-main` — 68 UI files: 38 Clean, 18 Minor, 12 Major)

*Detailed line-level citations in phase scratch report `audit-bots-main.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/lib/app-capabilities.tsx` | Clean | — | Clean | Context provider; no UI styles. |
| 2 | `renderer/lib/command-system.tsx` | Clean | — | Clean | Keyboard command provider; no UI styles. |
| 3 | `renderer/lib/link-opener.tsx` | Minor Drift | Wave 3A | Focus/A11y, Primitive/Behavior | Line 343 bare `lastAnchor.current?.focus()` on menu close instead of `returnFocus()` (P2-3). Dynamic `left`/`top` anchor on line 359 is a valid structural exception. |
| 4 | `renderer/lib/new-chat-actions.tsx` | Clean | — | Clean | Context provider; no UI styles. |
| 5 | `renderer/lib/subagent-model-name.tsx` | Clean | — | Clean | Context provider & formatting helper; no UI styles. |
| 6 | `renderer/lib/workspace-context.tsx` | Clean | — | Clean | Context provider; no UI styles. |
| 7 | `renderer/main/app.tsx` | Clean | — | Clean | App bootstrap & providers; no UI styles. |
| 8 | `renderer/main/bot-chat-route.tsx` | Clean | — | Clean | Route wrapper composing `BotWorkbench` + `BotChatPane`. |
| 9 | `renderer/main/bots-view.tsx` | Minor Drift | Wave 3A | Geometry/Squircle | Line 76 passes `variant="toolbar"` to `BotCreateMenu` in top bar (P1-1). |
| 10 | `renderer/main/bots/bot-activity-recap.tsx` | Minor Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Motion/Loading | Line 77–88 raw `<button>` gets 16px squircle over `rounded-control`, redundant manual `focus-visible:outline*`, and `duration-150` missing `ease-standard` (P1-2, P1-5). |
| 11 | `renderer/main/bots/bot-advanced.tsx` | Major Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Motion/Loading | Missing `.settings-responsive`/`.settings-page` on tab & `QuietHoursDialog` (P0-1); line 558 `ChevronRow` `focus-visible:-outline-offset-2` overridden by global `!important` (P0-2) + 16px squircle on settings row + `duration-150` (P1-2, P1-5); lines 668, 735 raw `<button>` radius overridden + redundant focus utilities (P1-2); line 294 `DisableToolDialog` uses cmdk filter without `rankMatches`/`<MatchText>` (P2-4); lines 627, 983 bare `.focus()` (P2-3). |
| 12 | `renderer/main/bots/bot-approvals.tsx` | Clean | — | Clean | Delegates cleanly to shared `ChatApprovalCard`. |
| 13 | `renderer/main/bots/bot-browser-tab.tsx` | Clean | — | Clean | Delegates cleanly to shared `BrowserPanel`. |
| 14 | `renderer/main/bots/bot-bubble-card.tsx` | Clean | — | Clean | Uses shared `BotAvatar`, `EmptyState`, `Button`. |
| 15 | `renderer/main/bots/bot-character-card.tsx` | Minor Drift | Wave 3A | Focus/A11y, Motion/Loading | Line 100 `duration-150` missing `ease-standard` (P1-5); lines 70, 100 redundant manual `focus-visible:outline*` on `[role="radio"]`. |
| 16 | `renderer/main/bots/bot-chat-header.tsx` | Clean | — | Clean | Gold-standard header: uses `variant="bar"`, `BotAvatar`, and `--keyboard-focus-offset: -2px`. |
| 17 | `renderer/main/bots/bot-chat-pane.tsx` | Minor Drift | Wave 3A | Focus/A11y, Primitive/Behavior | Lines 1482–1487 unstyled `role="alert"` primary text & raw `div` saved-resume notice instead of `BotNoticeCard`/`Callout` (P1-3); lines 279, 312 `.bg-control` DOM coupling & `zIndex: "60"` above modals (P2-2); line 1019 bare `.focus()` (P2-3). |
| 18 | `renderer/main/bots/bot-computer-float.tsx` | Clean | — | Clean | Reuses `FloatingPlayerFrame` and `BotComputerView`. |
| 19 | `renderer/main/bots/bot-computer-section.tsx` | Clean | — | Clean | Uses `FieldSet`, `Field`, `Button`, `AlertDialog`, pulse skeleton (minor `rounded-full` vs `rounded-pill` P2-5). |
| 20 | `renderer/main/bots/bot-computer-tab.tsx` | Clean | — | Clean | Reuses `.device-viewer-*`, `.browser-empty`, `AidenActivityMark`, `BotAvatar`; inline styles are purely viewport aspect/pointer coordinate math. |
| 21 | `renderer/main/bots/bot-connection-setup-host.tsx` | Clean | — | Clean | Thin notification host for `useConnectionSetup`. |
| 22 | `renderer/main/bots/bot-connector-watches.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Typography, Primitive/Behavior | Line 220 inline destructive "Remove watch" uses `variant="filled"` instead of `AlertDialog`/`variant="destructive"` (P0-4); line 258 raw Tailwind `text-sm` bypassing `--ui-font-size` ladder (P1-5); line 255 primary Save uses `variant="filled"` beside `variant="filled"` Test (P1-6); line 210 plain `"Loading watches…"` text (P1-4). |
| 23 | `renderer/main/bots/bot-create-flow.tsx` | Clean | — | Clean | Uses `Dialog`, `LiveGuard`, `BotAvatar`, `Callout`, `Input`, `BotLookPicker`, `Text`. |
| 24 | `renderer/main/bots/bot-create-menu.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Primitive/Behavior | Line 58 `variant="toolbar" size="medium"` renders legacy 32px frosted-glass button in top bar instead of `variant="bar" size="small"` (P1-1). |
| 25 | `renderer/main/bots/bot-delete-dialog.tsx` | Clean | — | Clean | Uses shared `AlertDialog` with `confirmVariant="destructive"`. |
| 26 | `renderer/main/bots/bot-event-routines.tsx` | Clean | — | Clean | Uses `FieldSet`, `Field`, `RadioGroup`, `Select`, `Switch`, `Input`, `Textarea`, `Button variant="accent"`, semantic `text-red`/`text-tertiary`. |
| 27 | `renderer/main/bots/bot-health-section.tsx` | Clean | — | Clean | Uses `FieldSet`, `Field`, `Text`, `Button`. |
| 28 | `renderer/main/bots/bot-instructions-editor.tsx` | Clean | — | Clean | Uses `Dialog size="large"`, `Textarea`, `Text`. |
| 29 | `renderer/main/bots/bot-interruptions-page.tsx` | Major Drift | Wave 3A | Focus/A11y | Lines 41–47, 50–56 raw `<input type="time">` with no `border-field`, no `h-8`, no `focus:bg-control`, and `outline-none` -> zero visual focus state (P0-3). |
| 30 | `renderer/main/bots/bot-learning-page.tsx` | Clean | — | Clean | Uses `BotPageShell`, `FieldSet`, `Field`, `Button`, `Text`. |
| 31 | `renderer/main/bots/bot-memory-page.tsx` | Minor Drift | Wave 3A | Geometry/Squircle, Settings/Layout, Motion/Loading | Lines 123–160 hand-rolled `MemoryGroup` duplicates `FieldSet` shell (P1-3); minor `rounded-full` on meter (P2-5). Uses `Callout`, `AlertDialog`, `Dialog`, `BotPageSkeleton` cleanly. |
| 32 | `renderer/main/bots/bot-menu.tsx` | Clean | — | Clean | Uses `DropdownMenu`, `ContextMenu`, `Button`, `duration-(--motion-duration) ease-standard`. |
| 33 | `renderer/main/bots/bot-message-actions.tsx` | Minor Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | Line 65 uses `variant="toolbar"` (glass) for inline hover button instead of `variant="transparent"` (P1-1); line 69 uses `duration-150` without `ease-standard` and omits `group-focus-within:opacity-100` (P1-5). |
| 34 | `renderer/main/bots/bot-messaging-fields.tsx` | Clean | — | Clean | Pure state helper; no JSX. |
| 35 | `renderer/main/bots/bot-model-picker.tsx` | Minor Drift | Wave 3A | Token Hygiene | Lines 135–145 uses cmdk `filter={matchesModelFilter}` instead of `shouldFilter={false}` + `rankMatches` + `<MatchText>` (P2-4). Visually clean with `ProviderIcon` and `Popover`. |
| 36 | `renderer/main/bots/bot-needs-model.tsx` | Clean | — | Clean | Uses `EmptyState` and `Button variant="accent"`. |
| 37 | `renderer/main/bots/bot-open-work-page.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Settings/Layout | Line 236 `BotOpenWorkRow` applies `settings-field` on `<Button>` inside `FieldSet` -> 16px squircle, 1px press shift, missing inset separator (P1-2); line 64 Save uses `variant="filled"` instead of `variant="accent"` (P1-6); lines 110, 207 unstyled `role="alert"` / plain `"Loading…"` (P1-3, P1-4). |
| 38 | `renderer/main/bots/bot-page-shell.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Motion/Loading, Primitive/Behavior | Line 41 top-bar Back button uses `variant="toolbar" size="large"` (36px frosted-glass pill) instead of `variant="bar" size="small"` (28px quiet bar action) (P1-1); minor `rounded-full` in skeleton (P2-5). |
| 39 | `renderer/main/bots/bot-panel-activity.tsx` | Clean | — | Clean | Uses `Callout`, `EmptyState`, `Button`, `Text`, pulse skeleton. |
| 40 | `renderer/main/bots/bot-panel-context.tsx` | Minor Drift | Wave 3A | Focus/A11y, Primitive/Behavior | Lines 163–172 manual `target?.focus()` re-implements focus return instead of `returnFocus()` from `renderer/lib/focus-return.ts` (P2-3). |
| 41 | `renderer/main/bots/bot-panel-files.tsx` | Clean | — | Clean | Uses `Callout`, `EmptyState`, `Button`, `Text`, skeleton; dynamic tree indentation `paddingLeft` is structural. |
| 42 | `renderer/main/bots/bot-panel-handoff.tsx` | Clean | — | Clean | Composes `BotNoticeCard`, `BotAvatar`, `HandoffActions`. |
| 43 | `renderer/main/bots/bot-paused-card.tsx` | Clean | — | Clean | Uses `BotNoticeCard` and `Button variant="accent"`. |
| 44 | `renderer/main/bots/bot-peers.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Settings/Layout, Primitive/Behavior | Lines 122, 179 destructive Revoke/Stop confirmations use `<Dialog confirmHidden>` with unspaced inline `<Text>` + neutral `variant="filled"` `<Button>` instead of `AlertDialog confirmVariant="destructive"` (P0-4); missing `.settings-responsive`/`.settings-page` around `FieldSet` in dialog (P0-1); lines 101–121, 167–178 unspaced dialog body, `variant="filled"` primary saves, bare `role="alert"`, plain `"Loading…"` text (P1-3, P1-4, P1-6). |
| 45 | `renderer/main/bots/bot-routine-editor.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle, Primitive/Behavior | Lines 227–238 `<Button role="radio">` loses `corner-shape: squircle` via `:not([role="radio"])` while keeping `rounded-button` 16px — should use shared `Segmented` (P1-6); line 344 `Delete routine` uses `variant="transparent" className="text-status-red"` on plain popover without `data-live-guard="confirm"` (P1-6). |
| 46 | `renderer/main/bots/bot-routine-models.tsx` | Major Drift | Wave 3A | Geometry/Squircle, Settings/Layout, Primitive/Behavior | Missing `.settings-responsive`/`.settings-page` around `FieldSet` in dialog (P0-1); lines 100–117 `confirmHidden` dialog with inline `variant="filled"` Save button, unspaced body, bare `role="alert"`, plain `"Loading…"` text (P1-3, P1-4, P1-6); line 41 raw `<label>` instead of `Label`/`FieldLabel` (P2-5). |
| 47 | `renderer/main/bots/bot-routines.tsx` | Major Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Settings/Layout | Lines 76, 90 `overflow-hidden` + overridden `focus-visible:-outline-offset-2` **clips keyboard focus rings on all four sides** of every routine row button (P0-2); hand-rolled `settings-group-card` + raw `<button>` rows get 16px squircle hover & broken separator alignment under `BotRoutineModelButton` (P1-2, P1-3); line 76 `duration-150` missing `ease-standard` (P1-5). |
| 48 | `renderer/main/bots/bot-sidebar.tsx` | Major Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | Line 77 `ROW_FOCUS` `focus-visible:-outline-offset-2` overridden by global `!important` `+2px` offset (P0-2); lines 169, 247 raw `<button>` rows (`rounded-control` / `rounded-card`) silently hijacked to 16px squircle (P1-2); line 264 translucent `bg-status-warning-surface` pin badge over saturated avatar corners loses contrast in light & dark modes (P2-1); line 401 bare `.focus()` bypassing `returnFocus()` (P2-3). |
| 49 | `renderer/main/bots/bot-spending-section.tsx` | Clean | — | Clean | Uses `FieldSet`, `Field`, `SpendingAmountSelect`. |
| 50 | `renderer/main/bots/bot-status-line.tsx` | Clean | — | Clean | Uses `AidenActivityMark`, `Text`, `agent-thinking-shimmer`, `rounded-control` (redundant focus utilities on line 123). |
| 51 | `renderer/main/bots/bot-templates-dialog.tsx` | Minor Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Motion/Loading | Lines 73, 279 raw `<button>` cards/rows declaring `rounded-card`/`rounded-control` silently overridden to 16px squircle by global rule (P1-2); lines 83, 283 bare transitions missing explicit motion tokens (P1-5). |
| 52 | `renderer/main/bots/bot-transcript-entries.tsx` | Minor Drift | Wave 3A | Color/Theme, Geometry/Squircle | Line 139 fragile `[&_.bg-control]:bg-[color-mix(...)]` override reaching into `SafeMessageBubble` internals (P2-2); line 112 raw `rounded-2xl` (shared theme gap with `message-bubble.tsx:297`, P2-5). Uses `MemoryCardIcon` properly. |
| 53 | `renderer/main/bots/bot-workbench.tsx` | Major Drift | Wave 3A | Focus/A11y, Settings/Layout, Motion/Loading | Lines 178–201, 229–238 missing `.settings-responsive`/`.settings-page` breaks card fill, elevation, and container-query stacking on Memory, Routines, and Advanced tabs (P0-1); line 234 `focus-visible:-outline-offset-2` overridden to `+2px` and clipped by `overflow-clip` on Activity scroller (P0-2); line 256 `duration-300 ease-out` instead of `--motion-large-duration`/`ease-emphasized` (P1-5). |
| 54 | `renderer/main/bots/test-providers.tsx` | Clean | — | Clean | Test router harness helper; no UI styles. |
| 55 | `renderer/main/bots/use-connection-setup.tsx` | Clean | — | Clean | Hook wrapping `PresetSetupDialog`. |
| 56 | `renderer/main/chat-layout.tsx` | Clean | — | Clean | Shell layout using `SplitView`, `ChatSidebar`, `DesignShell`, `Text`. |
| 57 | `renderer/main/chat-pane.tsx` | Minor Drift | Wave 3A | Focus/A11y, Geometry/Squircle, Motion/Loading | Lines 4468, 4484 raw `<button>` lineage links hit global 16px squircle + redundant focus classes (P1-2); line 5082 plain `"Loading conversation…"` text instead of skeleton (P1-4); line 4113 bare `.focus()` on approval close (P2-3). |
| 58 | `renderer/main/index.tsx` | Clean | — | Clean | Entry script; no JSX/UI styles. |
| 59 | `renderer/main/live-chat-tools-host.tsx` | Clean | — | Clean | Renders `null`; tool/toast bridge only. |
| 60 | `renderer/main/peer-project-clone-dialog.tsx` | Major Drift | Wave 2 | Color/Theme, Motion/Loading, Primitive/Behavior | Line 112 raw `<input type="checkbox" className="accent-current">` bypassing shared `Checkbox` (P0-4); lines 94, 101, 103 `role="alert"` errors in `color="secondary"` (P1-3); line 102 `Loader2 animate-spin` (P1-4); line 95 button-group machine selector (P1-6). |
| 61 | `renderer/main/remote-bot-chat-view.tsx` | Minor Drift | Wave 3A | Focus/A11y, Color/Theme, Geometry/Squircle | Line 1034 header overflow uses `variant="transparent"` instead of `variant="bar"` (P1-1); line 961 `Loader2 animate-spin` on read `Load older messages` (P1-4); line 262 bare `.focus()` (P2-3). |
| 62 | `renderer/main/remote-bots.tsx` | Clean | — | Clean | Pure hook; no JSX/UI styles. |
| 63 | `renderer/main/remote-chat-view.tsx` | Major Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | Lines 248–307 hand-rolled `ControlNotice` (split `bg-popover shadow-popover` vs `bg-status-warning-surface`) & `ReadOnlyQuestionCard` (`rounded-full` icon / `rounded-card` vs `.composer-shell`) (P1-3); line 711 raw `<button>` lineage link (P1-2); lines 861, 1016 `Loader2 animate-spin` & lines 991–996, 1356–1364 plain `"Loading…"` text instead of skeleton (P1-4). |
| 64 | `renderer/main/remote-folder-list.tsx` | Major Drift | Wave 3A | Color/Theme, Geometry/Squircle, Motion/Loading | Line 84–93 raw `<button>` rows inside `rounded-card` get 16px squircle hover + `hover:bg-control-hover` instead of `hover:bg-list-hover` + `disabled:opacity-60` instead of `45` (P1-2) + `duration-150` without easing/reduce-motion (P1-5); line 69 failure rendered in `color="secondary"` without `role="alert"` (P1-3); line 74 plain `"Loading folders…"` + line 101 `Loader2 animate-spin` on read (P1-4). |
| 65 | `renderer/main/remote-new-chat-view.tsx` | Minor Drift | Wave 3A | Color/Theme, Motion/Loading, Primitive/Behavior | Lines 125–155 hand-rolled warning alert duplicating `ControlNotice` instead of `Callout color="warning"` (P1-3); line 150 `Loader2 animate-spin` & lines 403–410 plain `"Loading…"` text instead of skeleton (P1-4). |
| 66 | `renderer/main/root-view.tsx` | Clean | — | Clean | App root, providers, lazy hosts; `data-app-focus-root` and `z-40` dock placeholder match `styles.css`. |
| 67 | `renderer/main/router.tsx` | Minor Drift | Wave 3A | Token Hygiene | Lines 71–74 `notFoundComponent` uses raw `<p className="text-secondary">` instead of `EmptyState` (P2-5). |
| 68 | `renderer/main/studio-capability-route.tsx` | Clean | — | Clean | Route capability guard; no UI styles. |

### Slice 5: Design Mode & Studio Canvas (`slice-5-design-studio` — 45 UI files: 24 Clean, 12 Minor, 9 Major)

*Detailed line-level citations in phase scratch report `audit-design-studio.md`.*

*Rows 8–45 (`renderer/design/`) are design mode: audit findings only, not migrated by this unification (see [Design mode exclusion](#design-mode-exclusion)). Rows 1–7 (`renderer/canvas/`) are in scope.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/canvas/canvas-node-chrome.tsx` | Major Drift | Wave 4 | Typography, Primitive/Behavior | Selected un-tinted card drops opaque `bg-popover` for translucent `bg-list-selection`; tinted card has no selection state; `status` omits `text-small tabular-nums`. |
| 2 | `renderer/canvas/canvas-tool-rail.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Settings/Layout, Primitive/Behavior | `role="toolbar"` container uses `rounded-button` without `.squircle-control`. |
| 3 | `renderer/canvas/canvas-zoom-controls.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Settings/Layout, Typography | `role="toolbar"` container uses `rounded-button` without `.squircle-control`; zoom `%` button overrides `size="small"` to `px-2 text-small`. |
| 4 | `renderer/canvas/studio-canvas.css` | Major Drift | Wave 4 | Color/Theme, Primitive/Behavior | Missing `--xy-minimap-mask-background-color` & `--xy-minimap-node-background-color` (breaks dark presets); hardcoded `12%` selection mix instead of `var(--color-list-selection)`. |
| 5 | `renderer/canvas/studio-canvas.tsx` | Minor Drift | Wave 4 | Color/Theme | Renders `<MiniMap>` without theme-aware mask/node props or surface styling (paired with `studio-canvas.css`). |
| 6 | `renderer/canvas/studio-surface.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Motion/Loading | Header padding transition uses literal `duration-300 ease-out` instead of motion tokens. |
| 7 | `renderer/canvas/styles.ts` | Clean | — | Clean | CSS import module only. |
| 8 | `renderer/design/artifact-theme.ts` | Minor Drift | Wave 4 | Color/Theme | Hardcoded dark fallback hexes (`#1e1f22`, `#ececec`, `#a3a3a3`, `#4c9bff`) differ from `THEME_PRESETS` (`aiden.dark`). |
| 9 | `renderer/design/design-canvas-empty.tsx` | Clean | — | Clean | Delegates to shared `EmptyState`. |
| 10 | `renderer/design/design-canvas-region.tsx` | Clean | — | Clean | Uses `bg-background`, `rounded-button bg-control`, `motion-reduce:animate-none`. |
| 11 | `renderer/design/design-canvas.css` | Minor Drift | Wave 4 | Color/Theme | `.design-resize-handle` uses 94% `var(--color-background)` with `border: 0` (low contrast on white/Monochrome light); `main:has(.design-presenting)` `z-index: 75` covers `z-50` portals. |
| 12 | `renderer/design/design-canvas.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Primitive/Behavior | `actions` toolbar wrapper lacks `.squircle-control`; `z-[70]` presentation layer + `main` `z-75` sits above `z-50` portals. |
| 13 | `renderer/design/design-chat-divider.tsx` | Clean | — | Clean | Uses `useResizeHandle` and canonical `bg-separator` / `bg-focus-ring`. |
| 14 | `renderer/design/design-comment-tray.tsx` | Major Drift | Wave 4 | Focus/A11y, Geometry/Squircle, Primitive/Behavior | Row `<button>` uses `outline-none focus-visible:ring-2` (double focus ring vs `styles.css:865`); tray shell lacks `.squircle-control`. |
| 15 | `renderer/design/design-comments-panel.tsx` | Major Drift | Wave 4 | Focus/A11y, Primitive/Behavior | Comment row `<button>` uses `outline-none focus-visible:ring-2` (double focus ring vs `styles.css:865`). |
| 16 | `renderer/design/design-comments.tsx` | Major Drift | Wave 4 | Focus/A11y, Geometry/Squircle, Primitive/Behavior | `CommentPin` `<button>` has double focus ring (`outline` + `ring-2`); `CommentBox` uses `rounded-button shadow-composer` outside `layer-stack.ts` and omits `returnFocus`. |
| 17 | `renderer/design/design-drawing.tsx` | Clean | — | Clean | Uses `.design-draft*` CSS classes mapped to semantic tokens. |
| 18 | `renderer/design/design-expand.tsx` | Clean | — | Clean | Uses shared `Button iconOnly variant="bar" size="small"`. |
| 19 | `renderer/design/design-layout.tsx` | Clean | — | Clean | Pure layout controller + `DesignModeBanner` / `DesignChatDivider` / `DesignCanvasRegion`. |
| 20 | `renderer/design/design-mode-consent.tsx` | Clean | — | Clean | Uses shared `Callout`, `Button`, and semantic text tokens. |
| 21 | `renderer/design/design-present.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Settings/Layout, Typography | `DesignPresentBar` buttons omit `size="small"` (32px vs 28px), use `h-5` separator, title span omits type-step class, wrapper lacks `.squircle-control`; `DesignPresentButton` overrides `px-2 text-small`. |
| 22 | `renderer/design/design-shell.tsx` | Clean | — | Clean | Layout context shell. |
| 23 | `renderer/design/design-side-panel.tsx` | Major Drift | Wave 4 | Focus/A11y, Geometry/Squircle, Typography | Layer button & `<pre>` have double focus rings; `HighlightedCode` uses `rounded-lg` and `text-small` instead of `rounded-card` and `code-font-sized` (`--code-font-size`). |
| 24 | `renderer/design/design-toolbar.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Typography, Primitive/Behavior | `role="toolbar"` wrapper uses `rounded-button` without `.squircle-control`; menu shortcut hints omit `text-small`. |
| 25 | `renderer/design/design-tweaks-panel.tsx` | Major Drift | Wave 4 | Focus/A11y, Color/Theme, Geometry/Squircle | Native `<input type="range">` & `<input type="color">` lose focus outlines completely; 5 controls have double focus rings; `DesignTweaksFloat` uses `rounded-menu` & clips outer focus outline; `VersionChip` delete uses raw `rounded-full` 20px `<button>`; `TweakPad` uses `rounded-lg`. |
| 26 | `renderer/design/nodes/artboard-node.tsx` | Clean | — | Clean | Uses `bg-popover`, `shadow-control`, `designFillVar`, `text-small`. |
| 27 | `renderer/design/nodes/artifact-node.tsx` | Clean | — | Clean | Uses `CanvasNodeChrome`, `readDesignArtifactTheme`, `FrameSkeleton`. |
| 28 | `renderer/design/nodes/canvas-text.tsx` | Clean | — | Clean | User-document text/label editor; uses `text-tertiary` placeholder. |
| 29 | `renderer/design/nodes/connector-node.tsx` | Clean | — | Clean | Uses `designColorVar` and `.design-line*` classes. |
| 30 | `renderer/design/nodes/draw-style.ts` | Clean | — | Clean | Intentional user-document palette mapped to `--text-*` and `--chart-1..7`. |
| 31 | `renderer/design/nodes/file-node.tsx` | Minor Drift | Wave 4 | Color/Theme | `<iframe>` uses `bg-background` even when `frame.dark` sets `colorScheme: "dark"` inside a Light-mode app. |
| 32 | `renderer/design/nodes/format-bar.tsx` | Major Drift | Wave 4 | Color/Theme, Geometry/Squircle, Typography | Mixes 32px (`size="medium"`) and 28px (`size="small"`) buttons in one toolbar; uses `bg-popover` instead of `glass-surface`, `h-5` dividers, missing `.squircle-control`; invalid-link error uses 14px `text-secondary` instead of `text-small text-status-red`. |
| 33 | `renderer/design/nodes/frame-actions.tsx` | Clean | — | Clean | Uses shared `Button` and `DropdownMenu`. |
| 34 | `renderer/design/nodes/frame-parts.tsx` | Minor Drift | Wave 4 | Typography | `MissingFrame` path span omits `text-small`. |
| 35 | `renderer/design/nodes/frame-title.tsx` | Minor Drift | Wave 4 | Token Hygiene | `FrameTitleField` `<input>` omits `Input`'s `hover:border-primary/30` and transition tokens. |
| 36 | `renderer/design/nodes/group-node.tsx` | Clean | — | Clean | Uses `rounded-button bg-control/50` and `bg-list-selection` with no border. |
| 37 | `renderer/design/nodes/image-node.tsx` | Clean | — | Clean | Uses `CanvasNodeChrome`, `FrameActions`, `FrameSkeleton`, `MissingFrame`. |
| 38 | `renderer/design/nodes/layout-guide.tsx` | Clean | — | Clean | Guide overlay using `var(--chart-4)` and `var(--chart-1)`. |
| 39 | `renderer/design/nodes/note-node.tsx` | Clean | — | Clean | Uses `CanvasNodeChrome`, `FormatBar`, `RichTextEditor`, `designFillVar`, `var(--text-primary)`. |
| 40 | `renderer/design/nodes/page-text-bar.tsx` | Major Drift | Wave 4 | Color/Theme, Geometry/Squircle, Typography | Mixes 32px (`size="medium"`) and 28px (`size="small"`) buttons in one toolbar; uses `bg-popover` instead of `glass-surface`, `h-5` dividers, missing `.squircle-control`; invalid-link error uses 14px `text-secondary` instead of `text-small text-status-red`. |
| 41 | `renderer/design/nodes/rich-text-editor.tsx` | Clean | — | Clean | User-document `contentEditable` box; uses `text-tertiary`. |
| 42 | `renderer/design/nodes/rich-text-view.tsx` | Clean | — | Clean | User-document Markdown subset viewer. |
| 43 | `renderer/design/nodes/shape-node.tsx` | Clean | — | Clean | Intentional user-document defaults (`rounded-[8px]` matches `frame.radius ?? 8`); uses `designFillVar`/`designColorVar`/`var(--text-primary)`. |
| 44 | `renderer/design/nodes/stroke-node.tsx` | Clean | — | Clean | User-document freehand/pen SVG using `designColorVar` and `.design-line*`. |
| 45 | `renderer/design/nodes/text-node.tsx` | Clean | — | Clean | User-document text item using `designColorVar` and `var(--text-primary)`. |

### Slice 6: Images Studio, Visual Viewers & Component Sink (`slice-6-images-studio` — 29 UI files: 12 Clean, 15 Minor, 2 Major)

*Detailed line-level citations in phase scratch report `audit-images-studio.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `renderer/component-sink/component-sink.tsx` | Minor Drift | Wave 5 | Token Hygiene | Missing newer Aiden patterns/variants; sticky header uses `shadow-control` (`:187`); raw `<h2>` (`:151, 757`) |
| 2 | `renderer/component-sink/index.tsx` | Clean | — | Clean | Imports `../styles.css`, calls `installInputModality()` |
| 3 | `renderer/images/attempt-badge.tsx` | Clean | — | Clean | Uses shared `<Badge>` and `<Text>` |
| 4 | `renderer/images/consent-sheet.tsx` | Clean | — | Clean | Uses `<Dialog>`, `<Text>`, `rounded-control bg-control` |
| 5 | `renderer/images/editor-context.tsx` | Clean | — | Clean | Context definition only; no styling |
| 6 | `renderer/images/history-panel.tsx` | Minor Drift | Wave 4 | Token Hygiene | Plain-text loading (`:33`); depends on `images.css` footer (`112px` right pad) & `.image-thumb` |
| 7 | `renderer/images/image-library.tsx` | Minor Drift | Wave 4 | Focus/A11y | `px-6` misaligns with `StudioSurface` `px-4`; `overflow-y-auto` without `pt-1` clips row-1 focus ring (`:149`); plain-text loading (`:100`) |
| 8 | `renderer/images/images-home.tsx` | Minor Drift | Wave 4 | Token Hygiene | `px-6` misaligns with `StudioSurface` `px-4` (`:111-123`); raw `<Text role="alert">` (`:112`) |
| 9 | `renderer/images/images-route.tsx` | Clean | — | Clean | Lazy route entry + CSS imports only |
| 10 | `renderer/images/images.css` | Major Drift | Wave 4 | Focus/A11y, Color/Theme, Geometry/Squircle | `@theme inline` `--color-*`/`--radius-*` vars; double focus ring + pointer leak on `::after`; squircle/radius conflicts; clipped filmstrip focus rings; missing viewer placeholder surface; raw `font-weight: 600` |
| 11 | `renderer/images/leave-guard.tsx` | Clean | — | Clean | Uses shared `<AlertDialog>` |
| 12 | `renderer/images/library-grid.tsx` | Minor Drift | Wave 4 | Focus/A11y, Geometry/Squircle | Uses `ContextMenu`/`Text` cleanly; inherits `.image-thumb` squircle mismatch & top-row focus clipping |
| 13 | `renderer/images/library-toolbar.tsx` | Clean | — | Clean | Uses `<Input>` (`bg-input` -> `focus:bg-control`) and `<Select>`, no focus-ring overrides |
| 14 | `renderer/images/model-picker.tsx` | Minor Drift | Wave 4 | Primitive/Behavior | `DropdownMenu` trigger `<Button>` lacks trailing `ChevronDown` affordance (`:63`) |
| 15 | `renderer/images/nodes/generate-image-node.tsx` | Clean | — | Clean | Uses `CanvasNodeChrome`, `Badge`, `Button` |
| 16 | `renderer/images/nodes/image-input-node.tsx` | Clean | — | Clean | Uses `CanvasNodeChrome`, `Text`, `Button` |
| 17 | `renderer/images/nodes/node-frame.tsx` | Clean | — | Clean | Structural width/height wrapper only |
| 18 | `renderer/images/nodes/node-ports.tsx` | Minor Drift | Wave 4 | Geometry/Squircle, Primitive/Behavior | `<Handle role="button" className="image-port">` triggers `styles.css:830` squircle on `10px` circular ports (`:38-70`) |
| 19 | `renderer/images/nodes/output-node.tsx` | Minor Drift | Wave 4 | Color/Theme, Geometry/Squircle | Uses `.image-thumb` and `.image-gallery-placeholder` (inherits `images.css` radius & `--color-control` issues) |
| 20 | `renderer/images/nodes/prompt-node.tsx` | Clean | — | Clean | Uses `CanvasNodeChrome` and `<Textarea density="compact">` without focus-ring overrides |
| 21 | `renderer/images/run-panel.tsx` | Minor Drift | Wave 4 | Focus/A11y, Settings/Layout | No `AidenActivityMark` during running state (`:28-36`); Retry actions use `gap-1` |
| 22 | `renderer/images/side-panel.tsx` | Minor Drift | Wave 4 | Color/Theme, Settings/Layout | Fixed `300px`/`220px` width without `useResizeHandle` or collapse parity with `DesignSidePanel`; relies on `.image-side-panel` `--color-popover`/`--color-separator` |
| 23 | `renderer/images/viewer/image-viewer.tsx` | Clean | — | Clean | Uses `Dialog size="full"`, `Button`, `ViewerStage`, `ViewerPanel` |
| 24 | `renderer/images/viewer/viewer-panel.tsx` | Minor Drift | Wave 4 | Typography, Primitive/Behavior | `<dl>` lacks `text-small` (`:108`); `<p>` prompt lacks `text-regular` (`:37`); `-ml-3` button offset (`:41`); `scrollIntoView` instead of `revealInList` (`:144`) |
| 25 | `renderer/images/viewer/viewer-stage.tsx` | Minor Drift | Wave 4 | Token Hygiene | `.image-viewer-placeholder` has no surface fill (`:141`) |
| 26 | `renderer/images/workflow-editor.tsx` | Major Drift | Wave 4 | Color/Theme, Geometry/Squircle, Settings/Layout | Translucent floating `<Callout color="red">` over dot-grid canvas (`:217`); `variant="transparent"` + `gap-1` on header Undo/Redo & Add-node toolbar (`:159-160, 208-215`); inline text loading (`:132`) |
| 27 | `renderer/images/workflow-grid.tsx` | Minor Drift | Wave 4 | Focus/A11y, Typography | Card title uses `text-strong` without `font-medium` (`:48`); inherits `images.css` card focus/surface issues |
| 28 | `renderer/visual-snapshot/main.tsx` | Minor Drift | Wave 4 | Color/Theme, Motion/Loading | Hardcoded `#f6f7f9` twice (`:29, :50`); omits `data-reduce-motion="true"` on `:root` |
| 29 | `renderer/visual-viewer/main.tsx` | Minor Drift | Wave 4 | Focus/A11y, Color/Theme | Calls `resolveThemeTokens` properly, but omits `installInputModality()` so `:root[data-input-modality="pointer"]` never suppresses tap focus rings |

### Slice 7: Secondary Windows, Root HTML Shells & Extra/Main UI Templates (`slice-7-secondary-windows` — 31 UI files: 13 Clean, 15 Minor, 3 Major)

*Detailed line-level citations in phase scratch report `audit-secondary-windows.md`.*

| # | File | Status | Wave | Drift Category | Primary Notes |
|---:|---|---|---|---|---|
| 1 | `bot-bubbles.html` | Minor Drift | Wave 4 | Color/Theme | `<body class="bg-transparent">` only clears `background-color`, relying on `bot-bubbles.css` to clear `styles.css:532` `background-image` gradient |
| 2 | `component-sink.html` | Minor Drift | Wave 4 | Token Hygiene | Dev-only harness; entry `renderer/component-sink/index.tsx` omits `applyCachedAppearance()` before first paint |
| 3 | `main-window.html` | Clean | — | Clean | Baseline shell; `renderer/main/index.tsx` loads `styles.css` + `bot-bubbles.css` and runs `applyCachedAppearance()` + `installInputModality()` |
| 4 | `main/services/browser/grab-runtime/overlay.ts` | Minor Drift | Wave 4 | Color/Theme, Motion/Loading | **Intentional CSP-isolated host-page overlay:** reads `OverlayAccent` (`bg`/`fg`) from Aiden theme and honors `reducedMotion`; minor drift: fallback `rgba(0, 106, 214, ...)` (L30), hardcoded contrast halos (`rgba(255,255,255,0.72)` / `rgba(0,0,0,0.24)`, L111,142), and literal `70ms ease-out` transition (L116) |
| 5 | `main/services/browser/service.ts` | Clean | — | Clean | **Intentional media matte:** `background:#111` in isolated `data:text/html` PiP preview (`L2260`) is a dark viewport letterbox behind arbitrary web page screenshots |
| 6 | `main/services/design-canvas/bridge-source.ts` | Minor Drift | Wave 4 | Focus/A11y, Primitive/Behavior | **Intentional guest-page isolation:** `NEUTRAL`, `STRONG`, and `EDIT_STYLE` outlines (L197,340-341,351) hardcode neutral grey/white `rgba(...)` so host selection overlays never collide with or leak into guest design tokens; L407 suppresses UA `:focus` outline while editing so `EDIT_STYLE` owns the edit border |
| 7 | `main/services/generative-ui-html.ts` | Minor Drift | Wave 4 | Color/Theme, Typography | `DEFAULT_THEME` (L214-221) keeps legacy fallback hexes (`foreground: "#181817"`, `secondary: "#6b6b68"`, `accent: "#0b7de5"`) vs Aiden light `#3D3F41`/`#535862`/`#006AD6` (while `vars` uses `GENERATIVE_UI_DEFAULT_THEME_VARS`); L690 font fallback uses `ui-sans-serif, system-ui, -apple-system, "Segoe UI"` instead of `"SF Pro Text", "Helvetica Neue"` |
| 8 | `main/services/generative-ui-kit.ts` | Minor Drift | Wave 4 | Focus/A11y, Color/Theme, Geometry/Squircle | Follows squircle buttons, borderless cards/callouts/badges, neutral `--focus-ring`, and no text-input ring; minor drift: `--artifact-secondary` fallback `#6b6b68` (L12), `.aiden-btn[data-variant="destructive"]` uses soft `--status-red-surface`/`#c62828` (L49) instead of `--fill-danger`/`--fill-danger-foreground` (`ui.tsx:134`), `.aiden-btn[data-variant="accent"]` omits `:active` fill & `box-shadow`, and `.aiden-btn:active` uses `transform: translateY(1px)` while `styles.css:2666` gates press translate on `:root[data-reduce-motion="false"]` |
| 9 | `main/services/mcp-oauth-loopback.ts` | Minor Drift | Wave 4 | Color/Theme | Isolated browser tab HTML requires inline CSS, but hardcodes Apple dark-only hexes (`background:#1c1c1e;color:#fff`, `color:#98989d` at L68-70) instead of matching Aiden's light/dark palette (`#F6F7F9`/`#3D3F41` & `#181B21`/`#D1D4DA`) with `@media (prefers-color-scheme: dark)` |
| 10 | `main/services/visual-snapshot-main.ts` | Minor Drift | Wave 4 | Color/Theme | **Intentional default-light capture** (`L37,42`), but `LIGHT_THEME` (`foreground: "#181817"`, `secondary: "#6b6b68"`, `accent: "#0b7de5"`) lags `THEME_PRESETS[0].light` (`#3D3F41`, `#535862`, `#006AD6`) |
| 11 | `main/services/visual-viewer-document.ts` | Clean | — | Clean | Validates `scheme` + `preset` against `THEME_PRESETS`, sets `data-color-scheme` and `<meta name="color-scheme">`, inlines compiled `bundle.style` with zero hardcoded colors |
| 12 | `pill.html` | Clean | — | Clean | Entry `pill/main.tsx` adds `.aiden-pill-window` synchronously, clearing `background: none; background-color: transparent;` (`styles.css:2629`) |
| 13 | `quick-chat.html` | Minor Drift | Wave 4 | Color/Theme | `<body class="bg-transparent">` only clears `background-color`, relying on `quick-chat.css` to clear `styles.css:532` `background-image` gradient |
| 14 | `renderer/bot-bubbles/bot-bubble-heads.tsx` | Minor Drift | Wave 4 | Primitive/Behavior | DOM sniff `document.querySelector('[role="menu"]')` at lines 204, 484 instead of `hasOpenLayer()` |
| 15 | `renderer/bot-bubbles/bot-bubble-mini-chat.tsx` | Clean | — | Clean | Uses `Button`, `Callout`, `Text`, `useLayer`, semantic tokens, `motion-safe:animate-pulse` |
| 16 | `renderer/bot-bubbles/bot-bubbles.css` | Minor Drift | Wave 4 | Focus/A11y, Motion/Loading | Overridden `outline-offset: 3px`, `reduce-motion` `150ms` / ungated `.bot-bubble-ring`, local `--ease-bot-bubble-spring` / `--motion-bot-bubble-duration`, literal `140ms`, duplicate textarea focus reset |
| 17 | `renderer/bot-bubbles/main.tsx` | Minor Drift | Wave 4 | Primitive/Behavior | `<TooltipProvider delayDuration={350}>` overrides `300ms` default (`docs/design-guide.md:380`) |
| 18 | `renderer/bot-bubbles/overlay-app.tsx` | Clean | — | Clean | Web Animations read `--motion-easing`/`--motion-large-easing`, respect `prefersReducedMotion()`, use `bg-popover` |
| 19 | `renderer/bot-bubbles/window-host.tsx` | Clean | — | Clean | Pure host wrapper; no styling |
| 20 | `renderer/lib/use-reduce-motion.ts` | Clean | — | Clean | Strictly uses `APPEARANCE_CHANGE_EVENT` + `prefersReducedMotion()` (`docs/design-guide.md:167-170`) |
| 21 | `renderer/pill/live-transcript-tail.tsx` | Clean | — | Clean | Uses `text-small`, `text-primary`, `text-tertiary`, alpha mask `#000` |
| 22 | `renderer/pill/main.tsx` | Clean | — | Clean | Imports `../styles.css`, adds `.aiden-pill-window`, calls `applyCachedAppearance()` & `installInputModality()` |
| 23 | `renderer/pill/pill-app.tsx` | Major Drift | Wave 4 | Focus/A11y, Geometry/Squircle, Typography | Raw `<button>`s with `rounded-full`/`rounded-control` overridden by squircle, `size-5` targets, missing Retry hover/active/focus fills, literal `duration-150 ease-out`, `text-small-strong` missing `font-medium`, unguarded `animate-pulse` |
| 24 | `renderer/pill/pill-copied-notice.tsx` | Minor Drift | Wave 4 | Typography | `text-small-strong` missing `font-medium` (lines 31, 41) + `leading-tight` override on line 41 |
| 25 | `renderer/quick-chat/floating-chat-app.tsx` | Major Drift | Wave 4 | Color/Theme, Geometry/Squircle, Settings/Layout | Raw `text-xs`, `rounded-lg`, `border-separator/60`, `hover:brightness-95 dark:hover:brightness-110`, `bg-control/70`, conflicting `text-small` + `text-mini`, shrunk Clear button `h-6 px-1.5 text-xs` |
| 26 | `renderer/quick-chat/floating-composer.tsx` | Major Drift | Wave 4 | Color/Theme, Geometry/Squircle, Typography | Raw `<textarea>` with `text-sm leading-6` & `placeholder:text-tertiary`, `text-xs` & `rounded-lg` attachments, tiny raw remove `<button>`, `text-xs` target chip, `variant="filled" text-status-red` recording mic, `px-3.5 py-3 transition-colors` |
| 27 | `renderer/quick-chat/main.tsx` | Minor Drift | Wave 4 | Primitive/Behavior | `<TooltipProvider delayDuration={350}>` overrides `300ms` default (`docs/design-guide.md:380`) |
| 28 | `renderer/quick-chat/quick-chat.css` | Minor Drift | Wave 4 | Focus/A11y | Duplicates `.qc-textarea:focus-visible { outline: none }` from `styles.css:851` |
| 29 | `renderer/shared/activity-marks.ts` | Clean | — | Clean | Pure enum matching `docs/activity-marks.md`; no styling |
| 30 | `renderer/shared/bot-sprite.ts` | Clean | — | Clean | **Intentional sprite art:** 49 hex values in `BOT_SPRITE_SHADES` + `BOT_SPRITE_SMALL_GLINT_HEX` (`#FFFFFF`) are cross-platform character art shared with iOS/Android (`protocol/aiden-remote/v1/fixtures/contract.json`), not UI theme tokens |
| 31 | `visual-snapshot.html` | Clean | — | Clean | Intentional offscreen default-light shell (no preload/IPC); note its entry `renderer/visual-snapshot/main.tsx:29,50` hardcodes `#f6f7f9` instead of `var(--theme-canvas)` |
