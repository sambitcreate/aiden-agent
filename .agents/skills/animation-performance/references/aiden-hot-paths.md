# Aiden Electron Animation Hot Paths

Concrete reference of Aiden desktop's performance-sensitive surfaces, the patterns already in place, and the specific regressions to watch for during audits or feature work.

---

## 1. Streaming Chat Transcripts & Settled Turns

- **Files:** `renderer/styles.css:1118-1121, 1823-1855`, `renderer/components/streaming-markdown-reveal.tsx`, `renderer/components/scroll-area-follow.test.tsx`, `renderer/components/ui.tsx` (`ScrollArea`).
- **What keeps it fast:**
  - `.transcript-settled-contained` (`styles.css:1118-1121`) sets `content-visibility: auto; contain-intrinsic-size: auto 200px;` so offscreen history turns skip layout and paint.
  - `StreamingMarkdownReveal` batches incoming text at whole-block boundaries (`advanceStreamingRevealGate`) and fades blocks with `opacity` only (`.streaming-reveal[data-streaming] > *`, `styles.css:1853-1855`) so text never triggers layout shift while auto-follow scrolls.
  - Under Reduce Motion (`useReduceMotion()` / `:root[data-reduce-motion="true"]`), fades disable immediately.
- **Traps to watch:**
  - Adding `transition-all` or animating `height`/`max-height`/`margin` on message rows, tool accordions, or thinking disclosures inside an actively streaming transcript — every frame forces layout across the scrollport.
  - Reading `getBoundingClientRect()` / `scrollHeight` repeatedly inside per-chunk handlers instead of coalescing once per `requestAnimationFrame`.
  - Removing `.transcript-settled-contained` or adding `backdrop-filter` onto individual message bubbles.

---

## 2. Shimmers, Image Scans & Activity Marks

- **Files:** `renderer/lib/offscreen-pause.ts`, `renderer/styles.css:1823-1845, 2811-2951, 3264-3416`, `renderer/components/aiden-activity-mark.tsx`, `renderer/components/image-generation-placeholder.tsx`.
- **What keeps it fast:**
  - `observeOffscreen()` / `pauseWhenUnseen()` (`renderer/lib/offscreen-pause.ts`) shares one `IntersectionObserver` (`data-offscreen`) and one `visibilitychange` listener (`:root[data-document-hidden]`) across the document.
  - `.agent-thinking-shimmer` (`styles.css:1823-1845`) animates `background-position` (paint-per-frame!), so it **must** pause under `[data-offscreen]` and `:root[data-document-hidden]`.
  - `.aiden-mark` (`styles.css:2811-2951`) animates SVG sub-elements strictly via `transform`/`translate`/`scale`/`opacity`, and freezes on its still pose via `animation-play-state: paused !important` under `[data-paused]`, `[data-offscreen]`, `:root[data-document-hidden]`, and `:root[data-reduce-motion="true"]`.
  - `.image-scan` (`styles.css:3267-3391`) isolates repaints with `contain: paint; isolation: isolate;`, uses counter-moving `transform: translateY(...)` + targeted `will-change: transform` on the small lens/edge layers, and pauses all internal animations when offscreen or hidden.
- **Traps to watch:**
  - Mounting any infinite CSS keyframe (`animate-spin`, `animate-pulse`, shimmer, dot pulse) without `pauseWhenUnseen()` and `motion-reduce:animate-none` / `:root[data-reduce-motion="false"]`.
  - Animating `background-position` or `box-shadow` on large cards instead of compact status labels.

---

## 3. Bot Sprites & Bot Bubbles

- **Files:** `renderer/styles.css:2879-2907`, `renderer/bot-bubbles/bot-bubbles.css`, `renderer/bot-bubbles/bot-bubble-heads.tsx`, `renderer/components/bot-avatar.tsx`.
- **What keeps it fast:**
  - `.bot-sprite` (`styles.css:2879-2907`) drives all Hi-bit pixel animations via `transform` and `opacity` with `steps(1, end)`, gated on `:root[data-reduce-motion="false"]`, and paused via `pauseWhenUnseen` (`.bot-avatar[data-offscreen] *`, `:root[data-document-hidden] .bot-avatar *`).
  - `.bot-bubble-head` (`bot-bubbles.css:24-44`) positions heads using `translate`, `scale`, and `opacity` (composited — never `top`/`left`), and `.bot-bubble-ring` (`bot-bubbles.css:100-115`) rotates via `rotate: 1turn` rather than animating a `@property` gradient angle.
- **Traps to watch:**
  - Leaving `.bot-bubble-ring` running under `:root[data-reduce-motion="true"]` or `:root[data-document-hidden]`.
  - Driving head drag coordinates through React `setState` on every `pointermove` across many bubbles instead of updating the dragged node's `translate`/`transform` directly and committing settled coordinates on release.
  - Animating `width`/`height` on the mini-chat popover instead of `transform`/`opacity` with `usePresence()`.

---

## 4. Aiden Live Waveform (`LiveRibbonWave`) & Perimeter Outline

