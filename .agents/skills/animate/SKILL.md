---
name: animate
description: Build desktop UI animations from scratch in Aiden Agent using pure CSS, @starting-style, WAAPI, Radix UI, and Aiden's motion tokens — making decisions in the order that determines whether motion feels right (should it animate at all, purpose, cheapest tool, compositor properties, token curve and duration, interruption and exit, and Reduce Motion). Use when asked to animate something, add motion, make a component feel responsive, or build a transition. For critiquing existing motion use review-animations; for removing noisy motion use remove-animations; for frame-budget debugging use animation-performance.
---

# Building Animations in Aiden Agent

A construction skill for Aiden's Electron + React + Tailwind v4 + Radix UI desktop app (`DESIGN.md` §9). Turn a motion request into an implementation that uses Aiden's existing tokens and primitives, passes `npm run check:aiden-rules` (`literal-motion`), and survives `review-animations` on the first try.

## Operating Posture

Two failure modes — the first is worse:

1. **Animating something that should stay instant.** The frequency gate below exists to produce zero lines of motion when instant state is better. That is a win, not a dodge.
2. **Animating the right thing with the wrong ingredients** — `ease-in` on an entrance, `scale(0)`, keyframes on a rapid toggle, literal `cubic-bezier(...)` that fails CI `literal-motion`, or missing `:root[data-reduce-motion]` gating.

Make the call, state the reasoning in one line, and write the code. Do not present motion options as a menu.

## Hard Rules

1. **Run the sequence in order.** Steps 1 and 2 gate everything. Never reach for a curve before deciding whether the element should animate at all.
2. **Never write literal `cubic-bezier(...)` outside token definitions.** `scripts/check-aiden-rules.mjs` (`literal-motion`) rejects literal curves. Always use Aiden's tokens in `renderer/styles.css` (`--motion-duration`, `--motion-easing` / `ease-standard`, `--motion-large-duration`, `--motion-large-easing` / `ease-emphasized`, `--motion-decelerate-easing`).
3. **Never add `motion` / `framer-motion`, `@base-ui/react`, or `vaul`.** Aiden desktop ships pure CSS, `@starting-style`, Web Animations API (`element.animate()`), `radix-ui`, `sonner`, `usePresence()`, and `ToolbarPresence`.
4. **Reduce Motion and pointer gating ship with the animation**, never as a follow-up. Gate on `:root[data-reduce-motion="false"|"true"]`, Tailwind `motion-safe:`/`motion-reduce:`, `prefersReducedMotion()`, or `useReduceMotion()` — never `@media (prefers-reduced-motion)` alone.
5. **Cheapest tool that works.** Reuse `renderer/components/ui.tsx` and `renderer/components/ui-primitives.tsx` before authoring custom overlays, dialogs, disclosures, or toasts.

## The Build Sequence

### 1. Should this animate at all?

| Frequency | Decision |
| --- | --- |
| 100+ times/day (keyboard shortcuts, `Cmd+K` command palette, chat switching, tab selection) | **No animation. Ever.** Stop here. |
| Tens of times/day (hover states, Settings rows, sidebar navigation, composer menus) | Near-imperceptible only — subtle fill/opacity transition or instant |
| Occasional (dialogs, sheets, Quick View cards, disclosures, toasts) | Standard Aiden token animation |
| Rare / first-time (onboarding art, first-run reveals, completion states) | The delight budget lives here |

**Keyboard-initiated actions are a disqualifier.** Instant response beats decorative motion on high-frequency desktop controls. Also never add `Loader2 animate-spin` on initial data reads — render cache-first data, shaped skeletons, or `AidenActivityMark` for live agent activity.

If the request fails this gate, say so plainly and offer the non-motion alternative (instant state change, static affordance, or fill shift).

### 2. Name the purpose

Pick one before writing code:

- **Feedback** — confirming the interface heard a press or action
- **Spatial consistency** — showing which trigger or panel an element came from
- **State indication** — making a state change legible without jumping
- **Preventing a jarring change** — bridging content that would otherwise teleport (e.g., `ToolbarPresence` widening a header slot mid-chat)
- **Explanation** — demonstrating how a feature works (onboarding only)
- **Delight** — allowed *only* at the rare/first-time tier

If you cannot name the purpose, stop. Data the user is actively reading or acting on (transcripts, diffs, logs, metrics) must not move for style.

### 3. Pick the cheapest tool in Aiden's stack

Walk down; stop at the first row that fits.

