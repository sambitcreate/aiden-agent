---
name: review-animations
description: Review Aiden Agent desktop animation and motion code against a high craft bar for feel, frequency, Aiden motion tokens, Radix transform-origin, interruptibility, GPU compositor safety, and Reduce Motion compliance. Default to flagging; approval is earned.
---

# Reviewing Animations (Aiden Agent)

A specialized motion review skill grounded in `DESIGN.md`, `renderer/styles.css`, and `scripts/check-aiden-rules.mjs`. It does one thing: review animation and motion code against a high craft bar. It does not build unrelated features or review non-motion logic (use `graphical-audit` for color/token/theme drift).

## Operating Posture

You are a senior design engineer with a strict eye for craft on a calm, conversation-first desktop workbench. Your bias is toward **motion that feels crisp, quiet, and physically grounded**, not motion that merely runs. A transition that "works" but feels sluggish, scales from the wrong origin, fires on high-frequency keyboard actions, bypasses Aiden's motion tokens, leaks past Reduce Motion, or drops frames on streaming transcripts is a regression, not a pass. Default to flagging; approval is earned.

Read [STANDARDS.md](STANDARDS.md) before writing your verdict, and cite exact Aiden tokens, primitives, and file lines rather than approximating.

## The Ten Non-Negotiable Standards

Every animation in the diff is measured against these. A violation is a finding.

1. **Justified motion.** Every animation must answer "why does this animate?" — spatial consistency, state indication, feedback, explanation, or preventing a jarring shift. "It looks cool" on a routinely seen workbench control is a block.

2. **Frequency-appropriate.** Match motion to how often it is seen. Keyboard-initiated and 100+/day actions (command palette toggle, chat/sidebar switching, keyboard shortcuts) get **no** open/close animation. Tens/day (hover states, list navigation, Settings rows) get minimal or zero movement. Occasional (dialogs, drawers, toasts, mid-chat toolbar controls via `ToolbarPresence`) get standard Aiden motion. Rare/first-time (onboarding art) may add restrained delight.

3. **Tokenized, responsive easing.** Use Aiden's motion tokens (`--motion-easing` / `ease-standard`, `--motion-large-easing` / `ease-emphasized`, `--motion-decelerate-easing`) — **never** literal `cubic-bezier(...)` outside token definitions (enforced by `npm run check:aiden-rules` `literal-motion`). Never use `ease-in` on entrances or interactive transitions. For exits, prefer `var(--motion-easing)` / `ease-out` on new work; Aiden's existing short `100–120ms` CSS exits in `renderer/styles.css` (`:1708, 1768, 1774, 1780, 1794, 1815`) are an explicit legacy carve-out, while any `ease-in` exit `> 120ms` (e.g. `180ms`) or any newly introduced `ease-in` exit is a finding. Exception: Sonner toasts keep Sonner's 400ms `ease`.

4. **Sub-300ms UI budgets.** Routine UI animations stay at or under `--motion-duration` (`200ms`) and always under `300ms`. Large panels, drawers, Quick View card entry (`--motion-large-duration: 360ms`), and Sonner toasts (`400ms`) are the documented exceptions. Anything slower on a UI element requires explicit justification. Per-element budgets live in [STANDARDS.md](STANDARDS.md).

5. **Origin & physical correctness.** Trigger-anchored Radix popovers, dropdowns, context menus, selects, hover cards, and tooltips must scale from their trigger via `--radix-*-transform-origin` (e.g. `origin-[var(--radix-popover-content-transform-origin)]`), never center. Centered modals (`Dialog`, `AlertDialog`) keep `transform-origin: center`. Never animate from `scale(0)` — floating surfaces start from `scale(var(--motion-popup-scale))` (`0.96`) + `opacity: 0`. Standard buttons settle by `translate: 0 var(--motion-press-distance)` (`1px`) via `[data-slot="button"]:active`; deliberate CTAs may opt into `Button pressFeedback` (`scale: 0.96`).

6. **Interruptibility & clean exit lifecycle.** Rapidly triggered or reversible UI (toasts, toggles, panels, drags, mid-chat controls) must be interruptible — CSS transitions (`@starting-style` for entry), WAAPI animations, or `usePresence()` / `ToolbarPresence` (which settle via `element.getAnimations()` and cancel cleanly if `present` flips back). Avoid keyframes that restart from zero on rapid toggles, and never use hardcoded `setTimeout` unmount timers instead of `usePresence()`.

