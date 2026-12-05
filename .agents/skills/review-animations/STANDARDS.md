# Aiden Animation Standards Reference

Precise tokens, budgets, Radix origins, presence APIs, and compositor rules for reviewing motion in Aiden Agent desktop (`DESIGN.md` §9, `renderer/styles.css`, `scripts/check-aiden-rules.mjs`). Cite these directly in review findings instead of approximating.

## Should it animate? (Frequency table)

| Frequency | Decision | Aiden Examples |
| --- | --- | --- |
| 100+ times/day (keyboard shortcuts, command palette, chat switches) | **No animation. Ever.** | Command palette open/close, switching chats in sidebar (`ToolbarPresence` snaps on scope change), keyboard list focus moves |
| Tens of times/day (hover states, Settings rows, composer chips) | Remove or minimal color/opacity only (`--motion-duration`) | Sidebar row hover, Settings row hover, tab switches |
| Occasional (dialogs, popovers, drawers, toasts, mid-chat controls) | Standard Aiden motion | `Dialog`, `Popover`, `DropdownMenu`, `Select`, `ToolbarPresence`, Quick View cards, Sonner toasts |
| Rare / first-time (onboarding art, arrival highlights) | Restrained delight (still paused offscreen & under Reduce Motion) | `onboarding-art` (`oa-anim-*`), `[data-approval-arrival]`, `.image-scan` arrival |

**Never animate keyboard-initiated actions or chat switches.** High-frequency switches must land immediately so the workbench feels direct and connected.

Valid purposes for motion: spatial consistency, state indication, explanation, feedback, preventing a jarring shift. "It looks cool" on a routinely seen element is never valid.

## Aiden Motion Tokens & Easing (`renderer/styles.css:310-335`)

Aiden forbids literal `cubic-bezier(...)` in component CSS/TSX outside `--motion-*` / `--ease-*` definitions (`scripts/check-aiden-rules.mjs` `literal-motion`). Always map motion to the existing token vocabulary:

```css
/* Defined in renderer/styles.css:328-335 */
--motion-duration: 200ms;                          /* controls, menus, popovers, toggles */
--motion-easing: cubic-bezier(0.16, 1, 0.3, 1);    /* Tailwind: ease-standard */
--motion-large-duration: 360ms;                    /* panels, drawers, disclosures, Quick View entry */
--motion-large-easing: cubic-bezier(0.22, 1, 0.36, 1); /* Tailwind: ease-emphasized */
--motion-decelerate-easing: cubic-bezier(0, 0, 0.2, 1); /* hover lifts, tooltips, quick entrances */
--motion-popup-scale: 0.96;                        /* popup/floating surface start scale */
--motion-press-distance: 1px;                      /* shared button :active vertical settle */
```

Tailwind utilities (`@theme inline` in `renderer/styles.css:310-313`):
- Small UI transitions: `duration-(--motion-duration) ease-standard`
- Large panel/drawer/disclosure transitions: `duration-(--motion-large-duration) ease-emphasized`
- Default Tailwind `transition-*` inherits `--default-transition-duration: var(--motion-duration)` and `--default-transition-timing-function: var(--motion-easing)`.

