# Aiden Animation Recipes

Ready-to-adapt implementations for Aiden Agent's actual desktop stack: pure CSS, `@starting-style`, Web Animations API, `radix-ui`, `sonner`, `usePresence()`, and `ToolbarPresence`.

All durations and curves reference Aiden's `:root` tokens in `renderer/styles.css` (`--motion-duration: 200ms`, `--motion-easing`, `--motion-large-duration: 360ms`, `--motion-large-easing`, `--motion-decelerate-easing`, `--motion-popup-scale: 0.96`, `--motion-press-distance: 1px`). Never paste literal `cubic-bezier(...)` strings into component or feature CSS (`npm run check:aiden-rules` enforces `literal-motion`).

---

## Button press

Use `<Button>` from `renderer/components/ui.tsx`. Aiden already applies a global 1px downward settle on press (`renderer/styles.css:2666`):

```css
/* Already global — do not re-implement on individual buttons */
:root[data-reduce-motion="false"] [data-slot="button"]:active:not(:disabled):not([class*="translate-"]) {
  translate: 0 var(--motion-press-distance); /* 1px */
}
```

For deliberate, low-frequency CTAs that benefit from tactile compression, opt into `pressFeedback` (`scale: 0.96` on `:active`) rather than writing custom `active:scale-95`/`scale(0.97)`:

```tsx
<Button variant="accent" pressFeedback onClick={onConfirm}>
  Publish release
</Button>
```

---

## Radix popover, dropdown menu, and select

Prefer shared `Popover`, `DropdownMenu`, `ContextMenu`, and `Select` in `renderer/components/ui.tsx`. When authoring a custom Radix trigger-anchored surface, anchor `transform-origin` to Radix's computed trigger origin and start from `--motion-popup-scale` (`0.96`):

```css
.my-popover-content {
  transform-origin: var(--radix-popover-content-transform-origin);
  /* For menus/selects use:
     var(--radix-dropdown-menu-content-transform-origin)
     var(--radix-select-content-transform-origin) */
}

:root[data-reduce-motion="false"] .my-popover-content[data-state="open"] {
  animation: my-popover-in var(--motion-duration) var(--motion-easing) both;
}

@keyframes my-popover-in {
  from {
    opacity: 0;
    transform: translateY(-4px) scale(var(--motion-popup-scale));
  }
  to {
    opacity: 1;
    transform: translateY(0) scale(1);
  }
}
```

Because `transform-origin` tracks the trigger, the panel reads as emerging from the control that opened it.

---

## Radix tooltip (instant neighbour handoff)

Always use `<Tooltip>` from `renderer/components/ui-primitives.tsx` under the single root `<TooltipProvider delayDuration={300} skipDelayDuration={400}>` (`ui.tsx:66`). Never nest a second `TooltipProvider`.

When styling a tooltip surface, use Radix's `data-state="instant-open"` so moving across adjacent toolbar buttons skips the entrance animation after the first tooltip opens:

```css
.my-tooltip-content {
  transform-origin: var(--radix-tooltip-content-transform-origin);
}

:root[data-reduce-motion="false"] .my-tooltip-content[data-state="delayed-open"] {
  animation: my-tooltip-in var(--motion-duration) var(--motion-decelerate-easing) both;
}

/* Neighbouring tooltips while skip-delay is warm appear immediately */
.my-tooltip-content[data-state="instant-open"] {
  animation: none;
}

@keyframes my-tooltip-in {
  from {
    opacity: 0;
    transform: scale(var(--motion-popup-scale));
  }
  to {
    opacity: 1;
    transform: scale(1);
  }
}
```

---

## Dialog & AlertDialog

Use `<Dialog>` or `<AlertDialog>` from `renderer/components/ui.tsx`. Centered modals are exempt from trigger `transform-origin` (they scale from `center`).

Aiden already wires `[data-slot="dialog-content"]` and `[data-slot="dialog-overlay"]` in `renderer/styles.css:1764-1775` (gated on `:root[data-reduce-motion="false"]`). Do not stack Tailwind `animate-in` or custom keyframes onto `Dialog` content.

---

## Conditional mount/unmount with `usePresence`

Whenever an element should animate out before unmounting (inline banners, slash palette, floating cards), use `usePresence` (`renderer/lib/use-presence.ts`) instead of `setTimeout` timers:

```tsx
import * as React from "react";
import { usePresence } from "../lib/use-presence";

export function FloatingBanner({ open, children }: { open: boolean; children: React.ReactNode }) {
  const ref = React.useRef<HTMLDivElement>(null);
  const { rendered, exiting } = usePresence(open, ref);
  if (!rendered) return null;

  return (
    <div
      ref={ref}
      className="my-banner"
      data-presence={exiting ? "exiting" : "visible"}
      inert={exiting || undefined}
    >
      {children}
    </div>
  );
}
```

```css
.my-banner[data-presence="exiting"] {
  pointer-events: none;
}

:root[data-reduce-motion="false"] .my-banner[data-presence="visible"] {
  animation: my-banner-in var(--motion-duration) var(--motion-decelerate-easing) both;
}

:root[data-reduce-motion="false"] .my-banner[data-presence="exiting"] {
  animation: my-banner-out var(--motion-duration) var(--motion-easing) both;
}

@keyframes my-banner-in {
  from { opacity: 0; transform: translateY(4px) scale(var(--motion-popup-scale)); }
  to   { opacity: 1; transform: translateY(0) scale(1); }
}

@keyframes my-banner-out {
  from { opacity: 1; transform: translateY(0) scale(1); }
  to   { opacity: 0; transform: translateY(4px) scale(0.99); }
}
```

`usePresence` automatically drops the element before the next paint when `prefersReducedMotion()` is true and cancels the exit cleanly if `open` flips back to `true` mid-flight.

---

## Header control appearing mid-chat (`ToolbarPresence`)

For top-bar actions whose availability changes during an active session (but must snap immediately on chat switch or initial mount), wrap the control in `ToolbarPresence` (`renderer/components/toolbar-presence.tsx`):

```tsx
<ToolbarPresenceScopeContext.Provider value={activeChatId}>
  <div data-toolbar-presence-bar className="flex items-center gap-1">
    <ToolbarPresence present={canPreview}>
      <Button variant="bar" size="small" iconOnly aria-label="Preview">
        <Eye aria-hidden="true" />
      </Button>
    </ToolbarPresence>
  </div>
</ToolbarPresenceScopeContext.Provider>
```

`ToolbarPresence` hands keyboard focus to a surviving neighbour in `[data-toolbar-presence-bar]` before exiting, finishes animations immediately when `scope` changes, and skips motion under Reduce Motion.

---

## Mount-only entry with CSS `@starting-style`

When an element mounts once and needs a subtle arrival with zero JS state:

```css
.my-surface {
  opacity: 1;
  transform: translateY(0) scale(1);
  transition:
    opacity var(--motion-duration) var(--motion-easing),
    transform var(--motion-duration) var(--motion-easing);
}

:root[data-reduce-motion="false"] .my-surface {
  @starting-style {
    opacity: 0;
    transform: translateY(4px) scale(var(--motion-popup-scale));
  }
}
```

---

## Drawer / side sheet

Use `transform` transitions (never `left`/`right`/`width` animation) with `--motion-large-duration` (`360ms`) and `--motion-large-easing`:

```css
.my-sheet {
  transform: translateY(0);
  transition: transform var(--motion-large-duration) var(--motion-large-easing);
}

.my-sheet[data-state="closed"] {
  transform: translateY(100%);
}
```

Under `:root[data-reduce-motion="true"]`, `--motion-large-duration` resolves to `0ms` automatically.

---

## Toast (`sonner`)

Always use `toast(...)` from `sonner` through Aiden's single mounted `<Toaster>` (`renderer/components/ui.tsx:59-61`, styled in `renderer/styles.css:1986-2048`). Do not mount a second `<Toaster>` or write custom toast keyframes — transitions handle stack reflow cleanly when multiple toasts appear.

---

## Disclosure / accordion

Prefer `<SettingsDisclosure>` (`renderer/components/ui.tsx`) in Settings and `<Disclosure>` (`renderer/components/ui-primitives.tsx`) elsewhere. For custom collapsible rows, animate chevron rotation with `transform` only (never `transition-all`) and keep any height/grid expansion short (`--motion-duration`):

```tsx
<ChevronDown
  aria-hidden="true"
  className="size-4 shrink-0 text-tertiary transition-transform group-open:rotate-180 motion-reduce:transition-none"
/>
```