| Need | Aiden Tool |
| --- | --- |
| Hover, press, fill, toggle, disclosure chevron, class/attribute state change | **CSS transition** (`transition-colors`, `transition-transform`, etc. using default `--motion-duration` / `--motion-easing`) |
| Entry animation on mount without JS state | **CSS `@starting-style`** |
| Predetermined entrance/loop that must stay smooth under Electron main-thread load | **CSS `@keyframes`** gated under `:root[data-reduce-motion="false"]` (compositor properties only) |
| Keeping an element mounted while a CSS exit animation finishes | **`usePresence(present, ref)`** (`renderer/lib/use-presence.ts`) + `data-presence="visible"\|"exiting"` |
| Header/toolbar control appearing or disappearing mid-chat (instant on chat switch) | **`ToolbarPresence`** + `ToolbarPresenceScopeContext` (`renderer/components/toolbar-presence.tsx`) |
| Programmatic, interruptible, or physics-driven motion with CSS-grade performance | **Web Animations API (`element.animate()`)** + `prefersReducedMotion()` |
| Dialogs, popovers, menus, selects, tooltips, toasts, disclosures | **Shared primitives** in `renderer/components/ui.tsx` & `ui-primitives.tsx` (`radix-ui` + `sonner`) |

### 4. Pick the properties

- **`transform` (or individual `translate`/`scale`/`rotate`), `opacity`, and `clip-path` only.** They stay on the compositor and skip layout/paint. Avoid animating `width`, `height`, `margin`, `padding`, `top`, `left`, `box-shadow`, or `backdrop-filter`. (For accordions/disclosures where `height` or `grid-template-rows` is unavoidable, keep it at `--motion-duration` or use `SettingsDisclosure` / `Disclosure`.)
- **Never `scale(0)`.** Start popups/cards from `scale(var(--motion-popup-scale))` (`0.96`) + `opacity: 0`.
- **`transform-origin` at the trigger** for Radix popovers, dropdowns, selects, and tooltips:
  - `var(--radix-popover-content-transform-origin)`
  - `var(--radix-dropdown-menu-content-transform-origin)`
  - `var(--radix-select-content-transform-origin)`
  - `var(--radix-tooltip-content-transform-origin)`
  - **Dialogs (`Dialog`, `AlertDialog`) are exempt** — centered overlays use `transform-origin: center`.
- **Use percentages in `translate()`** (`translateY(100%)`) so movement scales with the element's own size rather than hardcoded pixels.
- **Never drive a child's transform through a CSS variable on a parent container** during drag/pointer updates — set `element.style.transform` directly so styles do not recalculate across every descendant.
- **Pause continuous loops offscreen or in hidden windows** via `observeOffscreen` and `:root[data-document-hidden]` (see `renderer/styles.css` `.agent-thinking-shimmer` and `animation-performance`).

### 5. Use Aiden's motion tokens

All tokens live in `renderer/styles.css:312-335` (`DESIGN.md` §9.1). Bare Tailwind `transition-*` utilities already inherit `--motion-duration` (`200ms`) and `--motion-easing`.

| Role | CSS Custom Property | Tailwind Utility | Value | Use For |
| --- | --- | --- | --- | --- |
| Small motion | `--motion-duration` + `--motion-easing` | `duration-(--motion-duration) ease-standard` | `200ms` + standard ease-out | Controls, toggles, popovers, menus, tooltips, row hover |
| Large motion | `--motion-large-duration` + `--motion-large-easing` | `duration-(--motion-large-duration) ease-emphasized` | `360ms` + emphasized ease-out | Panels, drawers, Quick View card entry, sheets, disclosures |
| Decelerate entrance | `--motion-decelerate-easing` | `ease-(--motion-decelerate-easing)` | strong decelerate | Hover lifts, quick entrances, dialog/popover arrival |
| Popup start scale | `--motion-popup-scale` | — | `0.96` | Popovers, menus, banners, floating cards |
| Button press settle | `--motion-press-distance` | — | `1px` | Global `[data-slot="button"]:active` 1px vertical settle (`styles.css:2666`); opt-in `<Button pressFeedback>` adds `scale: 0.96` for deliberate CTAs |

**Curve & duration discipline:**
- **Never use `ease-in` on UI entrances** — it delays the moment the user is watching. Prefer `--motion-easing` or `--motion-decelerate-easing`.
- **Keep standard UI transitions at `--motion-duration` (`200ms`); reserve `--motion-large-duration` (`360ms`) for large panels, drawers, and sheets.** Never invent arbitrary `duration-150` or `ease-out` overrides when the default token fits.
- **Linear** (`linear`) is only for continuous progress indicators (e.g., hold-to-confirm fill, determinate progress).
- **For WAAPI (`element.animate()`):** Read Aiden's computed tokens (`getComputedStyle(document.documentElement).getPropertyValue("--motion-easing").trim()`) instead of hardcoding a `cubic-bezier(...)` string.

### 6. Interruption and exit