### Easing decision order & `ease-in` exit policy
- **Entering or exiting UI** → `var(--motion-easing)` (`ease-standard`) or `var(--motion-decelerate-easing)` (starts fast, settles cleanly).
- **Large panel / drawer movement** → `var(--motion-large-easing)` (`ease-emphasized`).
- **Hover / color / opacity micro-changes** → `var(--motion-easing)` (`ease-standard`) or `ease-out`.
- **Constant progress / hold fills** → `linear`.
- **Sonner toasts** → keep Sonner's `400ms ease` (cohesive with its stacking physics).
- **`ease-in` policy (reconciled with Aiden's `renderer/styles.css`):**
  - **Block** `ease-in` on any **entrance**, **interactive transition**, **newly introduced exit**, or **exit `> 120ms`** (for example `renderer/styles.css:1935` `180ms ease-in`).
  - **Documented legacy carve-out:** `renderer/styles.css` currently has 6 short `100–120ms ease-in` exits (`:1708` slash palette 100ms, `:1768` dialog 120ms, `:1774` overlay 120ms, `:1780` popover 100ms, `:1794` quick-view 120ms, `:1815` app-update banner 120ms). Do not block unrelated PRs on untouched legacy lines; when modifying those rules or adding new exits, migrate to `var(--motion-easing)` / `ease-out`.

## Duration Budgets

| Element | Aiden Budget | Token / Notes |
| --- | --- | --- |
| Button press settle | Instant / `<= 160ms` | `translate: 0 var(--motion-press-distance)` (`1px`); opt-in `pressFeedback` `scale: 0.96` |
| Tooltips, small popovers, menus, selects | `125–200ms` | `var(--motion-duration)` (`200ms`); root `TooltipProvider` uses `delayDuration={300}`, `skipDelayDuration={400}` |
| Inline exits (popovers, banners, palettes) | `100–150ms` | Faster exit than entrance; zero under Reduce Motion |
| Dialogs | Quick entrance (`10ms`–`200ms`) | `Dialog` uses crisp entrance; avoid sluggish `> 250ms` modal opens |
| Panels, drawers, disclosures, Quick View card entry | `200–360ms` | `var(--motion-large-duration)` (`360ms`) + `ease-emphasized` |
| Sonner toasts | `400ms` | Sonner default (`ease`) |
| Onboarding art / arrival highlights | Longer allowed | Must pause offscreen (`observeOffscreen`) and on `:root[data-document-hidden]` |

**Rule:** Routine UI animations stay `<= 200ms` (hard ceiling `< 300ms`). Flag raw `duration-150`, `duration-300`, or arbitrary durations when `--motion-duration` / `--motion-large-duration` applies.

## Physicality, Origins & Button Press

- **Never `scale(0)`.** Floating surfaces start from `scale(var(--motion-popup-scale))` (`0.96`) + `opacity: 0`.
- **Origin-aware Radix popovers/menus.** Anchor scaling to the trigger using Radix's computed origin custom properties (already wired in `renderer/components/ui.tsx`):
  ```tsx
  // Popover, DropdownMenu, ContextMenu, Select, HoverCard, Tooltip
  "origin-[var(--radix-popover-content-transform-origin)]"
  "origin-[var(--radix-dropdown-menu-content-transform-origin)]"
  "origin-[var(--radix-context-menu-content-transform-origin)]"
  "origin-[var(--radix-select-content-transform-origin)]"
  "origin-[var(--radix-hover-card-content-transform-origin)]"
  "origin-[var(--radix-tooltip-content-transform-origin)]"
  ```
  Centered modals (`Dialog`, `AlertDialog`) are exempt and keep `transform-origin: center`.
- **Button press feedback (Aiden contract, `renderer/styles.css:2666-2668`):**
  - Every `[data-slot="button"]:active:not(:disabled)` automatically settles downward by `translate: 0 var(--motion-press-distance)` (`1px`) when `:root[data-reduce-motion="false"]`.
  - Deliberate CTAs may opt into `<Button pressFeedback>` (`.button-press-feedback:active:not(:disabled) { scale: 0.96; }`).
  - Do **not** recommend global `scale(0.97)` on all buttons — it conflicts with Aiden's 1px settle design language.

## Interruptibility, `@starting-style` & Exit Lifecycle

Aiden desktop does **not** install `motion/react`, `@base-ui/react`, or `vaul`. Build interruptible motion with CSS transitions, `@starting-style`, WAAPI, and Aiden's presence utilities:

- **CSS transitions beat keyframes for rapidly toggled states:** Transitions retarget smoothly from their current computed value when interrupted; keyframes jump back to `0%`.
- **Pure-CSS entry with `@starting-style`** (used by `.streaming-reveal` and `.reasoning-body` in `renderer/styles.css:1858-1880`):
  ```css
  :root[data-reduce-motion="false"] .panel {
    opacity: 1;
    transform: translateY(0) scale(1);
    transition:
      opacity var(--motion-duration) var(--motion-easing),
      transform var(--motion-duration) var(--motion-easing);
    @starting-style {
      opacity: 0;
      transform: translateY(4px) scale(var(--motion-popup-scale));
    }
  }
  ```
- **Mount-retained exits via `usePresence(present, ref)` (`renderer/lib/use-presence.ts`):** Keeps an element mounted until `element.getAnimations()` settle (or drops immediately under `prefersReducedMotion()`), and cancels cleanly if `present` becomes `true` again. Never replace it with hardcoded `setTimeout` unmount timers.
- **Header controls via `ToolbarPresence` (`renderer/components/toolbar-presence.tsx`):** Animates controls entering/exiting mid-chat while snapping immediately on first render, chat scope switches (`ToolbarPresenceScopeContext`), or Reduce Motion — and hands keyboard focus to a neighboring control before setting `inert`.
- **WAAPI (`element.animate(...)`) for dynamic JS-driven motion:** Runs on the compositor thread, is interruptible (`animation.cancel()` / `animation.finish()`), and requires zero external libraries. Read token values from `getComputedStyle(document.documentElement)` instead of hardcoding `cubic-bezier(...)` strings (otherwise `check-aiden-rules` `literal-motion` will fail unless explicitly waived).

## Asymmetric Timing

Slow where the user is deciding; fast where the system responds (e.g., hold-to-open mode menu in `.busy-send-button [data-holding]`, `renderer/styles.css:2670-2690`):
- Deliberate press/hold phase: linear fill matching hold threshold.
- Release / cancel / system response: crisp `var(--motion-duration) var(--motion-easing)`.

## Performance & Compositor Safety (Electron Hot Paths)

- **GPU-only properties:** Animate `transform` (`translate`, `scale`, `rotate`), `opacity`, and `clip-path`. Avoid animating `width`, `height`, `top`, `left`, `margin`, `padding`, `border-width`, or `box-shadow` on hot paths (streaming chat transcripts, sidebars, drawers, Bot bubbles, Design/Images Studio canvases).
- **Documented layout exception:** CSS Grid `grid-template-rows: 0fr → 1fr` on isolated disclosure containers (`.reasoning-body`, `.toolbar-presence`), where height is intrinsic and not driving long-list reflow every frame.
- **Never `transition-all` / `transition: all`:** Always enumerate exact properties (`transition-[background-color,color]`, `transition-[transform,opacity]`).
- **No ancestor CSS-variable transform storms:** Do not update a `--drag-y` custom property on a parent container every `pointermove` frame to move a child (forces style recalc on the whole subtree). Write `element.style.transform` directly on the moving element.
- **No React state per animation frame:** Never drive `requestAnimationFrame` loops through `setState` for smooth motion; use CSS transitions, WAAPI, or direct ref mutations.
- **Pause continuous loops offscreen and when hidden:** Every infinite animation (`.agent-thinking-shimmer`, `.aiden-mark`, `.bot-avatar`, `.image-scan`, `.oa-tile`) must pause via `observeOffscreen` (`renderer/lib/offscreen-pause.ts` setting `[data-offscreen]`) and `:root[data-document-hidden]` (`animation-play-state: paused !important`).
- **Restrained `will-change` and `backdrop-filter`:** Apply `will-change: transform` only to actively animating layers (not static lists), and avoid animating `backdrop-filter` radius or stacking nested blurs over scrolling transcripts.
- **No `Loader2` / `LoaderCircle` `animate-spin` on reads:** Use `AidenActivityMark` (transform-only SVG mark that freezes on its still pose under Reduce Motion) or shaped skeletons (`docs/design-guide.md`).

## Gestures, Drag & `clip-path`

Applies to Aiden's pointer surfaces (`bot-bubbles`, `device-mini-player`, `browser-floating-frame`, `usePointerReorder`, `useResizeHandle`, `studio-canvas`):
- **Pointer capture:** Call `setPointerCapture` on drag start so drags survive leaving element bounds.
- **Multi-pointer guard:** Ignore secondary pointers once a drag is active.
- **Velocity-aware dismissal / snap:** Consider release velocity (`Math.abs(distance) / elapsedMs`, ~`0.11px/ms` flick threshold) rather than requiring extreme drag distance alone.
- **Percentage translations & `clip-path`:** Prefer `translateY(100%)` over hardcoded pixel heights, and `clip-path: inset(...)` for GPU-friendly wipes, reveals, and hold-progress overlays.

## Crossfades & Stagger

- **Masking awkward crossfades:** Only when two overlapping states read as double imagery despite clean timing, a very light `filter: blur(2px)` (always `< 20px`, never over large layers) can bridge the swap.
- **Stagger:** Use only on occasional/rare group entrances (e.g. onboarding art `oa-anim-*`), keeping delays short (`30–80ms`, non-uniform, never blocking pointer or keyboard interaction).

## Reduce Motion & Accessibility (Aiden Contract)

Aiden owns Reduce Motion via `<html data-reduce-motion="true"|"false">` (`renderer/lib/appearance-runtime.ts`), folding in OS `prefers-reduced-motion` **only** when the in-app setting is `System`:

- **CSS gating:** Always gate animations under `:root[data-reduce-motion="false"]` / `:root[data-reduce-motion="true"]` or Tailwind's redefined `motion-safe:` / `motion-reduce:` variants (`renderer/styles.css:4-5`). **Never** rely on `@media (prefers-reduced-motion: reduce)` alone.
- **Zero-duration behavior (`renderer/styles.css:589-601`):** Under `:root[data-reduce-motion="true"]`, `--motion-duration` and `--motion-large-duration` resolve to `0ms`, and transitions/animations collapse to `0.001ms` so `transitionend` / `animationend` still fire. Documented exceptions: `.aiden-mark` freezes on its still pose; `.image-scan-result` keeps a 260ms opacity fade.
- **JS/React gating:** Use `prefersReducedMotion()` (`renderer/lib/appearance-runtime.ts`) or `useReduceMotion()` (`renderer/lib/use-reduce-motion.ts`).
- **Focus integrity during motion:** Never drop focus onto `document.body` when a control animates out (`ToolbarPresence` hands focus to a neighbor before setting `inert`), and never clip outward `2px` focus rings (`outline-offset: var(--keyboard-focus-offset, 2px)`) with `overflow-hidden` on an animated wrapper.
- **Hover gating:** Where hover transforms could trigger on non-hover/touch pointers, gate with `@media (hover: hover) and (pointer: fine)`.

## Verification & Debugging Checklist

When reviewing motion feel or recommending verification:
1. Run `npm run check:aiden-rules` (`literal-motion`, `text-input-focus-ring`, `no-brain-icon`, `no-dialog-dom-sniff`).
2. Test with in-app **Reduce Motion = On** AND **Off** (not just OS settings), verifying elements land cleanly with no lingering `opacity: 0` or stuck `exiting` DOM nodes.
3. Inspect in Chrome/Electron DevTools **Animations** panel at 25% speed to catch origin drift, unsynchronized properties, or layout thrashing.
4. Interrupt rapidly (double-toggle, open-then-Escape, switch chats mid-animation) to confirm smooth retargeting or clean cancellation.