- **Files:** `renderer/components/assistant/live-ribbon-wave.tsx`, `renderer/styles.css:3140-3151, 3422-3479`.
- **What keeps it fast:**
  - `LiveRibbonWave` draws its audio-reactive strands on a compact `<canvas>` inside `requestAnimationFrame`, reading `levelRef.current()` directly without triggering React re-renders.
  - DPR scaling is capped (`Math.max(1, Math.min(3, window.devicePixelRatio || 1))`).
  - Skips drawing while `document.visibilityState === "hidden"`, renders a single still pose when `prefersReducedMotion()` is true, and responds to `APPEARANCE_CHANGE_EVENT` on theme/motion changes.
- **Traps to watch:**
  - `context.filter = "blur(5px)"` runs per strand on every canvas frame — never widen the canvas unnecessarily or add more blurred strokes without measuring GPU time.
  - Avoid polling `setTimeout(..., 1000)` when `prefersReducedMotion()` is true if `APPEARANCE_CHANGE_EVENT` already notifies when the user turns Reduce Motion off.
  - `.live-outline` (`styles.css:3422-3479`) animates `@property --live-outline-angle` on a full-window `conic-gradient` plus a `filter: blur(14px)` glow — this is an expensive full-viewport paint-per-frame exception reserved strictly for active Live app-control sessions and disabled under `:root[data-reduce-motion="true"]`. Never copy this pattern onto cards, buttons, or composer shells.

---

## 5. Design Studio & Images Studio Canvas Pan / Zoom

- **Files:** `renderer/canvas/studio-canvas.tsx`, `renderer/canvas/studio-canvas.css`, `renderer/design/design-canvas.tsx`, `renderer/images/workflow-editor.tsx`, `renderer/images/viewer/viewer-stage.tsx`.
- **What keeps it fast:**
  - `StudioCanvas` (`studio-canvas.tsx:94-97`) executes zoom/fit commands with `{ duration: 0 }` so programmatic zoom never fights trackpad pinch/wheel input, and disables `.react-flow__viewport` transitions under `:root[data-reduce-motion="true"]` (`studio-canvas.css:20-22`).
  - `DesignCanvas` (`design-canvas.tsx:1180-1195`) coalesces `onMove` viewport state updates to at most one `requestAnimationFrame` (`moveFrame.current`) and persists viewport state only on `onMoveEnd`.
  - `ViewerStage` (`viewer-stage.tsx:133-138`) pans zoomed images with `transform: translate(...)`, never `top`/`left`.
- **Traps to watch:**
  - Writing pan/zoom/drag values into an inherited CSS custom property on `.studio-canvas` or `.react-flow__viewport` — triggers style recalculation across every node and iframe inside the canvas on every frame.
  - Putting `backdrop-filter` on every canvas node or `transition: transform` on nodes while React Flow is dragging them (causes lag behind the cursor).
  - Running unpaused animations inside embedded `DesignPage` / `Artifact` iframes when zoomed out or offscreen.

---

## 6. Backdrop-Filter & Glass Surfaces

- **Files:** `renderer/styles.css:1137-1161, 3040, 3140` (`.scroll-area-header`, `.glass-surface`, `.live-ribbon-pill`), `renderer/components/ui.tsx` (`SplitView` compact backdrop).
- **Budgets & rules:**
  - `.glass-surface` uses `backdrop-filter: blur(24px) saturate(1.25)`; `.scroll-area-header` uses `blur(12px) saturate(1.08)`; `.live-ribbon-pill` uses `blur(20px)`.
  - Every `backdrop-filter` surface forces Chromium to copy and blur the pixels behind it whenever anything underneath scrolls or animates. Keep frosted chrome small (floating toolbars, compact headers, compact pills).
  - Never animate the `blur()` radius on a `backdrop-filter` surface.
  - Never stack overlapping `backdrop-filter` elements (e.g., a glass popover over a glass toolbar over a glass sidebar), and keep application-modal overlays (`Dialog`, `AlertDialog`, `CommandPalette`) transparent and **unblurred** (`renderer/lib/dialog-motion-contract.test.ts:34-58`).

---

## 7. Exit Presence & Sidebar / Drawer Motion

- **Files:** `renderer/lib/use-presence.ts`, `renderer/components/toolbar-presence.tsx`, `renderer/components/ui.tsx` (`SplitView` lines 740-765), `renderer/lib/use-resize-handle.ts`.
- **What keeps it fast:**
  - `usePresence()` / `whenAnimationsSettle()` waits on `element.getAnimations()` (element-only, ignoring infinite loops) and unmounts immediately under `prefersReducedMotion()` — no arbitrary `setTimeout` unmount timers that drift out of sync with CSS durations.
  - `ToolbarPresence` widens/fades toolbar slots on state changes and skips animation on first render, chat switch, or Reduce Motion.
  - `SplitView` disables transitions during active pointer resize drags (`useResizeHandle`).
- **Traps to watch:**
  - Note that `SplitView` (`ui.tsx:745, 763`) currently transitions `width` over `300ms` when toggling the docked sidebar — avoid adding extra layout-animating children inside the sidebar that compound reflow cost during that 300ms toggle.
  - Always pair `motion-reduce:transition-none` or `:root[data-reduce-motion="true"]` handling on any panel/drawer transition.
