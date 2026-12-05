---
name: animation-performance
description: Keep Aiden desktop animations inside the Chromium/Electron frame budget — animate compositor-only properties, keep motion off the main thread when the renderer is busy, pause unseen loops, and diagnose dropped frames. Use when an animation is janky, choppy, stutters, or drops frames; when choosing which property to animate; when deciding between CSS, Web Animations API (WAAPI), and canvas/rAF on performance grounds; or when reaching for `will-change`, `contain`, or GPU layers. For choosing easing, duration, or whether to animate at all use `animate`; for reviewing motion quality use `review-animations`; for cutting noisy motion use `remove-animations`.
---

# Animation Performance (Aiden Desktop)

A diagnostic skill with one job: make motion land every frame in Aiden's Electron/Chromium renderer. It does not pick easing or duration (use `DESIGN.md` §9 and `animate`), or judge whether motion should exist (use `review-animations` / `remove-animations`). The question here is never "does it look right?" but "does each frame finish in time?".

Before changing any CSS or motion code, read `DESIGN.md` §9 ("Motion & Reduce Motion") and [Aiden Electron hot paths](references/aiden-hot-paths.md).

## Operating Posture

Two failure modes cause almost every animation performance regression:

1. **"It's smooth on my machine."** An idle Apple Silicon MacBook hides layout thrash, paint-per-frame shimmers, and over-composited `backdrop-filter` layers. Aiden runs on 120Hz ProMotion displays (8.3ms budget), under heavy streaming/markdown/IPC main-thread load, and on lower-end Linux/Intel machines.
2. **Sprinkling `will-change` and calling it fixed.** `will-change` is the last step, not the first. Most jank comes from animating layout/paint properties, calling React `setState` per frame, mutating an inherited CSS variable on a large subtree, or leaving infinite animations running offscreen.

## Hard Rules

1. **`transform` (`translate`, `scale`, `rotate`) and `opacity` by default.** Anything else needs a reason. If a cheaper property produces the same visual, use it even when the expensive one looks fine on an idle laptop.
2. **Name the cause before changing code.** Every proposed fix must identify which failure class below it resolves. "Added `will-change`, feels smoother" is not a diagnosis.
3. **Never conclude "it's fine" from visual feel on a fast Mac.** State explicitly what was verified from code vs. what requires a DevTools Performance / Rendering recording under load.
4. **Never use `transition: all` (or Tailwind `transition-all`).** Always list the exact properties (e.g., `transition-[background-color,opacity,transform]`). `all` silently animates layout properties (`width`, `height`, `padding`, `margin`) whenever they change later.
5. **Respect Aiden's stack and lint rules:**
   - Pure CSS transitions/keyframes + Web Animations API (`element.animate()`, `element.getAnimations()`, `usePresence()` in `renderer/lib/use-presence.ts`, `ToolbarPresence` in `renderer/components/toolbar-presence.tsx`). Aiden does **not** install `motion/react` (Framer Motion), `@base-ui/react`, or `vaul`.
   - Use Aiden's motion tokens (`--motion-duration`, `--motion-easing` / `ease-standard`, `--motion-large-duration`, `--motion-large-easing` / `ease-emphasized`, `--motion-decelerate-easing`). Never write literal `cubic-bezier(...)` outside token definitions (`npm run check:aiden-rules` `literal-motion`).
   - Gate CSS motion on `:root[data-reduce-motion="false"|"true"]` or Tailwind's redefined `motion-safe:` / `motion-reduce:` variants (`renderer/styles.css:4-5`), and JS/WAAPI/canvas loops on `prefersReducedMotion()` (`renderer/lib/appearance-runtime.ts`) or `useReduceMotion()` (`renderer/lib/use-reduce-motion.ts`) + `APPEARANCE_CHANGE_EVENT` — **never** `@media (prefers-reduced-motion)` alone.
   - Pause every infinite loop when scrolled offscreen or when the window is hidden via `observeOffscreen()` / `pauseWhenUnseen()` (`renderer/lib/offscreen-pause.ts`) and `[data-offscreen]` / `:root[data-document-hidden]`.
6. **Don't trade correctness for a best-effort optimization.** Compositor promotion is an engine optimization; which properties you animate and whether you thrash React or style recalc are things you control.

## The Symptom Table

Match what is happening, then jump to the corresponding section and [Aiden hot paths](references/aiden-hot-paths.md).

| Problem | Likely Cause & Fix |
| --- | --- |
| Animation stutters or drops frames | Animating `width`/`height`/`top`/`left`/`margin`/`padding`; swap to `transform` (`translate`/`scale`) + `opacity` |
| Shadow transition is choppy | Animating `box-shadow` repaints every frame; prefer static shadow + `opacity` crossfade or `filter: drop-shadow()` (measure) |
| Jank only while streaming chat, switching threads, or loading | Main-thread `requestAnimationFrame` or React-driven motion competing with markdown/IPC work; move to CSS or WAAPI |
| Hand-rolled drag/pan/scroll animation drops frames in React | Calling `setState` on `pointermove`/`scroll`/rAF; mutate `ref.current.style.transform` directly and commit state on pointer-up |
| Drag or resize gets slower as the list/canvas grows | Updating an inherited CSS custom property on a parent container every frame; set `transform` directly on the moving element |
| Scrolling under a glass toolbar or header lags | Oversized or stacked `backdrop-filter: blur(...)` surfaces (`blur(24px)`); keep frosted regions small and avoid animating blur radius |
| Idle CPU/GPU stays high in long chats or background windows | Infinite CSS/canvas animation not wired to `observeOffscreen()` / `pauseWhenUnseen()` and `data-document-hidden` |
| Unexpected properties animate or jitter | `transition: all` / `transition-all`; replace with an explicit property list |
| Element shifts 1px when motion starts or ends | Layer hand-off glitch; add `will-change: transform` on the animating element only after observing it |