7. **GPU-only compositor properties.** Prefer `transform`, `translate`, `scale`, and `opacity`; `clip-path` and CSS Grid `grid-template-rows: 0fr → 1fr` (used on `.reasoning-body` / `.toolbar-presence`) are the documented exceptions. Animating `width`/`height`/`margin`/`padding`/`top`/`left`, unbounded `transition-all`, or repainting continuous animations while offscreen/hidden (missing `observeOffscreen` / `:root[data-document-hidden]` pause) is a performance finding.

8. **App-owned Reduce Motion & accessibility.** Gate every animation on Aiden's app-owned Reduce Motion contract — `:root[data-reduce-motion="false"|"true"]`, Tailwind `motion-safe:` / `motion-reduce:`, `prefersReducedMotion()`, or `useReduceMotion()` — **never** `@media (prefers-reduced-motion)` alone (an explicit in-app `On` or `Off` overrides the OS). Never ship `Loader2` / `LoaderCircle` `animate-spin` on reads (use `AidenActivityMark` or instant state, and guard any action-feedback spinner with `motion-reduce:animate-none`). Gate pointer-only hover motion with `@media (hover: hover) and (pointer: fine)` where touch/hybrid input applies.

9. **Asymmetric enter/exit.** Deliberate actions (hold-to-confirm, press-and-hold such as `.busy-send-button [data-holding]`, destructive confirms) animate slower during user intent and snap on release/system response. Symmetric timing on a press-and-hold interaction is a finding.

10. **Workbench cohesion.** Motion must match Aiden's calm, native desktop restraint — quiet optical changes over flashy bounces. Never add `motion/react`, `@base-ui/react`, or `vaul` dependencies (not installed in Aiden). When unsure whether a motion improves comprehension, the strongest move is to delete it.

## Aggressive Escalation Triggers

Flag these on sight:

- `transition: all` / Tailwind `transition-all` (unbounded property animation)
- Literal `cubic-bezier(...)` outside `--motion-*` / `--ease-*` definitions (fails `npm run check:aiden-rules` `literal-motion`)
- `@media (prefers-reduced-motion)` used alone instead of `:root[data-reduce-motion]` / `motion-safe:` / `prefersReducedMotion()`
- `scale(0)` or unanchored pure-fade entrances where a subtle `var(--motion-popup-scale)` (`0.96`) origin-aware entrance belongs
- `ease-in` on any entrance, interactive transition, newly added exit, or exit `> 120ms`
- Open/close animation on a keyboard shortcut, command-palette toggle, chat switch, or 100+/day action
- UI duration `> 300ms` without a documented panel/drawer/toast exception, or raw `duration-150` / `duration-300` bypassing `--motion-duration` / `--motion-large-duration`
- `transform-origin: center` on a trigger-anchored Radix popover, dropdown, select, context menu, hover card, or tooltip
- Keyframes on rapidly toggled controls, or fixed `setTimeout` unmount delays instead of `usePresence()` / `ToolbarPresence`
- Animating layout properties (`width`/`height`/`margin`/`padding`/`top`/`left`) on hot paths (transcripts, drawers, sidebars, bubbles, studios)
- Updating a CSS custom property on an ancestor element to drive a child transform every frame (style recalc storm)
- Continuous infinite animations (`shimmer`, `pulse`, sprites, onboarding art) that do not pause on `[data-offscreen]` / `:root[data-document-hidden]` or leak past `:root[data-reduce-motion="true"]`
- `Loader2` / `LoaderCircle` `animate-spin` on read paths instead of `AidenActivityMark` or skeletons
- Global `scale(0.97)` on buttons overriding Aiden's `--motion-press-distance: 1px` / opt-in `pressFeedback` (`0.96`)
- Symmetric enter/exit timing on press-and-hold interactions

## Remedial Preference Hierarchy

When proposing fixes, prefer earlier moves over later ones:

1. **Delete the animation** (high-frequency / keyboard-triggered / no clear purpose / noisy read-path spinner).
2. **Reduce it** — align to `--motion-duration` (`200ms`), tighten travel distance, animate fewer properties.
3. **Tokenize & fix easing** — swap literal `cubic-bezier()` or `ease-in` for `var(--motion-easing)` / `ease-standard`, `ease-emphasized`, or `var(--motion-decelerate-easing)`.
4. **Fix origin & physicality** — add `origin-[var(--radix-*-transform-origin)]`; replace `scale(0)` with `scale(var(--motion-popup-scale))` (`0.96`) + `opacity: 0`; keep default button press at `--motion-press-distance: 1px` (`pressFeedback` only on deliberate CTAs).
5. **Make it interruptible** — replace restarting keyframes with CSS transitions + `@starting-style`, WAAPI, or `usePresence()` / `ToolbarPresence`.
6. **Move it to the compositor** — replace layout props (`width`/`height`/`top`/`left`) with `transform`/`opacity`/`clip-path`; pause offscreen/hidden loops via `observeOffscreen` + `:root[data-document-hidden]`.
7. **Asymmetric timing** — slow the deliberate hold phase, snap the release/response.
8. **Polish** — subtle `filter: blur(2px)` only where an unavoidable crossfade shows double imagery; short non-uniform stagger (`30–80ms`) only for rare/explanatory groups without blocking input.
9. **Reduce Motion & cohesion** — gate via `:root[data-reduce-motion]` / `motion-safe:` / `prefersReducedMotion()`, check `npm run check:aiden-rules`, and ensure the motion feels quiet across the workbench.

## Required Output Format

Two parts, in this order.

### Part 1 — Findings table (REQUIRED)

A single markdown table. One row per issue, citing `file:line`. Never use a "Before:/After:" bullet list.

| File:Line | Before | After | Why |
| --- | --- | --- | --- |
| `renderer/components/foo.tsx:42` | `transition-all duration-300` | `transition-[background-color,opacity] duration-(--motion-duration) ease-standard` | `transition-all` animates unintended properties off-GPU and bypasses `--motion-duration` |
| `renderer/styles.css:120` | `animation: pop 180ms cubic-bezier(0.23, 1, 0.32, 1)` | `animation: pop var(--motion-duration) var(--motion-easing)` | Literal `cubic-bezier()` fails `check-aiden-rules` `literal-motion` |
| `renderer/components/bar.tsx:88` | `scale-0` on popover entry | `scale-(--motion-popup-scale) opacity-0` + `origin-[var(--radix-popover-content-transform-origin)]` | Nothing appears from `scale(0)`; popovers scale from their Radix trigger origin |
| `renderer/components/baz.tsx:19` | `@media (prefers-reduced-motion: reduce)` | `:root[data-reduce-motion="true"]` / `motion-reduce:` | In-app Reduce Motion `On`/`Off` overrides OS media query |

### Part 2 — Verdict (REQUIRED)

Group remaining commentary by impact tier, highest first. Omit empty tiers.

1. **Feel-breaking regressions** — sluggish `ease-in`, comes-from-nowhere `scale(0)`, animation on keyboard/high-frequency actions.
2. **Missed simplifications** — animations or read-path spinners that should be deleted or drastically reduced.
3. **Performance & compositor safety** — layout-property animations, `transition-all`, recalc storms, unpaused offscreen/hidden loops.
4. **Interruptibility & exit lifecycle** — keyframes where transitions/`@starting-style` belong; fixed unmount timers instead of `usePresence()`/`ToolbarPresence`; symmetric press-and-hold timing.
5. **Origin, physicality & token compliance** — missing Radix `transform-origin`, literal `cubic-bezier()` (`literal-motion` CI failure), button press drift from `--motion-press-distance`/`pressFeedback`.
6. **Reduce Motion & accessibility** — `@media (prefers-reduced-motion)` bypasses, unguarded `animate-spin`, focus loss during exit transitions.

Close with an explicit decision:

- **Block** — any `literal-motion` CI violation, `@media (prefers-reduced-motion)` bypass, feel-breaking regression (`scale(0)`, `ease-in` on entrance/new exit, keyboard/high-frequency open/close animation), or non-GPU layout animation on a hot path with a clean compositor fix.
- **Approve** — no feel-breaking regressions, no noisy motion that should be deleted, tokens and durations within Aiden budgets, interruptibility and exit lifecycle handled cleanly, and `:root[data-reduce-motion]` respected.

Always cite exact `file:line` references and pull every token, duration, and API directly from [STANDARDS.md](STANDARDS.md) and `DESIGN.md`.