- **CSS transitions, not keyframes, for rapid/retriggerable state changes** (toggles, tabs, hover states, status badges). Transitions retarget smoothly from the in-flight value; keyframes snap back to 0%.
- **Use `usePresence(present, ref)` for unmounting exits** — never `setTimeout` unmount timers. `usePresence` flushes styles, awaits `element.getAnimations()`, cancels cleanly if `present` flips back to `true`, and unmounts before next paint under Reduce Motion.
- **Exit along the entry path.** A drawer or banner that enters from the bottom exits toward the bottom.
- **Asymmetric timing for deliberate holds.** Slow linear fill while holding (`2s linear`), snappy `--motion-duration` `--motion-easing` snap-back on release.

### 7. Reduce Motion and pointer gating

Always ship both with the animation:

- **CSS gating:** Scope keyframe animations and transform motion under `:root[data-reduce-motion="false"]` or Tailwind `motion-safe:` (redefined in `renderer/styles.css:4-5` to match `data-reduce-motion`). Under `data-reduce-motion="true"`, Aiden resolves `--motion-duration` and `--motion-large-duration` to `0ms` and collapses animations to `0.001ms` so `transitionend` / `usePresence` still settle.
- **TS/JS gating:** Check `prefersReducedMotion()` (`renderer/lib/appearance-runtime.ts`) in imperative handlers/WAAPI, or `useReduceMotion()` (`renderer/lib/use-reduce-motion.ts`) in React components.
- **Hover gating:** Wrap hover-only transform/lift animations in `@media (hover: hover) and (pointer: fine)` so touch/pen inputs never stick on hover.

```css
:root[data-reduce-motion="false"] .my-panel[data-presence="visible"] {
  animation: my-panel-in var(--motion-large-duration) var(--motion-large-easing) both;
}

@media (hover: hover) and (pointer: fine) {
  :root[data-reduce-motion="false"] .my-card:hover {
    transform: translateY(-1px);
  }
}
```

## Recipes

For ready-to-adapt Aiden implementations (button press, Radix popover/menu/tooltip/dialog, `usePresence` & `ToolbarPresence`, sheet/drawer, Sonner toast, disclosure, stagger, hold-to-confirm, tab clip-path indicator, pointer drag, crossfade blur mask, and WAAPI), see [RECIPES.md](RECIPES.md). Start from the matching recipe rather than a blank file.

## Never Ship

Self-check before finishing (every row is a block in `review-animations` or `npm run check:aiden-rules`):

| Never | Instead |
| --- | --- |
| `transition: all` / `transition-all` | Name exact properties (`transition-colors`, `transition-[transform,opacity]`) |
| Literal `cubic-bezier(...)` in component/feature CSS or JS | Aiden tokens (`--motion-easing`, `--motion-large-easing`, `--motion-decelerate-easing`, `ease-standard`, `ease-emphasized`) |
| `@media (prefers-reduced-motion)` alone | `:root[data-reduce-motion="false"\|"true"]`, `motion-safe:`/`motion-reduce:`, `prefersReducedMotion()`, `useReduceMotion()` |
| `transform: scale(0)` entrance | `scale(var(--motion-popup-scale))` (`0.96`) + `opacity: 0` |
| Global `:active { transform: scale(0.97) }` on buttons | Rely on Aiden's global 1px `--motion-press-distance` (`Button`), or opt into `<Button pressFeedback>` (`scale: 0.96`) for deliberate CTAs |
| `ease-in` on UI entrances | `--motion-easing` (`ease-standard`) or `--motion-decelerate-easing` |
| Animation on a 100+/day or keyboard-shortcut action | Instant state change |
| `transform-origin: center` on a trigger-anchored popover/menu/tooltip | `var(--radix-*-content-transform-origin)` (modals exempt) |
| Keyframes on rapidly toggled controls | CSS transitions |
| `setTimeout` unmount timers for exit animations | `usePresence(present, ref)` or `ToolbarPresence` |
| Animating `width`/`height`/`margin`/`padding`/`top`/`left` on hot paths | `transform` / `opacity` / `clip-path` |
| `Loader2 animate-spin` on data reads or without `motion-reduce:animate-none` | Cache-first render, shaped `Skeleton`, or `AidenActivityMark` |
| Importing `motion/react`, `@base-ui/react`, or `vaul` | Pure CSS, `@starting-style`, WAAPI, `radix-ui`, `sonner` |

## Output

Write the code and run `npm run check:aiden-rules` (plus `npm run type-check` if TSX changed). Then report in a few brief lines:

- **Gate result** — frequency tier and named purpose (or why motion was skipped).
- **Ingredients** — tool, properties, Aiden tokens used, and Reduce Motion wiring.
- **Feel-check** — anything that requires visual inspection in Electron (2–5× slow-down in DevTools Animation Inspector, Light/Dark/Monochrome Dark, and Reduce Motion `On`).