## The Frame Budget

- **60Hz:** **16.7ms** per frame.
- **120Hz (ProMotion MacBooks & high-refresh displays):** **8.3ms** per frame. Design against the smaller budget.

A single forced layout recalculation on a long chat transcript or dense React Flow canvas can exceed 50–100ms — dropping 6–12 frames at once. Two factors govern whether an animation stays inside budget:

1. **What you animate** (pipeline cost per frame).
2. **Where it runs** (compositor thread vs. busy main thread).

## What You Animate

Chromium runs up to three stages per visual change:

| Tier | Properties | Cost |
| --- | --- | --- |
| **Composite only** | `transform` (`translate`, `scale`, `rotate`), `opacity`, `clip-path` (simple shapes) | Cheapest. Runs on the compositor thread without layout or repaint. |
| **Paint + composite** | `box-shadow`, `border-radius`, `background-color`, `color`, `background-position` (text shimmers), `@property` gradients | Skips layout, but repaints the layer every frame. |
| **Layout + paint + composite** | `width`, `height`, `max-height`, `grid-template-rows`, `padding`, `margin`, `top`, `left`, `border-width` | Most expensive. Triggers reflow of siblings and descendants. |

### Swapping Down a Tier

| Instead of | Animate |
| --- | --- |
| `width` / `height` / `padding` to grow or shrink | `scale()` (or CSS `clip-path` when children must not distort) |
| `top` / `left` / `margin` to move | `translate()` (percentages resolve against the element's own box — ideal for drawers, panels, and unknown-height items) |
| `display` / `visibility` swaps | `opacity` + `usePresence()` (`renderer/lib/use-presence.ts`) to unmount cleanly once finite animations settle |
| `box-shadow` transitions | Crossfade a pre-painted pseudo-element's `opacity`, or `filter: drop-shadow()` where appropriate |
| `background-position` shimmer on a large block | Keep shimmers scoped to compact inline labels and wire them to `pauseWhenUnseen()` |

Two caveats:
- **Layout transitions don't always show jank on tiny isolated elements** (e.g., an empty disclosure), so don't assume they are safe when the panel later holds a rich tree or sits beside a full chat transcript.
- **Layout properties push neighbors.** Animating a sidebar's `width` or `margin-left` next to a long conversation triggers layout across the entire transcript on every frame; use `translateX` for overlaid sheets and keep docked column transitions scoped/short (and disabled during pointer drag in `useResizeHandle`).

## Where It Runs

| Driver | Thread | Notes for Aiden |
| --- | --- | --- |
| CSS transitions & `@keyframes` | **Compositor** (for `transform`/`opacity`) | Default choice for controls, popovers, dialogs, `.aiden-mark`, `.bot-sprite`, `.image-scan`, `.bot-bubble-head`. |
| Web Animations API (`element.animate()`) | **Compositor** (for `transform`/`opacity`) | Use when JS must compute dynamic start/end coordinates or cancel/reverse cleanly. Pair with `whenAnimationsSettle()`. |
| `requestAnimationFrame` + DOM/Canvas | **Main thread**, always | Competes with React renders, markdown parsing, IPC events, and GC. Use only when reading continuous non-DOM input (e.g., audio levels in `LiveRibbonWave`) or throttling pointer/viewport updates. |

**Watch for motion that runs during heavy main-thread work:** switching chats, streaming assistant tokens, opening large Diff/Review panels, or mounting React Flow nodes. Any animation running during those moments must live in CSS or WAAPI on compositor-only properties so main-thread stalls never freeze it.

## React: Never Animate Through State

Calling `setState` every frame inside `requestAnimationFrame`, `pointermove`, `wheel`, or `scroll` forces a full React reconciliation every 8–16ms:

```tsx
// Bad: re-renders the component every frame during drag
const onPointerMove = (e: React.PointerEvent) => setOffsetY(e.clientY - startY);

// Good: direct compositor mutation during drag; commit React state once on pointer-up
const onPointerMove = (e: React.PointerEvent) => {
  const dy = e.clientY - startY;
  offsetRef.current = dy;
  if (elRef.current) elRef.current.style.transform = `translate3d(0, ${dy}px, 0)`;
};
```

When React state genuinely needs periodic updates from a continuous gesture (such as updating a zoom percentage label in `renderer/design/design-canvas.tsx:1180-1187`), coalesce updates to at most one `requestAnimationFrame` and persist only on gesture end (`onMoveEnd` / `onCommit`).

## Traps That Look Composite-Only (But Drop Frames)

1. **Animating an inherited CSS custom property on a parent:** CSS variables inherit. Updating `--drag-y` or `--scroll-progress` on a list, sheet, or `.studio-canvas` container every frame forces style recalculation on every descendant — degrading linearly as items grow. Set `transform` directly on the moving element instead.
2. **Large or animated `blur()` / `backdrop-filter`:** `backdrop-filter: blur(24px)` (`.glass-surface`) and canvas `context.filter = "blur(...)"` (`LiveRibbonWave`) multiply GPU fill cost with area. Never animate blur radius above a few pixels, never stack multiple `backdrop-filter` layers over scrolling transcripts, and keep frosted pills/toolbars compact.
3. **Unpaused offscreen or hidden-window loops:** An infinite shimmer, spinner, sprite, or canvas loop scrolled out of view in a 200-message chat still burns GPU/CPU every frame. Always attach `observeOffscreen()` / `pauseWhenUnseen()` (`renderer/lib/offscreen-pause.ts`) and check `document.visibilityState === "hidden"` in rAF loops.
4. **Missing `content-visibility: auto` on long feeds:** Settled transcript blocks use `.transcript-settled-contained` (`content-visibility: auto; contain-intrinsic-size: auto 200px`). Never remove containment on historical rows or force synchronous layout reads (`getBoundingClientRect` / `offsetHeight`) across all rows inside scroll/animation handlers.

## `will-change` and `contain` Discipline

- Chromium already promotes elements actively animating `transform` or `opacity`. Do **not** sprinkle `will-change: transform` preemptively.
- Add `will-change: transform` **only** on the specific animating element after observing a 1px layer hand-off shift or measured composite hitch (as on `.image-scan-lens` / `.image-scan-lens-dots` in `renderer/styles.css:3309, 3327`).
- Never put `will-change` on `*`, `body`, scroll containers, or large full-window wrappers — every promoted layer allocates VRAM.
- Prefer `contain: paint` + `isolation: isolate` on bounded animated regions (such as `.image-scan`) so repaints cannot invalidate surrounding layout.

## Diagnostic Workflow

### Phase 1: Inventory What Animates

List every animation in scope with its driver, properties, and concurrency context:

| Element | Location | Driver | Properties | Plays During | Offscreen / Reduce-Motion Safe? |
| --- | --- | --- | --- | --- | --- |
| Example row | `file.tsx:42` | CSS transition | `all` (expands to `height`, `padding`, `background-color`) | Streaming chat | No (`transition-all`) |

Always expand `transition-all` / `transition: all` into the actual properties changing.

### Phase 2: Diagnose (Ordered by Frequency & Cost)

1. **Pipeline tier:** Does it animate layout (`width`, `height`, `max-height`, `grid-template-rows`, `top`, `left`, `margin`, `padding`) or paint (`box-shadow`, `border-radius`, `background-position`, `@property` gradients)?
2. **Main-thread contention:** Does the jank coincide with streaming tokens, markdown parsing, IPC events, chat switches, or React Flow updates? Move the animation to CSS or WAAPI.
3. **Per-frame React renders:** Is `setState` called inside `requestAnimationFrame`, `pointermove`, `wheel`, or `scroll`?
4. **Subtree scaling:** Does frame time worsen as transcript length or node count grows? Check for animated inherited CSS variables, missing `content-visibility: auto`, or layout reads inside loops.
5. **Unpaused background loops:** Are infinite CSS keyframes or rAF canvas loops missing `pauseWhenUnseen()` / `data-document-hidden` or `:root[data-reduce-motion="true"]` gating?
6. **Overdraw / blur cost:** Are large or nested `backdrop-filter` / `filter: blur()` surfaces repainting over active animations or scrolls?
7. **Layer hand-off:** Only if 1–6 are clean and a 1px shift or hitch remains, add targeted `will-change: transform` on the animating node.

**Verification:** Confirm non-obvious fixes with Electron DevTools **Performance** (look for long main-thread tasks, Layout/Recalculate Style spikes, dropped frames) and **Rendering → Paint flashing / Layer borders**. For layout/paint fixes verified statically, note explicitly what was confirmed from code vs. what requires a live DevTools trace.

### Phase 3: Report

Order findings by cost (**Layout → Paint → Main-thread / React state → Offscreen / Blur → `will-change`**):

```markdown
**[Element]**: `renderer/path/to/file.tsx:42`
- **Cause:** [pipeline tier / main-thread / React per-frame state / inherited CSS var / unpaused loop / blur cost]
- **Before:** `transition-all duration-200` (animates `height` and `padding`, triggering layout during streaming)
- **After:** `transition-[transform,opacity] duration-(--motion-duration) ease-standard` with `translateY` + `opacity`, gated on `motion-safe:`
- **Verified:** from code (needs DevTools Performance recording under live streaming to confirm 120Hz frame budget)
```

Stop after reporting unless the user asks to apply fixes. When applying fixes, verify with `npm run check:aiden-rules`, `npm run type-check`, and Reduce Motion toggled On and Off.