*(Note: bare `transition-transform` inherits `--motion-duration` and `--motion-easing` from `@theme inline`.)*

---

## Stagger a rare / onboarding group entrance

Reserve stagger strictly for rare or first-time surfaces (onboarding, empty-state reveal) — never for lists or Settings pages visited repeatedly. Keep total stagger short (`30–60ms` steps, decreasing gap) and never block pointer or keyboard input while it plays:

```css
:root[data-reduce-motion="false"] .onboarding-item {
  opacity: 0;
  transform: translateY(6px);
  animation: onboarding-item-in var(--motion-duration) var(--motion-easing) forwards;
}

:root[data-reduce-motion="false"] .onboarding-item:nth-child(2) { animation-delay: 45ms; }
:root[data-reduce-motion="false"] .onboarding-item:nth-child(3) { animation-delay: 80ms; }
:root[data-reduce-motion="false"] .onboarding-item:nth-child(4) { animation-delay: 110ms; }

@keyframes onboarding-item-in {
  to {
    opacity: 1;
    transform: translateY(0);
  }
}
```

---

## Hold to confirm

Asymmetric timing: deliberate linear fill while held, snappy `--motion-duration` `--motion-easing` release if abandoned early:

```css
.hold-confirm-fill {
  clip-path: inset(0 100% 0 0);
  transition: clip-path var(--motion-duration) var(--motion-easing);
}

.hold-confirm-button:active .hold-confirm-fill {
  clip-path: inset(0 0 0 0);
  transition: clip-path 1.6s linear;
}
```

---

## Tab / segmented indicator via `clip-path`

When an active pill slides across tabs and text color must invert in lockstep with the pill edge, duplicate the tab row styled in the active appearance and animate `clip-path` instead of racing separate background and text transitions:

```css
.tabs-active-layer {
  clip-path: inset(0 var(--clip-right) 0 var(--clip-left) round var(--radius-menu));
  transition: clip-path var(--motion-duration) var(--motion-easing);
}
```

---

## Pointer drag & flick settle

For draggable surfaces (`bot-bubbles`, floating frames, reorder handles):

- Call `element.setPointerCapture(event.pointerId)` on `pointerdown` so dragging survives leaving element bounds.
- Guard active drags (`if (activePointerId !== null) return`) so multi-touch/secondary pointers cannot hijack the gesture.
- Write `element.style.transform = \`translate3d(${dx}px, ${dy}px, 0)\`` **directly on the dragged element** — never via a parent CSS variable that forces style recalculation across descendants.
- Evaluate flick velocity as well as distance (`Math.abs(delta) >= threshold || velocity > 0.11`) for dismissal.
- Settle back with WAAPI reading Aiden's motion tokens, skipping the animation when `prefersReducedMotion()` is true.

---

## Masking a crossfade seam

When two differently shaped states swap in place and a plain opacity crossfade reads as two distinct objects, add a subtle `1–2px` blur across the transition (matching `aiden-agent-event-in` in `renderer/styles.css:1645`):

```css
:root[data-reduce-motion="false"] .state-swap {
  transition:
    opacity var(--motion-duration) var(--motion-easing),
    filter var(--motion-duration) var(--motion-easing);
}

:root[data-reduce-motion="false"] .state-swap[data-swapping="true"] {
  opacity: 0.7;
  filter: blur(2px);
}
```

Keep blur at `1–2px` (never heavy blur over scrolling or large surfaces).

---

## Programmatic motion with WAAPI (no dependency)

When motion needs JS orchestration (interruptible retargeting, computed coordinates, `finished` promises), use `element.animate()` and read Aiden's live CSS tokens so Reduce Motion and `literal-motion` stay intact:

```ts
import { prefersReducedMotion } from "../lib/appearance-runtime";

export function animateReveal(element: HTMLElement): Animation | null {
  if (prefersReducedMotion()) return null;
  const root = getComputedStyle(document.documentElement);
  const duration = Number.parseFloat(root.getPropertyValue("--motion-large-duration")) || 360;
  const easing = root.getPropertyValue("--motion-large-easing").trim() || "ease-out";

  return element.animate(
    [
      { opacity: 0, clipPath: "inset(0 0 8px 0 round var(--radius-card))" },
      { opacity: 1, clipPath: "inset(0 0 0 0 round var(--radius-card))" },
    ],
    { duration, easing, fill: "both" },
  );
}
```
