# Design mode v2 — Phase 6c (FINAL PHASE): Offscreen snapshots for off-live-set component cards — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-12-01, `7d94b7139`).** Initial full Phase 6c plan + Probe 5 empirical verification on `t3/design-mode-v2-p6c` (branched locally from Phase 6b CLEAN `8e684eb59`).
>
> **Revision 2 (2026-12-01), after Opus 5.5 plan review round 1** (`review-p6c-plan-r1.md`: `1B / 7M / 9m / 5n`) and orchestrator approval of both defaults (`S447` flicker-free save refresh + `S444` explicit cancel IPC):
> - **B1 & m7 (S441, S445, Task 1.2, 3.2, 4.1, 5.1, 6.2):** Align snapshot color scheme strictly with live component cards — main computes authoritative `appScheme: "light" | "dark"` via `appearancePreview.effective(normalizeAppearanceConfig(settings.appearance))` + `nativeTheme.shouldUseDarkColors` (matching `:root[data-appearance-scheme]` across saved, previewed, and system themes), emulates `prefers-color-scheme` with `appScheme` post-`loadURL`, runs `APP_EXPORT_DARK_SCRIPT` only when `frame.colorScheme === "dark"`, fails closed (`reason: "failed"`, never caching a wrong-scheme image) if CDP attach/command fails, keys snapshots on `appScheme` via `subscribeAppliedAppearanceScheme` / `readAppliedAppearanceScheme`, and asserts Dark-appearance parity in E2E Scenario A.
> - **M1 & m9 (S445, S446, Task 4.1, 5.1):** Tag `FrameSnapshotCache` entries with `source: "screen" | "offscreen"` and add non-touching `peek(frameId, key)` (zero LRU mutation during pan/zoom). Screen captures from retiring/post-load still display during gaps (zero flicker) while `selectOffLiveComponentTargets` skips a card only when `peek(frameId, key)?.source === "offscreen"`.
> - **M2 (S446, Task 5.1):** Move `boardSaveGenerations` into a module-level singleton store keyed by `${workspaceId}\u0000${appRoot}` beside `designFrameSnapshots`, subscribed permanently once so saves arriving while the canvas is unmounted still bump `saveGen` and invalidate stale snapshots on remount.
> - **M3 (S446, S447, Task 5.1):** Add a trailing save-settle window (`COMPONENT_SNAPSHOT_SAVE_SETTLE_MS = 850 ms`) after the last `designCanvas:appSaved` per `(workspaceId, appRoot)` (keeping the S447 previous-gen image during settle) plus one bounded delayed recheck (`COMPONENT_SNAPSHOT_SAVE_RECHECK_MS = 1000 ms`) if a save recapture returns identical PNG bytes to the previous generation.
> - **M4 (S443, S444, S446, Task 2.1, 3.2, 5.1):** Scope `cancelFrames(workspaceId, senderId, frameIds?)` strictly to the requesting sender so Window A cannot cancel Window B's captures on a shared workspace; reschedule non-locally-cancelled `"canceled"` / `"superseded"` results with 500 ms backoff (capped at 2 retries per `(frameId, key)`).
> - **M5 (S444, Task 2.1, 3.2, 3.4):** Authorize both `captureComponentSnapshot` and `cancelComponentSnapshots` through existing `liveChat(chatId)` (`canFrame(chat)` = design mode on + attended), validate fields with real predicates (`isAppRoot`, `isComponentCanvasFile`, `isComponentExportName`, `isComponentViewportWidth/Height`), and re-check `stillFraming(chat.id, workspaceId)` inside `verifyRunning()` right before opening a window.
> - **M6 & M7 (S448, Task 6.1, 6.2):** Rewrite existing Scenario A `"Not live"` polling/click assertions to track off-live cards cleanly (`no iframe` → `snapshotCount === 2` → click-to-promote by no-iframe), fix `+36 px` title-row box math and `KEEP_LIVE_BONUS` (`1.5×`) hysteresis using `scale: 0.4` (`192×116`, `×1.5 = 33,408 < 45,760`), pick targets dynamically, style `.aiden/canvas/setup.tsx` with outer wrapper `@media` background + fixed `(8, 8)` inset sampling, and add `external` zero-request assertions (`counts.connections === 0`, `paths === []`).
> - **Minors & Nits (`m1–m9`, `n1–n5`):** Specified `WeakMap<object, number>` `senderId` + idempotent `whenSenderResets` (`m1`); returned `{ viewport, appScheme, frameDark }` from capture IPC and guarded `flushCanvas() === false` (`m2`); guarded blank/error-boundary captures via `#aiden-card-root` + `!window.__aidenLastCardError` + `![data-aiden-card-error]` (`m3`); gated live-only chrome (**Show error**, `[data-updated-dot]`, `BlockedLabel`) on `live` (`m4`); used `alt=""` + `sr-only` `"Snapshot. Select to load live."` inside `CanvasNodeChrome`'s `role="group"` with zero tabbable descendants (`m5`); documented & tested skeleton-under-overlay on stopped board + guarded `useRetiringFrame` against `version === ""` (`m6`); embedded both Probe 5 invariants (Dark CDP + `1600×900` X11 post-load `setContentSize`) directly in Scenario A (`m8`); updated `PRODUCT.md:71` + `docs/design-mode.md:233,236` (`n2`); awaited `live.clearSettled?.(origin)` before opening snapshot window (`n3`); treated `AppExportTimeout` as retryable once (`"timeout"`, 1500 ms backoff) (`n4`); documented monorepo workspace-root `setup.tsx` save-watch limit (`n5`).
>
> **Revision 3 (2026-12-01), folding Opus 5.5 plan review round 2** (`review-p6c-plan-r2.md`: `0B / 1M / 4m / 3n`):
> - **R2-M1 (Task 2.1):** Key queue supersedence on `(workspaceId, senderId, frameId)` so two windows open on the same workspace requesting the same card never abort each other.
> - **R2-m1 (Task 6.1):** Remove inline `background` from `tests/fixtures/design-live-components/.aiden/canvas/setup.tsx` and place both light `@media` breakpoints (`#fef3c7` ≤ 320 px, `#dbeafe` 321–1400 px, `#ede9fe` ≥ 1401 px) and dark (`#111827`) inside `<style>` keyed on plain `[data-setup-wrapper]` (compatible with Scenario B's `v1` → `v2` rewrite).
> - **R2-m2 (Task 6.2):** Extend `shootThemes` with an optional per-variant `ready` wait callback so `p6c-snapshots-{light,dark,berry}` waits for both off-live `img[data-component-snapshot="true"]` elements to match each variant's scheme before shooting.
> - **R2-m3 (Task 6.2):** Execute the 3-color `@media` proof in exact order: (1) `Large` at `480×200` @ `scale: 0.4` (`#dbeafe`) alongside `ExtraSmall` at `260×140` @ `1` (`#fef3c7`), then (2) `ExtraSmall` at `1600×900` @ `scale: 0.1` (`#ede9fe`).
> - **R2-m4 (Task 6.2):** For Dark parity, pass `{ ...savedAppearance, mode: "dark" }` to `settings:previewAppearance` and assert both a live card's `[data-color-scheme="dark"]` AND the off-live snapshot's `#111827` inset pixel.
> - **R2-n1 (Task 5.1):** Keep separate retry counters per `(frameId, key)` for foreign `canceled`/`superseded` (max 2, 500 ms) vs cold-compile `timeout` (max 1, 1500 ms), continuing the batch to subsequent targets on per-card transient failures.
> - **R2-n2 (Task 5.1):** Reuse `flushCanvas`, fresh `stamp`, rendered-metadata validation, and still-eligible/same-key checks in the 1-shot identical-bytes save recheck.
> - **R2-n3 (S443):** Note that `nativeTheme.shouldUseDarkColors` alone matches `appearancePreview.effective(...)` once `use-theme.ts` updates `themeSource`.

**Goal (Phase 6c — FINAL PHASE):** populate crisp PNG snapshots for visible `component` frames outside the canvas's 6-live iframe cap (§6.7, §9 scale work, S400/M3/n3), replacing Phase 6a's `"Not live"` placeholder when a snapshot is available while preserving `"Not live"` as a clean fallback (while capturing, below zoom floor, or if an uncompressible capture exceeds 512 KiB) and refreshing automatically on workspace file saves and appearance changes:
- **Sequential per-card offscreen capture (no `/__aiden/board` mega-page, M3).** A global sequential queue (`main/services/design-canvas/components/component-snapshot-queue.ts`, concurrency 1, max 24 queued, zero retained PNG buffers in main) renders each visible off-live component card's own main-derived `origin + cardPath` at its own exact `frame.viewport` width/height, effective `appScheme`, and `frame.colorScheme` through the hardened `renderAppFrame` window pipeline (`app-export.ts` + `app-export-core.ts`: `withAppExportRegistration`, `guardAppExportContents`, CSP `sandbox`, loopback-only filter, all permissions denied, downloads/popups/Bluetooth denied).
- **Per-capture `designFrameZoomGate`, scheme parity & Probe 5 Linux/X11 invariants (B1, M3).** Enters `designFrameZoomGate.enter(1, signal)` strictly around each individual capture (never holding a long-lived window across cards that could starve 2× file-frame PNG exports). Calls `window.setContentSize(viewport.width, viewport.height)` **after** `loadURL` (bypassing Linux/X11's initial `1279×1023` window-creation clamp, proved in Probe 5), attaches CDP `Emulation.setEmulatedMedia` **after** `loadURL` (never pre-load, which hung indefinitely in Probe 5) using main's authoritative effective `appScheme` (matching live iframes' `prefers-color-scheme`), runs `APP_EXPORT_DARK_SCRIPT` only when `frame.colorScheme === "dark"`, fails closed if CDP fails (never caching wrong-scheme pixels), guards against blank/error-boundary mounts, and detaches CDP in `finally`.
- **512 KiB PNG byte cap & `NativeImage.resize` downscale (n3).** `encodeBoundedSnapshotPng` downscales oversized captures (`> 512 KiB`) iteratively via `NativeImage.resize({ width, height, quality: "good" })` up to 6 steps preserving aspect ratio, or skips cleanly with `{ error: "too-large" }` (falling back to `"Not live"`) if still over cap.
- **IPC contract, authorization & sender-scoped cancellation (M4, M5).** Adds `designCanvas:captureComponentSnapshot` and `designCanvas:cancelComponentSnapshots` under the existing `"designCanvas:"` preload prefix, gated strictly behind `designLiveEnabled()` (`live-off` under `AIDEN_DESIGN_LIVE=0`) and `liveChat(chatId)` (`canFrame(chat)` = design mode on + attended), validating frame fields with real predicates (`isAppRoot`, `isComponentCanvasFile`, `isComponentExportName`, `isComponentViewportWidth/Height`), re-verifying `stillFraming` + `runningBoardOrigin` immediately before opening a window, scoping `cancelFrames` to the requesting `senderId`, and cancelling on newer `(workspaceId, frameId)` request, board stop/crash/restart (`since`/`origin` change), workspace removal, renderer reload/crash/close (`whenSenderResets`), canvas page/chat switch, card promotion into `live`, zoom drop below `0.25`, and app `will-quit`.
- **Renderer cache, zoom floor, module-level save generations & flicker-free refresh (M1–M4).** Widens `FrameSnapshotCache` (`renderer/design/frame-snapshots.ts`) with `number | string` keys, `source: "screen" | "offscreen"`, non-touching `peek`, and a 24 MiB total data-URL LRU byte budget alongside the 60-entry limit. Keys component snapshots on `componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark })`. Holds `saveGen` + `lastSavedAt` in a module-level singleton store so saves during unmount invalidate stale snapshots, applies an `850 ms` trailing save-settle window (+ 1 bounded `1000 ms` identical-bytes recheck) so Vite sees edits before recapture, aligns offscreen scheduling strictly with `DESIGN_LIVE_MIN_ZOOM` (`0.25`), renders crisp unobstructed `<img data-component-snapshot="true" alt="">` + `sr-only` status on off-live `ComponentNode` cards, and keeps live-only chrome gated on `live`.
- **Offline Electron E2E & docs (M6, M7, m8).** Extends `tests/e2e/design-live-components.spec.ts` Scenario A to assert off-live cards render distinct non-blank snapshots at distinct `@media` breakpoints (including a `1600×900` X11-clamp-proving viewport at `scale: 0.1` and a `480×200` wide card at `scale: 0.4`), match Dark appearance parity (`#111827`), refresh on `Button.tsx` save, promote to live on click, make `0` external requests (`external.counts.connections === 0`), and pass axe + Light/Dark/Berry screenshots. Updates `docs/design-mode.md`, `PRODUCT.md`, `docs/plans/README.md`, live-app spec `S440–S448`, and `.memory/design-mode.md`.

**Architecture (Phase 6c):**
- **Main — Hardened snapshot capture & bounded PNG encoding (`main/services/design-canvas/app-frames/`):**
  - `app-export-core.ts` (+ `.test.ts`): exports `COMPONENT_SNAPSHOT_MAX_BYTES` (`512 * 1024`), `COMPONENT_SNAPSHOT_TIMEOUT_MS` (`15_000`), `COMPONENT_SNAPSHOT_QUIET_MS` (`250`), `COMPONENT_SNAPSHOT_SETTLE_CAP_MS` (`8_000`), `COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS` (`6`), `COMPONENT_SNAPSHOT_MIN_SIDE` (`32`), `COMPONENT_SNAPSHOT_READY_SCRIPT`, `SnapshotNativeImage`, `BoundedSnapshotPngResult`, and pure injectable `encodeBoundedSnapshotPng(image, maxBytes)`.
  - `app-export.ts`: exports `ComponentSnapshotRenderRequest`, `ComponentSnapshotRenderResult`, and `renderComponentSnapshot(request, registry, signal)` sharing `appExportWindowOptions`, `markAuxiliaryWindow`, `guardAppExportContents`, `withAppExportRegistration`, `waitForQuietNetwork`, `APP_EXPORT_SETTLE_SCRIPT`, `APP_EXPORT_DARK_SCRIPT`, and per-capture `designFrameZoomGate.enter(1, signal)`.
- **Main — Sequential snapshot queue & lifecycle (`main/services/design-canvas/components/` & `main/services/design-canvas/`):**
  - `components/component-snapshot-queue.ts` (new, pure injectable) + `components/component-snapshot-queue.test.ts` (new): `createComponentSnapshotQueue` / `ComponentSnapshotQueue` with global concurrency 1, max 24 queued (dropping oldest queued as `"superseded"`), `(workspaceId, frameId)` supersedence (cancelling queued or aborting in-flight), pre-run `verifyRunning(): Promise<"ok" | "app-not-running" | "unavailable">` + `clearSettled` hook, `syncBoardStatus`, `cancelBoard`, `cancelWorkspace`, `cancelSender`, sender-scoped `cancelFrames(workspaceId, senderId, frameIds?)`, and `dispose`.
  - `main/services/design-canvas/main.ts`: instantiates `designComponentSnapshots`, subscribes `designBoardServers.onStatus` → `syncBoardStatus`, cancels on `designCanvasWorkspaceCleanup.forgetWorkspace`.
  - `main/index.ts`: calls `designComponentSnapshots.dispose()` on `will-quit` alongside `designBoardServers.dispose()`.
- **Main — IPC handlers & preload bridge (`main/handlers/` & `renderer/lib/ipc.ts`):**
  - `main/handlers/design-canvas.ts` (+ `.test.ts`) & `main/handlers/design-canvas-main.ts`: registers `designCanvas:captureComponentSnapshot` and `designCanvas:cancelComponentSnapshots`, gated behind `deps.enabled()` + `deps.appFrames?.enabled()` + `liveChat(chatId)`, authoritative `effectiveAppScheme()` from `appearancePreview.effective(...)` + `nativeTheme.shouldUseDarkColors`, real field predicates, `stillFraming` + `runningBoardOrigin` + `clearSettled` pre-run verification, `WeakMap<object, number>` sender IDs + idempotent `whenSenderResets(event, "componentSnapshots", ...)`, returning `{ dataUrl, origin, viewport, appScheme, frameDark, width, height, bytes }` or `{ error }`.
  - `renderer/lib/ipc.ts`: adds `captureComponentSnapshot` and `cancelComponentSnapshots` to `designCanvasApi` (`"designCanvas:"` already allowlisted in `renderer/preload-channels.ts:19`).
- **Renderer — Cache, scheduler & `ComponentNode` (`renderer/design/`):**
  - `renderer/design/frame-snapshots.ts` (+ `.test.ts`) & `renderer/design/nodes/frame-parts.tsx`: widens `version` to `FrameSnapshotKey = number | string`, adds `source: "screen" | "offscreen"`, non-touching `peek(frameId, key)`, `componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark })`, `DESIGN_SNAPSHOT_MAX_TOTAL_BYTES` (`24 * 1024 * 1024`) incremental LRU byte cap, and guards `useRetiringFrame` against `version === ""`.
  - `renderer/design/component-snapshots.ts` (new) + `renderer/design/component-snapshots.test.tsx` (new): module-level `boardSaveGenerations` store (surviving unmounts), `useAppliedAppearanceScheme` (wrapping `renderer/lib/appearance-runtime.ts`), `selectOffLiveComponentTargets` (strict `DESIGN_LIVE_MIN_ZOOM = 0.25` floor, `peek()?.source === "offscreen"` check, visible area sort, max 24 batch), and `useComponentSnapshots` (150 ms pan debounce, 850 ms trailing save settle + 1 bounded 1000 ms identical-bytes recheck, `flushCanvas()` boolean check, rendered-metadata validation, bounded retry for foreign `canceled`/`superseded` & cold-compile `timeout`, automatic sender-scoped cancellation).
  - `renderer/design/nodes/design-node-context.ts`, `renderer/design/nodes/component-node.tsx` (+ `.test.tsx`), `renderer/design/design-canvas.tsx`: threads `boardSaveGen`, `appScheme`, and `componentSnapshotSkipped` into `ComponentNodeView`; renders crisp unobstructed `<img data-component-snapshot="true" alt="">` + `sr-only` status when an off-live snapshot is available; gates live-only chrome on `live`; preserves previous-`saveGen` snapshot during save settle/refresh; renders `FrameSkeleton` under status overlays when board is stopped/crashed/etc.

**Tech Stack:** Electron 43.8.4, React 19.2.7, `@xyflow/react` 12.11.6, TypeScript, `tsx --test`, `@testing-library/react`, happy-dom, Playwright Electron in Cua Space (`CUA_SPACE=aiden-p6c-e2e`).

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md) (§6.7, §8 row 6, §9, S73, S76, S390, S396, S400, S403, S408, S413).

**Earlier plans:** [3a](2026-11-24-design-mode-v2-p3a-live-frames.md), [4a](2026-11-29-design-mode-v2-p4-see-and-point.md), [6a](2026-11-30-design-mode-v2-p6-component-cards.md), [6b](2026-12-01-design-mode-v2-p6b-next-runtime-design-md.md), [7](2026-11-30-design-mode-v2-p7-launch.md).

**Stacking:**
- Branch: `t3/design-mode-v2-p6c`, created locally from local `t3/design-mode-v2-p6b` (`8e684eb59`, Phase 6b CLEAN).
- **Release hold:** Do NOT `git push`, open PRs, or trigger/rerun CI while the shared CI runners are running a release. Commit locally only.
- When `t3/design-mode-v2-p6b` moves or lands on `origin/main`, merge it into `t3/design-mode-v2-p6c` (never rebase); resolve conflicts in `package.json`, `scripts/ci-test-registry.json`, `scripts/ci-e2e-spec-map.json`, and `docs/plans/README.md` by union.

---

## Scope

**In (Phase 6c — this plan):**
- Pre-build Spike Gate (**Probe 5**) — **completed on Linux arm64 under `xvfb-run` in Cua Space `aiden-p6c-probe` before plan finalization (12/12 checks PASS; see Spike Outcomes below)**, with both Linux/xvfb invariants additionally locked in automated E2E Scenario A (`m8`).
- Pure bounded PNG encoder (`encodeBoundedSnapshotPng`, `512 KiB` cap, max 6 `NativeImage.resize` steps, clean `"too-large"` skip) in `app-export-core.ts` and hardened `renderComponentSnapshot` in `app-export.ts` (per-capture `designFrameZoomGate.enter(1, signal)`, post-load `setContentSize`, post-load CDP `Emulation.setEmulatedMedia` using authoritative `appScheme` failing closed on CDP error, `APP_EXPORT_DARK_SCRIPT` only for `frame.colorScheme === "dark"`, blank/error-boundary guard, exact viewport `capturePage(rect, { stayHidden: true })`, abort-immediate window destroy).
- Sequential global queue `main/services/design-canvas/components/component-snapshot-queue.ts` (concurrency 1, max 24 queued, `(workspaceId, frameId)` supersedence, pre-run `verifyRunning` + `clearSettled` check, sender-scoped `cancelFrames`, cancellation on board stop/restart/workspace forget/sender reset/quit).
- Main IPC handlers (`designCanvas:captureComponentSnapshot`, `designCanvas:cancelComponentSnapshots`) gated behind `designLiveEnabled()` + `liveChat(chatId)` + real field predicates + `stillFraming` re-check + `renderer/lib/ipc.ts` wrappers.
- `FrameSnapshotCache` key widening (`number | string`), `source: "screen" | "offscreen"`, non-touching `peek`, `componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark })`, 24 MiB total byte-budget LRU cap, and `useRetiringFrame` empty-key guard.
- Renderer scheduler `renderer/design/component-snapshots.ts` (module-level `boardSaveGenerations` store, `useAppliedAppearanceScheme`, zoom floor `DESIGN_LIVE_MIN_ZOOM = 0.25`, 150 ms pan debounce, 850 ms trailing save settle + 1 bounded 1000 ms identical-bytes recheck, `flushCanvas()` boolean check, rendered-metadata validation, bounded retry for foreign `canceled`/`superseded` & cold-compile `timeout`, sender-scoped cancellation) and `ComponentNodeView` crisp snapshot rendering (with `alt=""` + `sr-only` status, live-only chrome gated on `live`, and `"Not live"` fallback).
- Offline Electron E2E extension to `tests/e2e/design-live-components.spec.ts` Scenario A (rewritten off-live polling, distinct `@media` breakpoints incl. `1600×900` X11-clamp proof & `480×200` `scale: 0.4` wide card, Dark appearance parity `#111827`, `Button.tsx` save refresh, click-to-promote, `external` 0-request assertion, Light/Dark/Berry screenshots + axe) and `scripts/ci-e2e-spec-map.json` mapping.
- Docs (`docs/design-mode.md`, `PRODUCT.md`, `docs/plans/README.md`, spec `S440–S448`, `.memory/design-mode.md`).

**Out of scope for Phase 6c:**
- Offscreen snapshots for regular live app route frames (`kind: "app"`), static `file` frames, or `artifact` frames (they keep their existing retiring on-screen capture behavior).
- Changing live component iframes' `prefers-color-scheme` behavior (live iframes already follow Aiden's appearance via `:root` `color-scheme` / `nativeTheme.themeSource`, and `frame.colorScheme === "dark"` uses the bridge `set-scheme` — Phase 6c matches live behavior exactly per B1).
- Multi-card `/__aiden/board` mega-page or pooled long-lived hidden `BrowserWindow` (explicitly rejected per M3).
- Disk persistence of snapshots across app restarts (`FrameSnapshotCache` remains memory-only for the current app run).
- Watching workspace-root `.aiden/canvas/setup.*` outside `appRoot` in monorepos (documented as a known limit per `n5`).
- Raising the 6-live iframe cap (`DESIGN_LIVE_LIMIT = 6` stays unchanged).
- New analytics events (zero files touched in `main/services/analytics/`), onboarding/art changes, or Remote/iOS/Android/`aiden serve` CLI changes (desktop-only).

---

## Pre-build Spike Outcomes (Probe 5 — Completed 2026-12-01)

Executed on **Linux arm64** inside an isolated Cua Space (`CUA_SPACE=aiden-p6c-probe`, gVisor, `xvfb-run --auto-servernum dbus-run-session`, **Electron 43.8.4**, Node `v24.22.1` inside Electron / `v22.23.4` outer runner; Space deleted and temp probe scripts removed after run) importing the real `appExportWindowOptions`, `guardAppExportContents`, `withAppExportRegistration`, `waitForQuietNetwork`, `APP_EXPORT_SETTLE_SCRIPT`, `APP_EXPORT_DARK_SCRIPT`, `abortableSleep`, `AppFrameRegistry`, and `createDesignZoomGate` directly from commit `8e684eb59`. Both empirical invariants are also locked permanently in automated E2E Scenario A (`m8`, Task 6.2) so future Electron upgrades re-verify them in CI.

### Critical Empirical Findings (discovered & verified in Probe 5)

1. **CDP `Emulation.setEmulatedMedia` MUST run post-`loadURL` (never pre-`loadURL`).**
   - In run 1, calling `contents.debugger.attach("1.3")` + `contents.debugger.sendCommand("Emulation.setEmulatedMedia", ...)` **before** `win.loadURL(...)` hung indefinitely until the `AppExportTimeout` (15 s / 30 s) because no renderer frame had committed yet in the hidden `BrowserWindow`.
   - Moving `attach("1.3")` + `Emulation.setEmulatedMedia` **immediately after `win.loadURL(...)` resolves** completed in **2–4 ms** across all 7 sequential captures with **0 hangs**, accurately toggled both CSS `@media (prefers-color-scheme: dark)` and `window.matchMedia("(prefers-color-scheme: dark)").matches` (driving `.aiden/canvas/setup.tsx`'s `colorScheme` prop), and showed **zero leakage** to subsequent light captures.
2. **Post-load `win.setContentSize(width, height)` is REQUIRED on Linux/X11 for viewports larger than the xvfb screen.**
   - In run 2 (without `setContentSize`), Linux X11 clamped initial `BrowserWindow` creation for `1600×1200` and `4000×4000` to `1279×1023` (1 px below xvfb's `1280×1024` screen) despite `enableLargerThanScreen: true`.
   - In run 3, calling `win.setContentSize(viewport.width, viewport.height)` after `loadURL` (matching `app-export.ts:64`) gave exact `innerDims` and `capturedSize` of **`1600×1200`** and **`4000×4000`** with zero hangs and exact `@media` layout.

### Probe 5 Exact Measurements (Run 3 — **12/12 checks PASS, exit 0**)

| Case | Viewport & Scheme | `innerDims` / `capturedSize` | `@media` / Swatch RGB Proof | Raw PNG Bytes | Final PNG Bytes (Steps) | Capture ms / Total ms | Result |
|---|---|---|---|---:|---:|---:|---|
| **C1** `narrow-280x160-light` | `280×160` light | `280×160` / `280×160` | center `[220,38,38]` (`#dc2626` `@media max-width:300px`), media `[250,204,21]`, class `[255,255,255]`, `matchMediaDark: false` | `570 B` | `570 B` (0) | `205 ms` / `694 ms` | **PASS** |
| **C2** `medium-390x600-light` | `390×600` light | `390×600` / `390×600` | center `[22,163,74]` (`#16a34a` `@media 301–500px`), media `[250,204,21]`, `matchMediaDark: false` | `2,080 B` | `2,080 B` (0) | `169 ms` / `587 ms` | **PASS** |
| **C3** `wide-640x320-light` | `640×320` light | `640×320` / `640×320` | center `[37,99,235]` (`#2563eb` `@media min-width:501px`), media `[250,204,21]`, `matchMediaDark: false` | `1,369 B` | `1,369 B` (0) | `186 ms` / `590 ms` | **PASS** |
| **C4** `medium-390x600-dark` | `390×600` dark | `390×600` / `390×600` | center `[22,163,74]` (`#16a34a`), media `[124,58,237]` (`#7c3aed` `prefers-color-scheme:dark`), class `[6,182,212]` (`#06b6d4` `APP_EXPORT_DARK_SCRIPT`), `matchMediaDark: true` | `2,081 B` | `2,081 B` (0) | `260 ms` / `656 ms` | **PASS** |
| **C5** `narrow-280x160-light-after-dark` | `280×160` light | `280×160` / `280×160` | center `[220,38,38]`, media `[250,204,21]`, class `[255,255,255]`, `matchMediaDark: false` (zero dark leak) | `570 B` | `570 B` (0) | `185 ms` / `593 ms` | **PASS** |
| **C6** `oversized-1600x1200-noise` | `1600×1200` light (xorshift32 noise canvas) | `1600×1200` / `1600×1200` | High-entropy noise exceeding 512 KiB; resized to `423×317` (preserving 4:3 aspect ratio) | `5,428,278 B` (5.18 MiB) | `330,553 B` (322.8 KiB, **1 step**) | `17 ms` / `565 ms` | **PASS** |
| **C7** `max-4000x4000-responsive` | `4000×4000` light | `4000×4000` / `4000×4000` | center `[37,99,235]` (`#2563eb`), `fitsCap: true`, zero hang/OOM | `56,468 B` | `56,468 B` (0) | `231 ms` / `727 ms` | **PASS** |
| **Zoom gate** | Interleaved `enter(1)` → queued `enter(2)` → queued `enter(1)` | N/A | Order observed: `["enter-1a", "enter-2", "enter-1b"]` (2× export admitted ahead of second 1× capture) | N/A | N/A | `0 ms` wait | **PASS** |

- **Gate verdict:** **GO for Phase 6c.** Typical per-card offscreen capture latency on Linux arm64 under software rendering (`--disable-gpu` + `xvfb-run`) is **565–727 ms** with zero hangs.

---

## What exists today (checked against `8e684eb59`, Phase 6b CLEAN)

Named symbols win over line numbers.

| Area | Fact | Evidence |
|---|---|---|
| Hardened app export window | `renderAppFrame(request, registry)` enters `designFrameZoomGate.enter(1)`, builds `new BrowserWindow(appExportWindowOptions(viewport))`, calls `markAuxiliaryWindow`, `guardAppExportContents(contents, origin)`, `withAppExportRegistration`, `loadURL`, `APP_EXPORT_DARK_SCRIPT`, `waitForQuietNetwork`, `APP_EXPORT_SETTLE_SCRIPT`, `setContentSize`, and `capturePage(rect, { stayHidden: true })`. | `main/services/design-canvas/app-frames/app-export.ts:28-84`, `app-export-core.ts:13-237` |
| Zoom gate | `designFrameZoomGate = createDesignZoomGate()` in `frame-render.ts:51-52`; `zoom-gate.ts:42-71` supports `enter(wanted, signal)` with FIFO admission across zoom levels. | `main/services/design-canvas/frame-render.ts:51-52`, `zoom-gate.ts:10-73` |
| Effective appearance scheme (main & renderer) | In main, `appearancePreview.effective(normalizeAppearanceConfig((await configStore.getSettings()).appearance))` tracks both saved AND `settings:previewAppearance` modes (`light \| dark \| system`, falling back to `nativeTheme.shouldUseDarkColors` for `system`). In renderer, `readAppliedAppearanceScheme()` and `subscribeAppliedAppearanceScheme(onChange)` observe `:root[data-appearance-scheme]`, and `applyAppearanceConfig` sets `root.style.colorScheme = scheme` (driving live iframes' `prefers-color-scheme`). | `main/handlers/providers.ts:278-290`, `main/services/settings-application-effects.ts:11`, `renderer/lib/appearance-runtime.ts:203-216,251-254` |
| Card mount & live dark mode | `Mount()` in `board-runner-core.ts:551-566` reads `window.matchMedia("(prefers-color-scheme: dark)")` to pass `colorScheme` to `Setup`; renders inside `#aiden-card-root` and sets `window.__aidenLastCardError` + `[data-aiden-card-error]` on render throws. Live `ComponentNodeView` posts bridge `set-scheme` only when `frame.colorScheme === "dark"`, setting `color-scheme`, `data-theme="dark"`, and `.dark` on `<html>`. | `main/services/design-canvas/components/board-runner-core.ts:528-571`, `app-frames/app-bridge-source.ts:595-609`, `renderer/design/nodes/component-node.tsx:321-323,376-382` |
| Authorization & predicates | `design-canvas.ts` provides `liveChat(chatId)` (`live.enabled()` + `canFrame(chat)` = design mode on + attended) and `stillFraming(chatId, workspaceId)`, plus `live.clearSettled?.(origin)`. `component-frame.ts` exports `isComponentCanvasFile`, `isComponentExportName`, `isComponentViewportWidth`, `isComponentViewportHeight`, `componentCardPath`, `componentFrameBox` (`viewport × scale + 36 px` title row). | `main/handlers/design-canvas.ts:949-1011`, `renderer/shared/design-canvas/component-frame.ts:63-102` |
| Kind-strict board origin, status & save watch | `runningBoardOrigin(live, workspaceId, appRoot)` checks `snapshot.boards` + `boardForOrigin(origin)`. `designBoardServers.onStatus` emits `DesignBoardSnapshot` (`since` changes only on phase transitions) and syncs `designAppSaveWatcher.syncBoards(snapshot)` (emitting `designCanvas:appSaved`). | `main/services/design-canvas/app-frames/running-app-origin.ts:37-51`, `components/board-server-main.ts:315-318,850-934`, `main/services/design-canvas/main.ts:579-597` |
| Sender resets, cleanup & preload | `createSenderResets()` (`design-canvas-sender-resets.ts:15-41`) runs named callbacks on `did-navigate`, `render-process-gone`, `destroyed`; `senderOf(event)` returns `event.sender`. `designCanvasWorkspaceCleanup.forgetWorkspace` cleans per-workspace state. `main/index.ts:480` calls `designBoardServers.dispose()`. `"designCanvas:"` is allowlisted in `renderer/preload-channels.ts:19`. | `main/handlers/design-canvas-sender-resets.ts:15-41`, `main/handlers/design-canvas-main.ts:145-146`, `main/services/design-canvas/main.ts:184-200`, `renderer/preload-channels.ts:19` |
| Renderer snapshot cache, live set & node chrome | `FrameSnapshotCache` (`DESIGN_SNAPSHOT_LIMIT = 60`, module singleton `designFrameSnapshots`) keys by `frameId` + numeric `version`; `get` mutates LRU order. `selectLiveFrames` uses `DESIGN_LIVE_LIMIT = 6`, `DESIGN_LIVE_MIN_ZOOM = 0.25`, `KEEP_LIVE_BONUS = 1.5`. `CanvasNodeChrome` wraps frames in `role="group" aria-label={title}`. `ComponentNodeView` currently renders `"Not live"` unconditionally when `!live`, and shows `feedback.errorHidden` / `[data-updated-dot]` / `BlockedLabel` without a `live` gate. | `renderer/design/frame-snapshots.ts:9-126`, `renderer/design/live-set-core.ts:8-58`, `renderer/canvas/canvas-node-chrome.tsx:32-33`, `renderer/design/nodes/component-node.tsx:101-144,487-509,749-798` |
| E2E fixture & Scenario A | `tests/fixtures/design-live-components/` has 8 exports in `Button.canvas.tsx` (`Primary`..`ExtraSmall`, `260×140` → box `260×176` = 45,760 px²) and `.aiden/canvas/setup.tsx` (`padding: 16`, `background: colorScheme === "dark" ? "#111827" : "#ffffff"`). `design-live-components.spec.ts` Scenario A polls `{ liveCount: 6, notLiveCount: 2 }` via `getByText("Not live")`, picks `cappedTitle` via `"Not live"`, and omits `external`. | `tests/fixtures/design-live-components/.aiden/canvas/setup.tsx:1-31`, `tests/e2e/design-live-components.spec.ts:141-252` |

---

## Decisions (`S440–S448`)

Numbers `S390–S413` belong to Phase 6a and `S420–S430` belong to Phase 6b (`S431–S439` left spare). Phase 6c owns **`S440–S448`**:

| # | Decision | Spec ref |
|---|---|---|
| **S440** | **Sequential per-card offscreen snapshot architecture & Probe 5 gate (M3, m8).** Visible off-live `component` frames outside the 6-live iframe cap render crisp PNG snapshots one card at a time from each card's own main-derived `origin + cardPath` at its own exact `frame.viewport` width/height — never via a shared `/__aiden/board` mega-page. Validated by Probe 5 on Linux arm64 (`xvfb-run`, Electron 43.8.4, Cua Space `aiden-p6c-probe`, 12/12 PASS, 565–727 ms/capture, zero hangs), with both Linux/xvfb invariants (post-load CDP dark emulation and post-load `setContentSize` > 1280 px) permanently regression-tested in E2E Scenario A (`m8`). | §6.7, §9, S400, S403, M3, m8 |
| **S441** | **Hardened `renderComponentSnapshot`, scheme parity, blank/error guard & per-capture `designFrameZoomGate` (B1, M3, m3, m7, n3, n4).** `app-export.ts` exports `renderComponentSnapshot(request, registry, signal)` reusing `appExportWindowOptions`, `markAuxiliaryWindow`, `guardAppExportContents`, `withAppExportRegistration` (CSP `sandbox`, loopback filter, all-permissions deny layer, download cancellation), `waitForQuietNetwork` (`quietMs: 250`, `capMs: 8_000`), `APP_EXPORT_SETTLE_SCRIPT`, and `APP_EXPORT_DARK_SCRIPT` with timeout `15_000 ms`. Before opening the window, main awaits `live.clearSettled?.(origin)` (matching `appFrameMount` S76, `n3`). Enters `designFrameZoomGate.enter(1, signal)` strictly around each single capture and releases in `finally` immediately after `window.destroy()` (never starving 2× file-frame exports). Calls `window.setContentSize(viewport.width, viewport.height)` **after** `loadURL` (overcoming Linux/X11's `1279×1023` creation clamp). **Scheme parity (B1, m7):** post-load CDP `Emulation.setEmulatedMedia` sets `prefers-color-scheme` to main's authoritative effective `appScheme` (`appearancePreview.effective(...)` + `nativeTheme.shouldUseDarkColors` for `system`), matching live iframes; `APP_EXPORT_DARK_SCRIPT` runs ONLY when `frame.colorScheme === "dark"`; if CDP `attach("1.3")` or `sendCommand` fails, returns `{ ok: false, reason: "failed" }` (never caching wrong-scheme pixels; detaches in `finally`). **Mount readiness guard (`m3`):** before `capturePage`, evaluates `COMPONENT_SNAPSHOT_READY_SCRIPT` (`Boolean(document.querySelector("#aiden-card-root")?.firstElementChild) && !window.__aidenLastCardError && !document.querySelector("[data-aiden-card-error]")`); if false, returns `{ ok: false, reason: "empty" }` (mapped to `"failed"`, never caching blank cold-compile races or error boundaries as crisp snapshots). Captures exact `{ x: 0, y: 0, width: viewport.width, height: viewport.height }` via `capturePage(rect, { stayHidden: true })` (up to 3 attempts), downscales high-DPI (>1×) captures to `viewport`, never upscales OS-clamped bitmaps, distinguishes `AppExportTimeout` as `{ ok: false, reason: "timeout" }` (`n4`), and destroys the window immediately on `signal` abort. | §6.7, S73, S76, S408, B1, M3, m3, m7, n3, n4 |
| **S442** | **512 KiB PNG byte cap & `NativeImage.resize` downscale (`encodeBoundedSnapshotPng`, n3).** `app-export-core.ts` enforces `COMPONENT_SNAPSHOT_MAX_BYTES = 512 * 1024` (524,288 B) via `encodeBoundedSnapshotPng(image, maxBytes)`. If initial `toPNG().byteLength > maxBytes`, iteratively resizes with `NativeImage.resize({ width, height, quality: "good" })` using conservative step ratio `clamp(0.25, 0.85, sqrt(maxBytes / bytes) * 0.85)` preserving aspect ratio up to `6` steps (stopping at floor `32 px` on either side). If still `> maxBytes`, returns `{ ok: false, reason: "too-large" }` so main answers `{ error: "too-large" }` and the card falls back cleanly to `"Not live"`. | §6.7, n3 |
| **S443** | **Sequential `ComponentSnapshotQueue` with bounded depth, supersedence & sender-scoped cancellation (M3, M4, M5, n4).** `main/services/design-canvas/components/component-snapshot-queue.ts` runs globally at concurrency `1` with max queue depth `COMPONENT_SNAPSHOT_MAX_QUEUED = 24` (evicting the oldest queued job with `{ error: "superseded" }` when full) and retains zero PNG buffers in main after returning. Enqueuing a newer request for `(workspaceId, frameId)` supersedes any older queued or in-flight request for that card (aborting its `AbortController`). Immediately before opening a window, calls `verifyRunning(): Promise<"ok" | "app-not-running" | "unavailable">` (re-authorizing `stillFraming` + `runningBoardOrigin` + `enabled`) and `beforeRender?.()` (`clearSettled`). Maps `AppExportTimeout` / `reason: "timeout"` to `{ error: "timeout" }` (`n4`). **Cancellation scoping (M4):** `cancelFrames(workspaceId, senderId, frameIds?)` cancels ONLY jobs belonging to that `senderId` (so Window A unmounting or zooming out never cancels Window B's captures on a shared workspace). `syncBoardStatus` (board stops, crashes, or changes `origin`/`since`), `cancelWorkspace` (`forgetWorkspace`), `cancelSender` (`whenSenderResets`), and `dispose()` (`will-quit`) cancel all matching jobs cleanly. | §6.7, S408, M3, M4, M5, n4 |
| **S444** | **IPC contract, `liveChat` authorization & rendered-metadata reply (`designCanvas:captureComponentSnapshot` & `designCanvas:cancelComponentSnapshots`, B1, M4, M5, m1, m2).** Both channels sit under the existing `"designCanvas:"` prefix (`renderer/preload-channels.ts`), gated on `deps.enabled()` AND `deps.appFrames?.enabled()` (answering `{ error: "live-off" }` / `false` under `AIDEN_DESIGN_LIVE=0`) AND existing `liveChat(chatId)` (`canFrame(chat)` = design mode on + attended; returning `{ error: "unavailable" }` / `false` otherwise, M5). `captureComponentSnapshot(chatId, frameId)` validates `frameId`, reads `frame` from `deps.store.get`, validates fields with real predicates (`frame.kind === "component"`, `isAppRoot`, `isComponentCanvasFile`, `isComponentExportName`, `isComponentViewportWidth`, `isComponentViewportHeight`, M5), resolves kind-strict `runningBoardOrigin`, reads authoritative `appScheme` via `effectiveAppScheme()`, maps `deps.senderOf(event)` to a numeric `senderId` via a module-level `WeakMap<object, number>` registering `whenSenderResets(event, "componentSnapshots", ...)` (idempotent per sender, `m1`), constructs `${origin}${componentCardPath(...)}` in main, re-checks `stillFraming` + `runningBoardOrigin` inside `verifyRunning()`, awaits `clearSettled`, and returns `{ dataUrl, origin, viewport: { width, height }, appScheme, frameDark, width, height, bytes }` (`m2`) or `{ error: "live-off" \| "app-not-running" \| "too-large" \| "superseded" \| "canceled" \| "timeout" \| "failed" \| "unavailable" }`. `cancelComponentSnapshots(chatId, frameIds?)` authorizes via `liveChat(chatId)`, resolves `senderId`, validates `frameIds` (≤ 64 valid IDs), and calls sender-scoped `cancelFrames(workspaceId, senderId, frameIds)`. | §6.7, S390, S408, B1, M4, M5, m1, m2 |
| **S445** | **`FrameSnapshotCache` composite key, capture source, non-touching `peek` & 24 MiB cap (B1, M1, m6, m9, n3).** Widens `FrameSnapshotCache`, `captureFrameSnapshot`, `useFrameSnapshot`, and `useRetiringFrame` to accept `FrameSnapshotKey = number \| string` (100% backward compatible for numeric versions), guarding `useRetiringFrame` so `version === ""` never writes (`m6`). Tags entries with `source: "screen" \| "offscreen"` (`M1`, default `"screen"` for on-screen captures, `"offscreen"` for offscreen PNGs) and exposes non-touching `peek(frameId, version)` (`m9`, zero LRU reorder). Component cards key snapshots with `componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark })` = `c:${boardRunKey}\|g:${saveGen}\|${viewport.width}x${viewport.height}\|a:${appScheme}\|f:${dark ? "dark" : "light"}` where `boardRunKey = "${board.origin}#${board.since}"` (null when `board.phase !== "running"`, so stopped/restarted board snapshots never linger). Enforces incremental `DESIGN_SNAPSHOT_MAX_TOTAL_BYTES = 24 * 1024 * 1024` (24 MiB) LRU byte cap alongside `DESIGN_SNAPSHOT_LIMIT = 60`. | §6.7, B1, M1, m6, m9, n3 |
| **S446** | **Renderer offscreen scheduler, module-level save store, save settle, zoom floor & retry (`renderer/design/component-snapshots.ts`, B1, M1–M4, m2, m9, n4, n5).** (1) **Module-level `boardSaveGenerations` store (M2):** singleton keyed by `${workspaceId}\u0000${appRoot}` tracking `{ gen, lastSavedAt }` via a single permanent `designCanvasApi.onDesignAppSaved` subscription so saves arriving while the canvas is unmounted still bump `saveGen` and invalidate cached snapshots on remount (known limit `n5`: monorepo workspace-root `.aiden/canvas/setup.*` outside `appRoot` does not fire `appRoot`'s save watch). (2) **Appearance hook (B1):** `useAppliedAppearanceScheme()` reads `:root[data-appearance-scheme]` via `subscribeAppliedAppearanceScheme` / `readAppliedAppearanceScheme` so appearance switches immediately re-key and recapture. (3) **Target selection (`selectOffLiveComponentTargets`, M1, m9):** returns `[]` whenever `!(viewport.zoom >= DESIGN_LIVE_MIN_ZOOM)` (`0.25`), `!designLive`, or `hidden`; skips a card ONLY when `cache.peek(frame.id, key)?.source === "offscreen"` (so screen-sourced retiring captures never block crisp offscreen upgrades, M1) or marked skipped for `key`; orders by visible screen area descending then document order, capped at `24`. (4) **Debouncing & save settle (M3):** debounces pan/zoom by `150 ms`; for targets with `saveGen > 0`, enforces a trailing settle `COMPONENT_SNAPSHOT_SAVE_SETTLE_MS = 850 ms` after `lastSavedAt` so Vite processes edits before recapture; if a save recapture returns identical `dataUrl` bytes to the previous generation's snapshot for that card, schedules one bounded recheck after `1000 ms`. (5) **Flush, metadata validation & bounded retries (M4, m2, n4):** skips the batch if `await flushCanvas()` returns `false`; stores `cache.set(..., "offscreen")` ONLY when returned `{ origin, viewport, appScheme, frameDark }` all match the target; retries non-locally-cancelled `"canceled"` / `"superseded"` (up to 2 retries, 500 ms backoff) and cold-compile `"timeout"` (1 retry, 1500 ms backoff) before marking the key skipped (`"too-large"` and repeated `"failed"`/`"timeout"` mark skipped cleanly until `key` changes). Cancels via sender-scoped `cancelComponentSnapshots` on unmount, chat/workspace/page switch, zoom `< 0.25`, board stop/restart, or card promotion into `live`. | §6.7, B1, M1–M4, m2, m9, n4, n5 |
| **S447** | **`ComponentNode` off-live crisp snapshot, a11y, live-only chrome & status-overlay skeleton (`component-node.tsx`, B1, M1, M3, m4, m5, m6).** When `board?.phase === "running"` and `!live`: if a snapshot is available for the active `boardRunKey` (exact `snapshotKey` from either `"offscreen"` or `"screen"`, OR previous `saveGen` for the same `(boardRunKey, viewport, appScheme, dark)` during save settle/refresh while not skipped), `componentNodeOverlay` returns `null` and `ComponentNodeView` renders `<img data-component-snapshot="true" src={displayedSnapshot} alt="" draggable={false} className="block h-full w-full object-cover object-top" />` plus `<span className="sr-only">Snapshot. Select to load live.</span>` inside `CanvasNodeChrome`'s `role="group" aria-label={title}` (zero tabbable elements added, preserving the node's `focus-visible` ring, `m5`). Clicking selects & promotes the card to live (iframe loads over the snapshot without flashing a skeleton). **Live-only chrome (`m4`):** gate the **Show error** pill, `[data-updated-dot]`, and `<BlockedLabel>` on `live` so dead controls never appear over static snapshots. While capturing initially, below `0.25` zoom with no snapshot, or when skipped/failed, `componentNodeOverlay` keeps `{ title: "Not live", detail: "Click to load this card (up to 6 live frames at once)." }`. **Stopped/non-running board (`m6`):** when `board.phase !== "running"` or `designLive === false`, `boardRunKey` is `null` so status overlays (`"Not running"`, `"Crashed"`, etc.) render over `FrameSkeleton` with zero stale snapshot lingering underneath. | §6.7, S396, B1, M1, M3, m4, m5, m6 |
| **S448** | **Offline Electron E2E, docs & desktop-only boundary (B1, M6, M7, m8, n1, n2).** Rewrites and extends `tests/e2e/design-live-components.spec.ts` Scenario A to: (1) track off-live cards without racing `"Not live"` text disappearance (M6); (2) prove distinct per-card `@media` breakpoints with valid `+36 px` box / `KEEP_LIVE_BONUS` geometry (`scale: 0.4` `480×200` wide card + `260×140` narrow card + `1600×900` `scale: 0.1` card proving post-load Linux/X11 `setContentSize` > 1280 px, M7/m8/n1); (3) prove Dark appearance parity (`#111827` wrapper matching live `[data-color-scheme="dark"]` AND exercising post-load CDP emulation in CI, B1/m8); (4) prove `Button.tsx` save refresh updates off-live pixels; (5) prove click-to-promote by no-iframe; (6) assert `external.counts.connections === 0` and `external.paths === []` (M7); (7) capture Light/Dark/Berry screenshots + axe. Maps new files in `scripts/ci-e2e-spec-map.json`, registers new unit suites in `package.json` + `scripts/ci-test-registry.json`, and updates `docs/design-mode.md` (lines 233 & 236, `n2`), `PRODUCT.md:71` (`n2`), `docs/plans/README.md`, spec `S440–S448`, and `.memory/design-mode.md`. Desktop-only (`darwin \|\| linux`); zero new analytics; zero Remote/iOS/Android/CLI changes. | §6.7, §6.10, §7, §8, B1, M6, M7, m8, n1, n2 |

---

## Implementation Tasks

### Task 1: Bounded PNG encoder & hardened `renderComponentSnapshot` (`S441`, `S442`)

**Files:**
- Modify: `main/services/design-canvas/app-frames/app-export-core.ts`
- Modify: `main/services/design-canvas/app-frames/app-export-core.test.ts`
- Modify: `main/services/design-canvas/app-frames/app-export.ts`

**Steps:**
- [ ] **1.1 Add component snapshot constants, readiness script & `encodeBoundedSnapshotPng` to `main/services/design-canvas/app-frames/app-export-core.ts`:**
  - Export constants:
    - `COMPONENT_SNAPSHOT_MAX_BYTES = 512 * 1024` (524,288 bytes)
    - `COMPONENT_SNAPSHOT_TIMEOUT_MS = 15_000`
    - `COMPONENT_SNAPSHOT_QUIET_MS = 250`
    - `COMPONENT_SNAPSHOT_SETTLE_CAP_MS = 8_000`
    - `COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS = 6`
    - `COMPONENT_SNAPSHOT_MIN_SIDE = 32`
    - `COMPONENT_SNAPSHOT_READY_SCRIPT` (`m3`):
      ```ts
      export const COMPONENT_SNAPSHOT_READY_SCRIPT =
        'Boolean(document.querySelector("#aiden-card-root")?.firstElementChild) && !window.__aidenLastCardError && !document.querySelector("[data-aiden-card-error]")';
      ```
  - Export minimal structural interface `SnapshotNativeImage`:
    ```ts
    export interface SnapshotNativeImage {
      isEmpty(): boolean;
      getSize(): { width: number; height: number };
      resize(options: { width: number; height: number; quality?: "good" | "better" | "best" }): SnapshotNativeImage;
      toPNG(): Buffer;
    }
    ```
  - Export `BoundedSnapshotPngResult`:
    ```ts
    export type BoundedSnapshotPngResult =
      | { ok: true; png: Buffer; width: number; height: number; bytes: number; downscaled: boolean }
      | { ok: false; reason: "empty" | "too-large" };
    ```
  - Implement pure `encodeBoundedSnapshotPng(image: SnapshotNativeImage, maxBytes = COMPONENT_SNAPSHOT_MAX_BYTES): BoundedSnapshotPngResult`:
    1. If `image.isEmpty()` return `{ ok: false, reason: "empty" }`.
    2. Encode `let current = image; let png = current.toPNG(); let size = current.getSize(); let downscaled = false;`.
    3. Loop up to `COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS` while `png.byteLength > maxBytes`:
       - If `size.width <= COMPONENT_SNAPSHOT_MIN_SIDE || size.height <= COMPONENT_SNAPSHOT_MIN_SIDE` break.
       - Compute `ratio = Math.max(0.25, Math.min(0.85, Math.sqrt(maxBytes / png.byteLength) * 0.85))`.
       - Compute `nextW = Math.max(1, Math.round(size.width * ratio))`, `nextH = Math.max(1, Math.round(size.height * ratio))`.
       - If `nextW >= size.width && nextH >= size.height` break.
       - `current = current.resize({ width: nextW, height: nextH, quality: "good" });`
       - `png = current.toPNG(); size = current.getSize(); downscaled = true;`.
    4. If `png.byteLength > maxBytes` return `{ ok: false, reason: "too-large" }`.
    5. Return `{ ok: true, png, width: size.width, height: size.height, bytes: png.byteLength, downscaled }`.
- [ ] **1.2 Add `renderComponentSnapshot` to `main/services/design-canvas/app-frames/app-export.ts`:**
  - Export types:
    ```ts
    export interface ComponentSnapshotRenderRequest {
      url: string;
      origin: string;
      width: number;
      height: number;
      /** Effective Aiden appearance scheme (`prefers-color-scheme`), matching live iframes (B1). */
      appScheme: "light" | "dark";
      /** Per-card Dark toggle (`APP_EXPORT_DARK_SCRIPT`), matching live bridge `set-scheme` (B1). */
      colorScheme?: "light" | "dark";
    }
    export type ComponentSnapshotRenderResult =
      | { ok: true; dataUrl: string; width: number; height: number; bytes: number }
      | { ok: false; reason: "too-large" | "empty" | "timeout" | "failed" };
    ```
  - Implement `renderComponentSnapshot(request, registry, signal?)`:
    1. Enter `const leave = await designFrameZoomGate.enter(1, signal);` — release `leave()` in outer `finally` **strictly after** `window.destroy()` (never held across cards).
    2. Check `signal?.aborted` before creating `new BrowserWindow(appExportWindowOptions(viewport))` + `markAuxiliaryWindow(window)`.
    3. Call `const guard = guardAppExportContents(contents as never, request.origin);`.
    4. Wrap `withAppExportRegistration(live, contents.id, async (inner) => { ... }, { timeoutMs: COMPONENT_SNAPSHOT_TIMEOUT_MS, signal })`, catching `AppExportTimeout` and returning `{ ok: false, reason: "timeout" }` (`n4`; re-throwing `AbortError` so the queue reports `"canceled"` / `"superseded"`):
       - Register an abort listener on `inner` that immediately calls `if (!window.isDestroyed()) window.destroy()` so an aborted `loadURL`, `executeJavaScript`, or `capturePage` unwinds without hanging; clean up the listener in `finally`.
       - Record `startedAt = Date.now()`, await `window.loadURL(request.url)`, call `guard.markLoaded()`.
       - Check `if (inner.aborted)` → throw abort error.
       - **Post-load CDP `appScheme` emulation — fail closed (B1, m7, Probe 5 invariant 1):**
         - Call `contents.debugger.attach("1.3")`, set `cdpAttached = true`, and await `contents.debugger.sendCommand("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: request.appScheme }] })`.
         - If `attach` or `sendCommand` throws (and `!inner.aborted`), return `{ ok: false, reason: "failed" }` — NEVER fall back to caching an OS-scheme image under `request.appScheme`!
         - Always detach in `finally` (`if (cdpAttached && !contents.isDestroyed()) try { contents.debugger.detach(); } catch {}`).
       - **Per-card Dark toggle (B1):** ONLY when `request.colorScheme === "dark"`, await `contents.executeJavaScript(APP_EXPORT_DARK_SCRIPT)`.
       - **Post-load `setContentSize` (Probe 5 invariant 2):** call `window.setContentSize(viewport.width, viewport.height)` so Linux/X11 honors viewports exceeding the xvfb screen size (up to `4000×4000`).
       - Await `waitForQuietNetwork({ lastRequestAt: () => live?.lastExportRequest(contents.id), now: Date.now, sleep: abortableSleep, startedAt, quietMs: COMPONENT_SNAPSHOT_QUIET_MS, capMs: COMPONENT_SNAPSHOT_SETTLE_CAP_MS, signal: inner })`.
       - Await `contents.executeJavaScript(APP_EXPORT_SETTLE_SCRIPT)`.
       - **Mount readiness & error-boundary guard (`m3`):** await `const ready = Boolean(await contents.executeJavaScript(COMPONENT_SNAPSHOT_READY_SCRIPT))`. If `!ready`, return `{ ok: false, reason: "empty" }` (preventing blank cold-compile or error-boundary frames from caching as crisp snapshots).
       - Capture exact viewport `{ x: 0, y: 0, width: viewport.width, height: viewport.height }` via `contents.capturePage(rect, { stayHidden: true })` (up to 3 attempts, `abortableSleep(150, inner)` between empty attempts).
       - If empty after 3 attempts, return `{ ok: false, reason: "empty" }`.
       - High-DPI downscale-only guard: if `got.width > viewport.width || got.height > viewport.height`, resize to `{ width: viewport.width, height: viewport.height, quality: "best" }` (never upscaling an OS-clamped image).
       - Run `encodeBoundedSnapshotPng(image, COMPONENT_SNAPSHOT_MAX_BYTES)`: if `!encoded.ok`, return `{ ok: false, reason: encoded.reason }`; otherwise return `{ ok: true, dataUrl: "data:image/png;base64," + encoded.png.toString("base64"), width: encoded.width, height: encoded.height, bytes: encoded.bytes }`.
- [ ] **1.3 Add unit tests in `main/services/design-canvas/app-frames/app-export-core.test.ts`:**
  - Verify `encodeBoundedSnapshotPng`:
    - Image under 512 KiB passes through untouched (`downscaled: false`, zero `resize` calls).
    - Oversized image (simulated pixel-area-proportional PNG byte count > 512 KiB) downscales in 1–3 steps preserving aspect ratio and returns `{ ok: true, downscaled: true }` with `bytes <= 512 * 1024`.
    - Pathological image whose `toPNG()` stays > 512 KiB even after 6 steps (or at 32 px floor) returns `{ ok: false, reason: "too-large" }`.
    - Empty image returns `{ ok: false, reason: "empty" }`.
  - Verify `COMPONENT_SNAPSHOT_READY_SCRIPT` syntax/logic in a minimal fake DOM/window fixture (empty `#aiden-card-root` → false; populated root + no error → true; `window.__aidenLastCardError` set → false; `[data-aiden-card-error]` present → false).
  - Run: `npx tsx --test main/services/design-canvas/app-frames/app-export-core.test.ts`.

---

### Task 2: Sequential `ComponentSnapshotQueue` (`S443`)

**Files:**
- Create: `main/services/design-canvas/components/component-snapshot-queue.ts`
- Create: `main/services/design-canvas/components/component-snapshot-queue.test.ts`

**Steps:**
- [ ] **2.1 Implement `main/services/design-canvas/components/component-snapshot-queue.ts`:**
  - Export constants: `COMPONENT_SNAPSHOT_MAX_QUEUED = 24`.
  - Export types:
    ```ts
    export type ComponentSnapshotError =
      | "live-off"
      | "app-not-running"
      | "too-large"
      | "superseded"
      | "canceled"
      | "timeout"
      | "failed"
      | "unavailable";

    export type ComponentSnapshotResult =
      | {
          dataUrl: string;
          origin: string;
          viewport: { width: number; height: number };
          appScheme: "light" | "dark";
          frameDark: boolean;
          width: number;
          height: number;
          bytes: number;
        }
      | { error: ComponentSnapshotError };

    export interface ComponentSnapshotJobInput {
      workspaceId: string;
      appRoot: string;
      frameId: string;
      senderId: number;
      origin: string;
      url: string;
      width: number;
      height: number;
      appScheme: "light" | "dark";
      colorScheme?: "light" | "dark";
      /** Re-checked immediately before opening the hidden window (M5). */
      verifyRunning(): Promise<"ok" | "app-not-running" | "unavailable">;
      /** Optional pre-load hook (e.g. awaiting `clearSettled(origin)`, n3). */
      beforeRender?(): Promise<void>;
    }
    ```
  - Export `createComponentSnapshotQueue(deps: { render(req: ComponentSnapshotRenderRequest, signal: AbortSignal): Promise<ComponentSnapshotRenderResult> })` returning `ComponentSnapshotQueue`:
    - `enqueue(job: ComponentSnapshotJobInput): Promise<ComponentSnapshotResult>`:
      - If `disposed`, return `{ error: "canceled" }` immediately.
      - **Supersedence by `(workspaceId, frameId)`:**
        - If a queued job has the same `(workspaceId, frameId)`, remove it from `queue` and resolve its promise with `{ error: "superseded" }`.
        - If the currently active job has the same `(workspaceId, frameId)`, mark its cancel reason `"superseded"` and abort its `AbortController`.
      - **Bounded depth (`COMPONENT_SNAPSHOT_MAX_QUEUED = 24`):** while `queue.length >= COMPONENT_SNAPSHOT_MAX_QUEUED`, shift the oldest queued job and resolve it with `{ error: "superseded" }`.
      - Push the new job to `queue`, kick the sequential pump (`drain()`), and return its promise.
    - `drain()` (strictly 1 active job globally):
      - Pops head job, creates fresh `AbortController`, checks `disposed` / already canceled, awaits `const check = await job.verifyRunning().catch(() => "unavailable" as const)`.
      - If aborted while verifying → resolves `{ error: cancelReason }`; if `check !== "ok"` → resolves `{ error: check }` (`"app-not-running"` or `"unavailable"`) and continues loop without calling `deps.render`.
      - Awaits `job.beforeRender?.().catch(() => undefined)`; checks abort again.
      - Calls `deps.render({ url, origin, width, height, appScheme, colorScheme }, controller.signal)`:
        - If aborted during render → resolves `{ error: cancelReason }` (`"superseded"` or `"canceled"`).
        - If `result.ok` → resolves `{ dataUrl: result.dataUrl, origin: job.origin, viewport: { width: job.width, height: job.height }, appScheme: job.appScheme, frameDark: job.colorScheme === "dark", width: result.width, height: result.height, bytes: result.bytes }` (retains **zero** reference to `dataUrl` in the queue afterwards).
        - If `!result.ok && result.reason === "too-large"` → resolves `{ error: "too-large" }`.
        - If `!result.ok && result.reason === "timeout"` → resolves `{ error: "timeout" }` (`n4`).
        - Otherwise (`"empty"`, `"failed"`, thrown error) → resolves `{ error: "failed" }`.
    - Cancellation methods:
      - `cancelWorkspace(workspaceId: string): void` — cancels queued + aborts active jobs matching `workspaceId` with `"canceled"`.
      - `cancelBoard(workspaceId: string, appRoot: string): void` — cancels queued + aborts active jobs matching `(workspaceId, appRoot)` with `"canceled"`.
      - `cancelSender(senderId: number): void` — cancels queued + aborts active jobs matching `senderId` with `"canceled"`.
      - `cancelFrames(workspaceId: string, senderId: number, frameIds?: ReadonlySet<string>): void` — **sender-scoped (M4)**: cancels queued + aborts active jobs matching `workspaceId && job.senderId === senderId` (all frames for that sender if `frameIds` omitted, else those in `frameIds`) with `"canceled"`. Never cancels another sender's jobs on the shared workspace!
      - `syncBoardStatus(snapshot: DesignBoardSnapshot): void` — tracks running `(workspaceId, appRoot)` → `${origin}#${since}`; for every board in `snapshot.boards` (and previously tracked boards for `snapshot.workspaceId` that vanished), if `phase !== "running"` or `${origin}#${since}` changed, calls `cancelBoard(workspaceId, appRoot)`.
      - `dispose(): void` — sets `disposed = true`, cancels all queued and active jobs with `"canceled"`.
      - `stats(): { active: number; queued: number }` — lightweight inspection for tests.
- [ ] **2.2 Write comprehensive behavioral tests in `main/services/design-canvas/components/component-snapshot-queue.test.ts`:**
  - Strictly sequential execution: enqueue 3 distinct cards with deferred renderers → assert `maxInFlight === 1`, FIFO order, and all 3 resolve with their rendered metadata (`viewport`, `appScheme`, `frameDark`, `origin`, `dataUrl`).
  - Supersedence of queued job AND in-flight job (`AbortSignal` fires, resolves `{ error: "superseded" }`).
  - Queue depth cap (`24`): enqueue 25 while 1 is active → oldest queued resolves `{ error: "superseded" }`.
  - Pre-run `verifyRunning` re-check: returning `"app-not-running"` or `"unavailable"` drops the job without calling `render`; `beforeRender` (`clearSettled`) runs strictly after `verifyRunning === "ok"` and before `render`.
  - `reason: "timeout"` maps cleanly to `{ error: "timeout" }` (`n4`).
  - `syncBoardStatus`: transitioning board from `running` to `stopped`/`crashed` OR restarting with new `since`/`origin` cancels in-flight & queued jobs for that `(workspaceId, appRoot)` without touching another `appRoot` or workspace.
  - **Sender-scoped `cancelFrames` (M4):** Sender 1 and Sender 2 both enqueue jobs on the same `workspaceId`; `cancelFrames(ws, sender1)` cancels ONLY Sender 1's active/queued jobs while Sender 2's job finishes with its snapshot!
  - `cancelWorkspace`, `cancelSender`, and `dispose()` each abort active jobs and clear matching queued jobs cleanly.
  - Zoom-gate fairness test using real `createDesignZoomGate()`: enqueue 2 component snapshots whose fake `render` enters `gate.enter(1, signal)`; while snapshot #1 holds `zoom = 1`, enqueue `gate.enter(2)` → assert 2× export enters BEFORE snapshot #2!
  - Run: `npx tsx --test main/services/design-canvas/components/component-snapshot-queue.test.ts`.

---

### Task 3: Main IPC handlers, lifecycle wiring & preload client (`S444`)

**Files:**
- Modify: `main/services/design-canvas/main.ts`
- Modify: `main/index.ts`
- Modify: `main/handlers/design-canvas.ts`
- Modify: `main/handlers/design-canvas-main.ts`
- Modify: `main/handlers/design-canvas.test.ts`
- Modify: `renderer/lib/ipc.ts`

**Steps:**
- [ ] **3.1 Wire `designComponentSnapshots` singleton in `main/services/design-canvas/main.ts` & `main/index.ts`:**
  - In `main/services/design-canvas/main.ts`:
    - Construct `export const designComponentSnapshots = createComponentSnapshotQueue({ render: (request, signal) => renderComponentSnapshot(request, () => installedAppNetwork()?.registry ?? null, signal) });`.
    - Subscribe `designBoardServers.onStatus((snapshot) => designComponentSnapshots.syncBoardStatus(snapshot));`.
    - In `designCanvasWorkspaceCleanup.apps.forgetWorkspace(workspaceId)`: call `designComponentSnapshots.cancelWorkspace(workspaceId);` before stopping board servers.
  - In `main/index.ts`: import `designComponentSnapshots` alongside `designBoardServers` and call `designComponentSnapshots.dispose()` right beside `designBoardServers.dispose()` on `will-quit`.
- [ ] **3.2 Add `designCanvas:captureComponentSnapshot` & `designCanvas:cancelComponentSnapshots` to `main/handlers/design-canvas.ts` and `main/handlers/design-canvas-main.ts`:**
  - Extend `DesignCanvasHandlersDeps["appFrames"]` with optional:
    ```ts
    componentSnapshots?: Pick<ComponentSnapshotQueue, "enqueue" | "cancelFrames" | "cancelSender">;
    /** Authoritative effective Aiden appearance scheme (`appearancePreview.effective(...)` + `nativeTheme`, B1). */
    effectiveAppScheme?: () => Promise<"light" | "dark">;
    ```
  - Wire in `main/handlers/design-canvas-main.ts`:
    - `componentSnapshots: designComponentSnapshots`
    - `effectiveAppScheme`: reads `configStore.getSettings()`, resolves `appearancePreview.effective(normalizeAppearanceConfig(settings.appearance))`, and maps `"dark"` → `"dark"`, `"light"` → `"light"`, `"system"` → `nativeTheme.shouldUseDarkColors ? "dark" : "light"` (via `nativeTheme` from `electron`, matching `main/index.ts:14` and `main/handlers/providers.ts:280`).
  - Inside `registerDesignCanvasHandlers`, maintain a module/registration-scoped sender ID map (`m1`):
    ```ts
    const snapshotSenderIds = new WeakMap<object, number>();
    let nextSnapshotSenderId = 1;
    const snapshotSenderIdFor = (event: Event): number => {
      const sender = deps.senderOf?.(event);
      if (!sender || typeof sender !== "object") return 0;
      let id = snapshotSenderIds.get(sender);
      if (id === undefined) {
        id = nextSnapshotSenderId++;
        snapshotSenderIds.set(sender, id);
      }
      // `createSenderResets` replaces the same key per sender idempotently.
      deps.whenSenderResets?.(event, "componentSnapshots", () => deps.appFrames?.componentSnapshots?.cancelSender(id!));
      return id;
    };
    ```
  - Register `"designCanvas:captureComponentSnapshot"` (`async (event, chatId, frameId): Promise<ComponentSnapshotResult>`):
    1. If `!deps.enabled()` throw `new Error(UNAVAILABLE)` (keeps flag-off handler registration invariant in `design-canvas.test.ts:228`).
    2. Validate `typeof frameId === "string" && frameId.length > 0 && frameId.length <= 128` (else throw `"Invalid design frame."`).
    3. If `!deps.appFrames || !deps.appFrames.enabled()` return `{ error: "live-off" }`.
    4. Use existing **`const asked = await liveChat(chatId); if (!asked) return { error: "unavailable" };`** (M5: enforces `canFrame(chat)` — design mode ON and attended, refusing Bot/owner chats and design-mode-off chats).
    5. If `!asked.live.componentSnapshots` return `{ error: "unavailable" }`.
    6. Read stored canvas doc (`const { doc } = await deps.store.get(asked.chat.id, { workspaceId: asked.workspaceId });`).
    7. Find `frame = doc.frames.find((entry) => entry.id === frameId)` and validate with the **real predicates** (M5):
       - `frame?.kind === "component"`
       - `isAppRoot(frame.appRoot)`
       - `isComponentCanvasFile(frame.componentFile)`
       - `isComponentExportName(frame.exportName)`
       - `frame.viewport && isComponentViewportWidth(frame.viewport.width) && isComponentViewportHeight(frame.viewport.height)`
       - Else return `{ error: "unavailable" }`.
    8. Resolve kind-strict `origin = await runningBoardOrigin(asked.live, asked.workspaceId, frame.appRoot)`. If `!origin` return `{ error: "app-not-running" }`.
    9. Resolve authoritative `appScheme = await asked.live.effectiveAppScheme?.() ?? "light"` (B1).
    10. Re-check `if (!(await stillFraming(asked.chat.id, asked.workspaceId))) return { error: "unavailable" };` (M5).
    11. Compute `cardPath = componentCardPath(frame.componentFile, frame.exportName)` and `senderId = snapshotSenderIdFor(event)`.
    12. Enqueue into `asked.live.componentSnapshots.enqueue({ workspaceId: asked.workspaceId, appRoot: frame.appRoot, frameId: frame.id, senderId, origin, url: `${origin}${cardPath}`, width: frame.viewport.width, height: frame.viewport.height, appScheme, ...(frame.colorScheme ? { colorScheme: frame.colorScheme } : {}), verifyRunning: async () => { if (!asked.live.enabled()) return "unavailable"; if (!(await stillFraming(asked.chat.id, asked.workspaceId))) return "unavailable"; return (await runningBoardOrigin(asked.live, asked.workspaceId, frame.appRoot!)) === origin ? "ok" : "app-not-running"; }, beforeRender: async () => { await asked.live.clearSettled?.(origin).catch(() => undefined); } })`.
  - Register `"designCanvas:cancelComponentSnapshots"` (`async (event, chatId, frameIds?): Promise<boolean>`):
    1. If `!deps.enabled()` throw `new Error(UNAVAILABLE)`.
    2. Validate `frameIds`: if `frameIds !== undefined`, require `Array.isArray(frameIds) && frameIds.length <= 64 && frameIds.every((id) => typeof id === "string" && id.length > 0 && id.length <= 128)` (else throw `"Invalid design frame."`).
    3. If `!deps.appFrames?.enabled() || !deps.appFrames.componentSnapshots` return `false`.
    4. Authorize via `const asked = await liveChat(chatId); if (!asked) return false;` (M5).
    5. Call sender-scoped `asked.live.componentSnapshots.cancelFrames(asked.workspaceId, snapshotSenderIdFor(event), frameIds ? new Set(frameIds) : undefined)` (M4), return `true`.
- [ ] **3.3 Expose renderer wrappers in `renderer/lib/ipc.ts`:**
  - Add `captureComponentSnapshot(chatId: string, frameId: string)` (typed with `{ dataUrl, origin, viewport, appScheme, frameDark, width, height, bytes } | { error }`) and `cancelComponentSnapshots(chatId: string, frameIds?: readonly string[])` to `designCanvasApi`.
- [ ] **3.4 Add behavioral IPC tests in `main/handlers/design-canvas.test.ts`:**
  - `designCanvas:captureComponentSnapshot`:
    - Under `live.enabled() === false` → `{ error: "live-off" }`.
    - Design mode OFF (`designMode: false`) → `{ error: "unavailable" }` (M5).
    - Bot/owner chat → `{ error: "unavailable" }` (M5).
    - Non-component frame (`app`, `file`, `note`), missing frame, or invalid `viewport`/`componentFile`/`exportName` → `{ error: "unavailable" }` (M5).
    - Chat moved to another workspace while queued → `verifyRunning` returns `"unavailable"`, `render` never called (M5).
    - Running app server only (no running board server) → `{ error: "app-not-running" }` (kind-strict `runningBoardOrigin`).
    - Running board server → constructs exact `${boardOrigin}/__aiden/card?file=…&export=…` with `frame.viewport`, `appScheme` from `effectiveAppScheme`, and `frame.colorScheme`, awaits `clearSettled(origin)`, returns `{ dataUrl, origin, viewport, appScheme, frameDark, width, height, bytes }` (`B1`, `m2`, `n3`).
    - Oversized render returning `"too-large"` → `{ error: "too-large" }`; timeout → `{ error: "timeout" }`.
    - Sender-scoped `designCanvas:cancelComponentSnapshots` aborts sender 1's in-flight capture (`{ error: "canceled" }`) without cancelling sender 2's capture on the same workspace (M4).
    - Fake sender reset callback (`whenSenderResets`) cancels in-flight captures for that sender (`m1`).
  - Run: `npx tsx --test main/handlers/design-canvas.test.ts`.

---

### Task 4: `FrameSnapshotCache` key widening, `source`, `peek` & 24 MiB memory cap (`S445`)

**Files:**
- Modify: `renderer/design/frame-snapshots.ts`
- Modify: `renderer/design/frame-snapshots.test.ts`
- Modify: `renderer/design/nodes/frame-parts.tsx`

**Steps:**
- [ ] **4.1 Widen `FrameSnapshotCache`, add `source`, `peek`, `componentSnapshotKey` & byte-budget LRU eviction in `renderer/design/frame-snapshots.ts`:**
  - Export `type FrameSnapshotKey = number | string;`
  - Export `type FrameSnapshotSource = "screen" | "offscreen";` (`M1`)
  - Export `DESIGN_SNAPSHOT_MAX_TOTAL_BYTES = 24 * 1024 * 1024;` (24 MiB)
  - Export pure key builder (`B1`):
    ```ts
    export function componentSnapshotKey(input: {
      boardRunKey: string;
      saveGen: number;
      viewport: { width: number; height: number };
      appScheme: "light" | "dark";
      dark: boolean;
    }): string {
      return `c:${input.boardRunKey}|g:${input.saveGen}|${input.viewport.width}x${input.viewport.height}|a:${input.appScheme}|f:${input.dark ? "dark" : "light"}`;
    }
    ```
  - Update `FrameSnapshotCache`:
    - Constructor: `constructor(private readonly limit = DESIGN_SNAPSHOT_LIMIT, private readonly maxTotalBytes = DESIGN_SNAPSHOT_MAX_TOTAL_BYTES) {}`
    - Track `private totalBytes = 0;` and store `{ version: FrameSnapshotKey; dataUrl: string; source: FrameSnapshotSource; bytes: number }` per `frameId` (`bytes = dataUrl.length`).
    - Add non-touching `peek(frameId: string, version: FrameSnapshotKey): { dataUrl: string; source: FrameSnapshotSource } | undefined` (`m9`) — reads `this.entries.get(frameId)` WITHOUT deleting/re-inserting, so running the selector on every pan/zoom never mutates LRU order!
    - Keep `get(frameId: string, version: FrameSnapshotKey): string | undefined` moving read entry to MRU end.
    - Update `set(frameId: string, version: FrameSnapshotKey, dataUrl: string, stamp?: number, source: FrameSnapshotSource = "screen"): boolean`:
      - Reject if `at <= (this.newest.get(frameId) ?? 0)`.
      - If replacing an existing `frameId`, subtract `prev.bytes` from `this.totalBytes`.
      - Add new entry and increment `this.totalBytes += bytes`.
      - While `this.entries.size > this.limit || (this.entries.size > 1 && this.totalBytes > this.maxTotalBytes)`, evict the oldest key (`this.entries.keys().next().value`) and subtract its `bytes`.
    - On `forget(frameId)`: subtract `removed.bytes` from `this.totalBytes`.
    - Expose `byteSize(): number` (for tests).
  - Widen `captureFrameSnapshot` and `useFrameSnapshot` to take `version: FrameSnapshotKey = 0`.
  - Widen `useRetiringFrame` in `renderer/design/nodes/frame-parts.tsx` to take `version: FrameSnapshotKey` AND add an explicit guard: if `version === ""`, skip capturing and `finish()` immediately (`m6`, preventing empty-key writes when a board is stopped).
- [ ] **4.2 Extend `renderer/design/frame-snapshots.test.ts`:**
  - Verify `componentSnapshotKey` produces distinct keys when any of `boardRunKey`, `saveGen`, `viewport.width`, `viewport.height`, `appScheme`, or `dark` changes.
  - Verify `peek` returns `{ dataUrl, source }` without altering LRU eviction order (`m9`), while `get` still refreshes MRU order.
  - Verify `"screen"` vs `"offscreen"` source tagging (`M1`).
  - Verify LRU eviction triggers on `maxTotalBytes` even when entry count is below `DESIGN_SNAPSHOT_LIMIT`, respects MRU touch on `get`, and `forget` reclaims `byteSize()` accurately.
  - Run: `npx tsx --test renderer/design/frame-snapshots.test.ts`.

---

### Task 5: Offscreen snapshot scheduler & `ComponentNode` integration (`S446`, `S447`)

**Files:**
- Create: `renderer/design/component-snapshots.ts`
- Create: `renderer/design/component-snapshots.test.tsx`
- Modify: `renderer/design/nodes/design-node-context.ts`
- Modify: `renderer/design/nodes/component-node.tsx`
- Modify: `renderer/design/nodes/component-node.test.tsx`
- Modify: `renderer/design/design-canvas.tsx`
- Modify: `package.json` (`test:design-mode`)
- Modify: `scripts/ci-test-registry.json`

**Steps:**
- [ ] **5.1 Implement `renderer/design/component-snapshots.ts`:**
  - Export constants:
    - `COMPONENT_SNAPSHOT_DEBOUNCE_MS = 150`
    - `COMPONENT_SNAPSHOT_SAVE_SETTLE_MS = 850` (`M3`)
    - `COMPONENT_SNAPSHOT_SAVE_RECHECK_MS = 1000` (`M3`)
    - `COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS = 500` (`M4`)
    - `COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS = 1500` (`n4`)
    - `COMPONENT_SNAPSHOT_MAX_RETRIES = 2` (`M4`)
    - `COMPONENT_SNAPSHOT_MAX_BATCH = 24`
  - Export pure `boardRunKeyFor(board: DesignBoardStatus | undefined): string | null`:
    - Returns `board && board.phase === "running" && board.origin ? `${board.origin}#${board.since}` : null`.
  - Export **module-level `boardSaveGenerations` store (M2, M3)**:
    - Lives at module scope beside `designFrameSnapshots`, keyed by `${workspaceId}\u0000${appRoot}` → `{ gen: number; lastSavedAt: number }`.
    - Subscribes **permanently once** to `designCanvasApi.onDesignAppSaved` on first hook mount (never unsubscribing on canvas unmount!), so saves arriving while the canvas is unmounted or while the user is in another chat STILL increment `gen` and update `lastSavedAt`.
    - Exposes `getBoardSaveState(workspaceId, appRoot)`, `subscribeBoardSaveGenerations(listener)`, `recordBoardSaveForTests(saved, now?)`, and `resetBoardSaveGenerationsForTests()`.
    - Export `useBoardSaveGenerations(workspaceId: string, enabled: boolean)` using `useSyncExternalStore` over the module store so remounting always reads the latest monotonic `gen` and `lastSavedAt`!
  - Export `useAppliedAppearanceScheme(): "light" | "dark"` (`B1`):
    - Wraps `React.useSyncExternalStore(subscribeAppliedAppearanceScheme, readAppliedAppearanceScheme, () => "light")` from `renderer/lib/appearance-runtime.ts`.
  - Export pure `selectOffLiveComponentTargets(input)`:
    - Inputs: `{ frames, viewport, view, live, boardSnapshot, workspaceId, saveStateOf, appScheme, cache, skipped, enabled, hidden }`.
    - If `!enabled || hidden || !(viewport.zoom >= DESIGN_LIVE_MIN_ZOOM)` return `[]`.
    - For each `frame` in `frames` with `frame.kind === "component" && !frame.hidden && !live.has(frame.id)`:
      - Resolve `board = boardStatusFor(boardSnapshot, frame.appRoot)`.
      - Compute `boardRunKey = boardRunKeyFor(board)`; if `!boardRunKey` skip.
      - Compute screen-space intersection area (identical formula to `selectLiveFrames`); if `visible <= 0` skip.
      - Compute `viewportBox = frame.viewport ?? COMPONENT_DEFAULT_VIEWPORT`, `dark = frame.colorScheme === "dark"`, `{ gen: saveGen, lastSavedAt } = saveStateOf(workspaceId, frame.appRoot ?? ".")`, `key = componentSnapshotKey({ boardRunKey, saveGen, viewport: viewportBox, appScheme, dark })`.
      - **M1 & m9:** If `cache.peek(frame.id, key)?.source === "offscreen"` skip! (A `"screen"`-sourced retiring capture does NOT skip — it stays visible while the offscreen upgrade runs!)
      - If `skipped.get(frame.id) === key` skip.
      - Push `{ frameId: frame.id, appRoot: frame.appRoot ?? ".", boardRunKey, origin: board!.origin!, viewport: viewportBox, appScheme, dark, saveGen, lastSavedAt, key, area: visible, order }`.
    - Sort by `b.area - a.area || a.order - b.order`, slice to `COMPONENT_SNAPSHOT_MAX_BATCH`.
  - Export `useComponentSnapshots(input)`:
    - Inputs: `{ chatId, workspaceId, frames, viewport, view, live, boardSnapshot, appScheme, enabled, hidden, flushCanvas, cache?, api?, now? }`.
    - Maintains:
      - `skipped: Map<string, string>` (`frameId -> key`) + `skipVersion` state bump;
      - `retries: Map<string, number>` (`${frameId}\u0000${key} -> count`) for foreign `canceled`/`superseded` (`M4`) and cold-compile `timeout` (`n4`);
      - `rechecked: Set<string>` (`${frameId}\u0000${key}`) for the 1-shot identical-bytes save recheck (`M3`);
      - `lastCapturedDataUrl: Map<string, { stableKey: string; dataUrl: string }>` per `frameId` to detect identical-bytes save recaptures (`M3`);
      - `inFlight` ref (`{ frameId, key, chatId, locallyCanceled: boolean } | null`) and retry timer ref.
    - Whenever the active `inFlight` target enters `live`, changes `key`, drops off-screen, board stops/restarts, zoom drops `< 0.25`, or chat/page/canvas unmounts: sets `inFlight.locallyCanceled = true` and calls `void api.cancelComponentSnapshots(chatId, [inFlight.frameId]).catch(() => undefined)` (or omits `frameIds` on chat/workspace switch or unmount).
    - **Debounce + trailing save settle (`M3`):**
      - For the next eligible batch, computes `delay = Math.max(COMPONENT_SNAPSHOT_DEBOUNCE_MS, maxRemainingSaveSettle)` where for each target with `saveGen > 0`, `remainingSaveSettle = Math.max(0, target.lastSavedAt + COMPONENT_SNAPSHOT_SAVE_SETTLE_MS - clock())`.
      - Once the timer fires, runs an async sequential loop over fresh `selectOffLiveComponentTargets(...)`:
        1. Calls `const flushed = await flushCanvas(); if (!flushed) return;` (`m2`: never capture an unflushed doc when save failed).
        2. Re-checks target eligibility after `flushCanvas()`.
        3. Takes `const stamp = cache.stamp(target.frameId)`.
        4. Calls `const res = await api.captureComponentSnapshot(chatId, target.frameId)`.
        5. Ignores result if run was locally cancelled or superseded.
        6. **Rendered-metadata validation (`B1`, `m2`):** on `"dataUrl" in res`, verifies `res.origin === target.origin && res.viewport.width === target.viewport.width && res.viewport.height === target.viewport.height && res.appScheme === target.appScheme && res.frameDark === target.dark`. If mismatched, discards and schedules a single follow-up pass. If matched:
           - Stores `cache.set(target.frameId, target.key, res.dataUrl, stamp, "offscreen")` (clearing `skipped` / `retries`).
           - **Identical-bytes save recheck (`M3`):** if `target.saveGen > 0`, previous `lastCapturedDataUrl` for `stableKey` had identical `res.dataUrl`, and `!rechecked.has(targetKey)`: adds to `rechecked` and schedules **one** delayed recheck after `COMPONENT_SNAPSHOT_SAVE_RECHECK_MS` (`1000 ms`, calling `captureComponentSnapshot` once more and overwriting if bytes changed). Updates `lastCapturedDataUrl`.
        7. **Error handling & bounded retry (`M4`, `n4`):**
           - `"too-large"` → marks `skipped.set(target.frameId, target.key)` and bumps `skipVersion`.
           - `"canceled"` or `"superseded"` when `!locallyCanceled` → increments retry count; if `<= COMPONENT_SNAPSHOT_MAX_RETRIES`, schedules one retry pass after `COMPONENT_SNAPSHOT_RETRY_BACKOFF_MS` (`500 ms`); else marks `skipped` and bumps `skipVersion`.
           - `"timeout"` → if retry count `< 1` (`n4`, cold-compile grace), schedules 1 retry after `COMPONENT_SNAPSHOT_TIMEOUT_RETRY_MS` (`1500 ms`); else marks `skipped` and bumps `skipVersion`.
           - `"failed"` → marks `skipped.set(target.frameId, target.key)` and bumps `skipVersion`.
           - `"app-not-running"` / `"live-off"` / `"unavailable"` → stops current batch without marking skipped.
    - Returns `{ isSkipped(frameId: string, key: string): boolean }`.
- [ ] **5.2 Wire into `DesignCanvas` (`renderer/design/design-canvas.tsx`) and `DesignNodeContext` (`renderer/design/nodes/design-node-context.ts`):**
  - Add optional `boardSaveGen?(appRoot: string): number;`, `appScheme?: "light" | "dark";`, and `componentSnapshotSkipped?(frameId: string, key: string): boolean;` to `DesignNodeContextValue`.
  - In `DesignCanvas`:
    - Call `const appScheme = useAppliedAppearanceScheme();`.
    - Call `const { saveGenOf } = useBoardSaveGenerations(workspaceId, designLive);`.
    - Call `const componentSnapshots = useComponentSnapshots({ chatId, workspaceId, frames: savePageFrames, viewport, view: viewSize, live, boardSnapshot, appScheme, enabled: designLive, hidden, flushCanvas: flush });`.
    - Provide `boardSaveGen: saveGenOf`, `appScheme`, and `componentSnapshotSkipped: componentSnapshots.isSkipped` in `DesignNodeContext` (`useMemo` deps updated!).
- [ ] **5.3 Update `ComponentNodeView` & `componentNodeOverlay` (`renderer/design/nodes/component-node.tsx`):**
  - Widen `componentNodeOverlay` input with optional `hasSnapshot?: boolean`:
    - At line 134 (`if (!input.live)`): if `input.hasSnapshot === true`, return **`null`**; otherwise return `{ title: "Not live", detail: "Click to load this card (up to 6 live frames at once)." }`.
  - In `ComponentNodeView`:
    - Compute `boardRunKey = boardRunKeyFor(board)` (null unless `board.phase === "running" && board.origin`).
    - Compute `saveGen = ctx.boardSaveGen?.(appRoot) ?? 0`, `appScheme = ctx.appScheme ?? "light"`.
    - Compute `snapshotKey = boardRunKey ? componentSnapshotKey({ boardRunKey, saveGen, viewport, appScheme, dark }) : null`.
    - Call `const snapshot = useFrameSnapshot(frame.id, snapshotKey ?? "");` and `const exactSnapshot = snapshotKey ? snapshot.snapshot : undefined;`.
    - Compute `stableVisualKey = boardRunKey ? `${boardRunKey}|${viewport.width}x${viewport.height}|a:${appScheme}|f:${dark ? "dark" : "light"}` : null`.
    - Maintain flicker-free save-refresh state `lastGood`: whenever `exactSnapshot` and `stableVisualKey` are both present, record `{ visualKey: stableVisualKey, dataUrl: exactSnapshot }`; clear immediately whenever `stableVisualKey` changes (board stop/restart, viewport resize, appearance switch, dark toggle) OR when `snapshotKey` is marked skipped.
    - `const displayedSnapshot = exactSnapshot ?? (lastGood && lastGood.visualKey === stableVisualKey && !(snapshotKey && ctx.componentSnapshotSkipped?.(frame.id, snapshotKey)) ? lastGood.dataUrl : undefined);`
    - Pass `hasSnapshot: displayedSnapshot !== undefined` into `componentNodeOverlay`.
    - Pass `version: snapshotKey ?? ""` into `useRetiringFrame` (guarded against `""` per `m6`) and guard the 450 ms post-load `captureFrameSnapshot` on `if (snapshotKey)`.
    - **Live-only chrome gating (`m4`):** gate `dot` (`[data-updated-dot]`), `<BlockedLabel>`, and the **Show error** button (`component-node.tsx:790`) on `live && ...`.
    - **Crisp snapshot rendering & a11y (`m5`):**
      - When `!overlay && !pageCard && !iframeSrc && displayedSnapshot`: render:
        ```tsx
        <div className="relative h-full w-full">
          <img
            data-component-snapshot="true"
            src={displayedSnapshot}
            alt=""
            draggable={false}
            className="block h-full w-full object-cover object-top"
          />
          <span className="sr-only">Snapshot. Select to load live.</span>
        </div>
        ```
        (`CanvasNodeChrome` already sets `role="group" aria-label={frame.title}`, so `alt=""` avoids double announcement while the `sr-only` span tells screen-reader users the card is a static snapshot, adding 0 tabbable elements.)
      - When `iframeSrc && loadedSrc !== iframeSrc && !overlay && !pageCard`: show `displayedSnapshot` underneath (if available) instead of `FrameSkeleton`, so clicking a snapshot card to promote it into the 6-live set transitions smoothly without flashing a skeleton.
      - When `overlay` is non-null and `boardRunKey === null` (stopped/crashed/starting/installing/consent/`live-off`), `displayedSnapshot` is `undefined`, so `AppFrameCard` renders `FrameSkeleton` underneath with zero stale snapshot lingering (`m6`).
- [ ] **5.4 Write behavioral tests in `renderer/design/component-snapshots.test.tsx` & extend `renderer/design/nodes/component-node.test.tsx`:**
  - `component-snapshots.test.tsx`:
    - `selectOffLiveComponentTargets`: returns `[]` at zoom `0.24` (`< DESIGN_LIVE_MIN_ZOOM`), targets visible off-live cards sorted by area descending at zoom `0.25`, **still targets a card whose exact-key cache entry has `source: "screen"` (`M1`)**, skips only `source: "offscreen"`, does not mutate LRU order (`m9`), excludes `live`/`hidden`/off-screen/non-running/skipped cards, caps at 24.
    - Module-level `boardSaveGenerations` (`M2`): capture at `g:0`, unmount hook, emit `designCanvas:appSaved` while unmounted, remount → `saveGen` is `1` and old `g:0` snapshot misses.
    - Save settle & identical-bytes recheck (`M3`, fake timers): emitting `appSaved` waits `850 ms` trailing settle (burst of 3 saves collapses to 1 recapture); when recapture returns identical bytes to `g:0`, schedules 1 delayed recheck at `1000 ms` and updates when new bytes arrive.
    - Appearance change (`B1`): changing `data-appearance-scheme` from `"light"` to `"dark"` immediately re-keys and recaptures with `appScheme: "dark"`; mismatched returned `{ viewport, appScheme, frameDark }` is discarded (`m2`).
    - Flush failure (`m2`): `flushCanvas()` returning `false` skips calling `captureComponentSnapshot`.
    - Foreign cancellation retry (`M4`) & cold-compile `timeout` retry (`n4`): non-locally-cancelled `"canceled"` / `"superseded"` reschedules after 500 ms (capped at 2 retries); `"timeout"` retries once after 1500 ms before falling back to skipped.
    - Local cancellation: promoting a card to `live`, zooming `< 0.25`, or unmounting calls `cancelComponentSnapshots` and does NOT retry.
  - `component-node.test.tsx`:
    - `componentNodeOverlay` with `hasSnapshot: true` returns `null`; with `hasSnapshot: false` returns `"Not live"`.
    - `ComponentNodeView` off-live with cached snapshot renders `img[data-component-snapshot="true"]` with `alt=""`, `sr-only` `"Snapshot. Select to load live."`, hides `"Not live"`, introduces **0** tabbable elements inside the snapshot container (`m5`), and hides live-only **Show error** / `[data-updated-dot]` (`m4`).
    - `ComponentNodeView` when board stops (`phase: "stopped"`) or restarts with new `since` drops stale snapshot immediately and renders `FrameSkeleton` under `"Not running"` (`m6`).
    - `ComponentNodeView` during a `saveGen` bump keeps previous snapshot while refreshing and falls back to `"Not live"` if `componentSnapshotSkipped` becomes `true`.
    - `useRetiringFrame` with `version: ""` performs 0 captures (`m6`).
- [ ] **5.5 Register `main/services/design-canvas/components/component-snapshot-queue.test.ts` and `renderer/design/component-snapshots.test.tsx` in `package.json` (`test:design-mode`) and `scripts/ci-test-registry.json`.**
  - Run: `npm run test:design-mode` and `npm run test:ci-policy`.

---

### Task 6: Offline Electron E2E & Light/Dark/Berry visual verification (`S448`)

**Files:**
- Modify: `tests/fixtures/design-live-components/.aiden/canvas/setup.tsx`
- Modify: `tests/e2e/design-live-components.spec.ts`
- Modify: `scripts/ci-e2e-spec-map.json`

**Steps:**
- [ ] **6.1 Add responsive `@media` wrapper background & dark-parity styling to `tests/fixtures/design-live-components/.aiden/canvas/setup.tsx` (B1, M7):**
  - Keep `data-setup-wrapper="v1"`, `data-color-scheme={colorScheme}`, and high button contrast for axe.
  - Add a `<style>` block styling the **outer wrapper** (`[data-setup-wrapper]`, full bleed including `(8, 8)` inset, NOT recessed behind `padding: 16`, M7):
    - Light (`[data-color-scheme="light"]`):
      - `@media (max-width: 320px)` → `background: #fef3c7` (`rgb(254, 243, 199)`)
      - `@media (min-width: 321px) and (max-width: 1400px)` → `background: #dbeafe` (`rgb(219, 234, 254)`)
      - `@media (min-width: 1401px)` → `background: #ede9fe` (`rgb(237, 233, 254)`) — proves post-load `setContentSize` > xvfb's `1280 px` width (`m8`)!
    - Dark (`[data-color-scheme="dark"]`):
      - `background: #111827` (`rgb(17, 24, 39)`) — matches existing live Dark wrapper color so Dark appearance parity checks sample exact `#111827` (`B1`)!
- [ ] **6.2 Rewrite & extend `tests/e2e/design-live-components.spec.ts` Scenario A (`B1`, `M6`, `M7`, `m8`, `n1`):**
  - Add `external` to Scenario A's signature: `async ({ aiden, external }, testInfo)` (`M7`).
  - **Rewrite lines 191–215 (M6):** replace `{ liveCount: 6, notLiveCount: 2 }` with:
    1. Poll for `{ liveCount: 6, offLiveCount: 2 }` where an off-live card has `0` `iframe[data-app-frame-id]` AND (`getByText("Not live")` > 0 OR `img[data-component-snapshot="true"]` > 0).
    2. Poll until `snapshotCount === 2`: both off-live cards have `0` `iframe[data-app-frame-id]`, `0` `"Not live"` text, and a visible `img[data-component-snapshot="true"]` with `src` starting with `data:image/png;base64,` and `naturalWidth > 0`.
  - **Distinct `@media` breakpoints + Linux/X11 `setContentSize` proof (`M7`, `m8`, `n1`):**
    - Using exact `componentFrameBox` math (`+36 px` title row, `n1`): cards #1–#6 (`260×140` at `scale: 1`) have box `260×176` (`45,760 px²`).
    - Update the two off-live cards cleanly (persisting via canvas save / tool or UI and clearing selection + fitting to screen):
      - Set one off-live card (`Large`, variant `"primary"`) to **`480×200` at `scale: 0.4`** (box `192×116` = `22,272 px²`; even with `KEEP_LIVE_BONUS = 1.5×`, `33,408 < 45,760`, guaranteed off-live!).
      - Keep the second off-live card (`ExtraSmall`) at **`260×140` at `scale: 1`** (narrow `≤ 320 px` breakpoint).
      - Also resize one off-live check (or briefly set `ExtraSmall` to **`1600×900` at `scale: 0.1`**, box `160×126` = `20,160 px²`, `×1.5 = 30,240 < 45,760`) to verify post-load `setContentSize` renders `@media (min-width: 1401px)` (`#ede9fe`) on Linux/xvfb without X11's `1279×1023` clamp (`m8`)!
    - Dynamically identify the two off-live cards (`0` iframes), decode their `img[data-component-snapshot="true"]` PNGs on an offscreen `<canvas>` inside `page.evaluate`, and assert:
      1. Both PNGs are **non-blank** and **distinct** (`srcWide !== srcNarrow`);
      2. Sampled `(8, 8)` inset pixel of the `480×200` card matches `#dbeafe` (`rgb(219, 234, 254)`), while the `260×140` card matches `#fef3c7` (`rgb(254, 243, 199)`), and the `1600×900` card matches `#ede9fe` (`rgb(237, 233, 254)`).
  - **Dark appearance parity (`B1`, `m8`):**
    - Switch Aiden appearance to Dark via `settings:previewAppearance` (`mode: "dark"`), wait for `html[data-appearance-scheme="dark"]` and for the off-live card's `img[data-component-snapshot="true"]` `src` to refresh, decode its PNG, and assert sampled `(8, 8)` pixel matches `#111827` (`rgb(17, 24, 39)` — matching the live cards' `[data-color-scheme="dark"]` background!). Restore Light appearance afterwards.
  - **Save refresh verification (`M3`):**
    - Edit `src/components/Button.tsx` on disk (changing primary button fill `#2563eb` → `#16a34a`).
    - Poll until the off-live `Large` (`primary`) card's `img[data-component-snapshot="true"]` `src` changes (`afterSrc !== beforeSrc`), decode the refreshed PNG, and verify green `#16a34a` pixels appear inside the image!
  - **Zero external network requests (`M7`):**
    - Assert `expect(external.counts.connections).toBe(0)` and `expect(external.paths).toEqual([])`.
  - **Theme screenshots & accessibility:**
    - Wait for toasts to clear, run `auditAccessibility` on the canvas, and capture Light / Dark / Berry screenshots (`1440-p6c-snapshots-{light,dark,berry}.png`, verifying in Dark & Berry that live and off-live cards render in the exact same dark scheme!).
  - **Rewrite click-to-promote (lines 235–246, `M6`):**
    - Pick an off-live card dynamically by `0` `iframe[data-app-frame-id]` (verifying it currently renders `img[data-component-snapshot="true"]`), click it, and assert its live iframe mounts with `[data-setup-wrapper="v1"]` and `[data-testid="fixture-button"]`.
  - Confirm zero repo cache writes (`.vite-cache`, `node_modules/.vite` remain absent).
- [ ] **6.3 Update `scripts/ci-e2e-spec-map.json`:**
  - Map `main/services/design-canvas/components/component-snapshot-queue.ts`, `renderer/design/component-snapshots.ts`, and `renderer/design/frame-snapshots.ts` to `design-live-components.spec.ts`.
- [ ] **6.4 Run offline E2E in Linux Cua Space:**
  - `CUA_SPACE=aiden-p6c-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts`
  - Visually inspect `1440-p6c-snapshots-{light,dark,berry}.png` from `test-results/cua-space-aiden-p6c-e2e/` confirming live and off-live cards match visually in Light, Dark, and Berry!

---

### Task 7: Documentation, spec amendments (`S440–S448`), `.memory/design-mode.md`, and Verification Gate (`S448`)

**Files:**
- Modify: `docs/design-mode.md`
- Modify: `PRODUCT.md`
- Modify: `docs/plans/README.md`
- Modify: `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`
- Modify: `.memory/design-mode.md`

**Steps:**
- [ ] **7.1 Update `docs/design-mode.md` (lines 233 & 236, `n2`, `n5`, `m6`) and `PRODUCT.md` (line 71, `n2`):**
  - In `docs/design-mode.md:233` (**Component cards → Live cap and parity**): document that visible component cards beyond the 6 live frames automatically render crisp offscreen PNG snapshots at each card's own viewport size, Aiden's light/dark appearance, and per-card Dark toggle (at zoom ≥ 25%), refresh automatically shortly after workspace files inside the app root are saved (noting monorepo workspace-root `.aiden/canvas/setup.*` outside `appRoot` refreshes on the next app-root save, board restart, or card promotion, `n5`), downscale oversized captures to fit within 512 KiB (falling back to **Not live** while capturing, below 25% zoom, or if an image cannot fit the cap), show a clean skeleton under status overlays when the board stops (`m6`), and promote smoothly into the live set when clicked.
  - In `docs/design-mode.md:236` (**Component cards → Privacy**): add that offscreen snapshots stay in memory for the current run only, run under the same localhost-only sandbox and permission rules, and record no new usage-data events.
  - In `PRODUCT.md:71`: replace `shares the 6-live iframe cap ("Not live" beyond 6)` with `shares the 6-live iframe cap (rendering crisp offscreen PNG snapshots for visible off-live cards with "Not live" fallback)`.
  - Grep `README.md`, `PRODUCT.md`, and `docs/linux.md` to confirm zero stale `"Not live"` component-card claims remain.
- [ ] **7.2 Update `docs/plans/README.md`:**
  - Update the Phase 6c row from Planned to Built (local, PR pending) and update Phase 6a's parenthetical to `(6b & 6c built locally)`.
- [ ] **7.3 Append Phase 6c amendments (`S440–S448`) to `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md` and record the Phase 6c summary in `.memory/design-mode.md`.**

---

## Verification Gate (before marking Phase 6c complete)

- [ ] `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .` — 0 errors
- [ ] `npx tsc --noEmit -p tests/e2e/tsconfig.json` — 0 errors
- [ ] `npm run lint` — 0 errors, 0 warnings
- [ ] `npm run check:aiden-rules` — PASS
- [ ] `npm run test:ci-policy` — PASS (including `scripts/ci-test-registry.json` and `scripts/ci-e2e-spec-map.json`)
- [ ] `npm run build` — PASS
- [ ] `npm run test:design-mode` — PASS (0 failed)
- [ ] `CUA_SPACE=aiden-p6c-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts` — PASS (Scenarios A–G, 0 retries, 0 flakes; Light/Dark/Berry screenshots visually verified for live/off-live scheme parity)
- [ ] Boundary check: `git diff --stat 8e684eb59 -- protocol/ 'main/services/aiden-remote*' renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/ main/services/analytics/` — 0 files changed.
- [ ] **Release hold:** Local commits only on `t3/design-mode-v2-p6c` — do NOT `git push`, open PRs, or trigger/rerun CI until the release hold is lifted.

---

## Risks & Mitigations

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Light/dark mismatch between live cards (following Aiden appearance) and offscreen snapshots (B1, m7).** | Main reads authoritative `appScheme` (`appearancePreview.effective(...)` + `nativeTheme.shouldUseDarkColors` for `system`), emulates `prefers-color-scheme` with `appScheme` post-`loadURL`, runs `APP_EXPORT_DARK_SCRIPT` only for `frame.colorScheme === "dark"`, fails closed if CDP fails (never caching wrong-scheme pixels), keys cache on `appScheme` via `subscribeAppliedAppearanceScheme`, and verifies Dark-appearance pixel parity (`#111827`) in E2E Scenario A. |
| 2 | **CDP `Emulation.setEmulatedMedia` hanging or Linux/X11 clamping hidden `BrowserWindow` bounds (`1279×1023`).** | Both empirically diagnosed in Probe 5 and locked permanently in E2E Scenario A (`m8`): CDP runs strictly post-`loadURL` (2–4 ms, zero hangs, detached in `finally`), and `window.setContentSize(viewport.width, viewport.height)` runs post-`loadURL` (exact `1600×900` / `4000×4000`). |
| 3 | **Screen-sourced retiring captures blocking crisp offscreen upgrades, or LRU order thrashing on pan (M1, m9).** | Entries carry `source: "screen" \| "offscreen"` and `selectOffLiveComponentTargets` uses non-touching `cache.peek(frameId, key)?.source === "offscreen"`, so screen captures bridge gaps without flicker while offscreen captures still upgrade them. |
| 4 | **Stale snapshots after saves while unmounted, or save recapture racing Vite's watcher (M2, M3).** | `boardSaveGenerations` lives in a module-level singleton store subscribed permanently (surviving unmounts), enforces an `850 ms` trailing save settle per `(workspaceId, appRoot)` with flicker-free previous-gen display, and runs 1 bounded `1000 ms` identical-bytes recheck if needed. |
| 5 | **Shared-workspace cross-window cancellation or non-terminal stalls (M4, n4).** | `cancelFrames(workspaceId, senderId, frameIds?)` is strictly sender-scoped; foreign `"canceled"`/`"superseded"` results retry with 500 ms backoff (max 2); cold-compile `"timeout"` retries once after 1500 ms; `flushCanvas() === false` skips stale batches (`m2`). |
| 6 | **Offscreen window escaping localhost sandbox, weaker auth than live mount, or starving 2× exports (M5, M3).** | Authorized via `liveChat(chatId)` (`canFrame`), real field predicates, `stillFraming` + `runningBoardOrigin` + `clearSettled` pre-run re-check, hardened `appExportWindowOptions` + `guardAppExportContents` + `withAppExportRegistration`, and per-capture `designFrameZoomGate.enter(1, signal)`. |
| 7 | **Memory growth or blank/error captures polluting cache (`m3`, `n3`).** | `COMPONENT_SNAPSHOT_READY_SCRIPT` rejects empty `#aiden-card-root` and `[data-aiden-card-error]`; main queue holds 0 PNGs and caps at 24 queued; `encodeBoundedSnapshotPng` caps PNGs at `512 KiB`; `FrameSnapshotCache` adds a `24 MiB` total LRU byte budget. |

---

## Open Questions

None — both defaults (`S447` flicker-free save refresh with `M3` save settle, and `S444` explicit sender-scoped cancel IPC with `M4` retry) were approved by the orchestrator, and all Round-1 (`1B / 7M / 9m / 5n`) and Round-2 (`0B / 1M / 4m / 3n`) Opus 5.5 review findings are resolved.

---

## As built (Phase 6c — 2026-12-01, local on `t3/design-mode-v2-p6c`)

All 7 tasks implemented and verified on local branch `t3/design-mode-v2-p6c` (stacked locally on Phase 6b CLEAN `8e684eb59`, release hold honored — zero pushes/PRs/CI triggers).

### Build-time findings & small deviations from plan
1. **`board-runner-core.ts` `Mount()` scheme sync (`B1`):** During offline E2E Dark-parity testing, post-`loadURL` CDP `Emulation.setEmulatedMedia("dark")` could fire between `Mount()`'s initial `useState` read and `useEffect`'s `matchMedia.addEventListener("change")` registration, leaving `Setup({ colorScheme })` stuck on `"light"`. Updated `Mount()` to call `sync()` on `useEffect` mount AND observe `<html>` `class` / `data-theme` attributes via `MutationObserver` so both post-load CDP emulation and per-card Dark toggles (`set-scheme` / `APP_EXPORT_DARK_SCRIPT`) propagate `colorScheme="dark"` deterministically.
2. **E2E Scenario A determinism (`R2-m3`, `R2-m4`):**
   - Step 1 sets both `Large` (`480×200 @ 0.4`, `192×116`) and `ExtraSmall` (`260×140 @ 0.7`, `182×134`, `×1.5 = 36,582 < 45,760`) so both cards are deterministically off-live regardless of equal-area live-set tie-breaking.
   - `shootThemes` and Dark parity call `page.emulateMedia({ colorScheme: null })` to clear Playwright Electron's default synthetic `colorScheme: 'light'` CDP override, allowing Electron's real `nativeTheme.themeSource` to drive live iframes identically to production.
3. **Scenario C Focus-cards selection race fix (`styles-node.tsx`, `design-canvas.tsx`):** Stopped `pointerdown` / `mousedown` / `click` propagation (`nodrag nopan`) on the Styles frame's entered `Show cards` / `Focus cards` button and preserved local `select: true` in `receiveFocus` when main's companion `designCanvas:focus` broadcast arrives for the same frame IDs — eliminating a 1-in-3 selection race (`design-live-components.spec.ts` passed 6/6 with `--retries=0`).

### Final verification gate
- `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .` — PASS (0 errors)
- `npx tsc --noEmit -p tests/e2e/tsconfig.json` — PASS (0 errors)
- `npm run lint` — PASS (0 errors, 0 warnings)
- `npm run check:aiden-rules` — PASS
- `npm run test:ci-policy` — PASS (132/132)
- `npm run build` — PASS
- `npm run test:design-mode` — PASS (3,386 pass / 0 fail / 4 skipped)
- `npm run test:analytics` + `ipc-contract.test.ts` + `on-demand-tools.test.ts` + `prompt-prefix-stability.test.ts` — PASS (0 fail)
- Offline Cua Space E2E (`CUA_SPACE=aiden-p6c` & `aiden-p6c-r1`, deleted after run; `test-results/` removed):
  - `tests/e2e/design-live-components.spec.ts --retries=0` — **6/6 PASS** (Scenarios A–G, 0 flakes, Light/Dark/Berry screenshots visually verified in `scratchpad/p6c-shots/`)
  - `tests/e2e/design-live-styles.spec.ts` — **7/7 PASS**
  - `tests/e2e/design-live-frames.spec.ts --retries=0` — **4/4 PASS**
- Boundary diff check against `8e684eb59`: **0 files changed** across `protocol/`, `main/services/aiden-remote*`, `renderer/shared/visible-chat-projection.ts`, `ios/`, `android/`, `packages/cli/src/`, and `main/services/analytics/`.

### Code review round 1 fixes (2026-12-01)
Addressed both Opus 5.5 Round-1 reviews (`0B / 1M / 5m / 8n` combined):
- **Renderer / UI:**
  - `UI M1`: recorded `capturedKeyRef` per frame on successful offscreen cache `set` so LRU eviction under tight count/byte budgets never triggers an infinite recapture loop; re-targets only when the key changes (save, viewport, scheme, board run) or on a forced save recheck.
  - `UI m1`: removed the separate `runSaveRecheck` path and routed the 1-shot identical-bytes save recheck through `forceRecaptureRef` into the single serialized `runBatch` / `inFlightRef` / `cancelComponentSnapshots` pipeline; replaced `lastCapturedRef`'s stored data URL with a compact 96-bit fingerprint.
  - `UI m2`: added `FrameSnapshotCache.peekLatest`, `componentSnapshotStableKey` / `stableKeyFromComponentSnapshotKey`, and `useComponentFrameSnapshot`, removing `ComponentNodeView`'s per-card `lastGood` React state so zero full data URLs live outside the 24 MiB / 60-entry LRU cache.
  - `UI n1–n4`: preserved `own` in `receiveFocus` merge (`design-canvas.tsx`), sized off-live and loading-overlay `<img>` to `viewport × scale` from top-left (`component-node.tsx`), keyed the warm live screen capture per iframe load rather than `saveGen` (`component-node.tsx`), and honored `rescheduleNeededRef` across `sessionToken` changes in `runBatch` `finally` (`component-snapshots.ts`).
- **Main / Security:**
  - `Main m1`: captured sender ID and reset counter before the first `await` in `designCanvas:captureComponentSnapshot` (matching `stylesWatch`), returning `{ error: "canceled" }` if the sender resets mid-await.
  - `Main m2`: pre-scaled captures above `COMPONENT_SNAPSHOT_MAX_PIXELS` (`2_073_600` px) with `quality: "good"` before the first PNG encode in `encodeBoundedSnapshotPng`, and switched `app-export.ts` 1× normalization to `quality: "good"`.
  - `Main m3`: accepted non-empty text-only cards (`r.textContent?.trim()`) in `COMPONENT_SNAPSHOT_READY_SCRIPT`.
  - `Main n1–n4`: re-exported `nativeTheme` via `main/platform.ts` (`design-canvas-main.ts`), preferred evicting the same sender's oldest queued job on full queue (`component-snapshot-queue.ts`), bounded polling loops in `main/handlers/design-canvas.test.ts`, and moved `ComponentSnapshotResult` / `ComponentSnapshotError` to `renderer/shared/design-canvas/component-frame.ts` shared by main and `renderer/lib/ipc.ts`.
