# Design mode v2 — Phase 6c (FINAL PHASE): Offscreen snapshots for off-live-set component cards — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-12-01).** Initial full Phase 6c plan + Probe 5 empirical verification on `t3/design-mode-v2-p6c` (branched locally from Phase 6b CLEAN `8e684eb59`).

**Goal (Phase 6c — FINAL PHASE):** populate crisp PNG snapshots for visible `component` frames outside the canvas's 6-live iframe cap (§6.7, §9 scale work, S400/M3/n3), replacing Phase 6a's `"Not live"` placeholder when a snapshot is available while preserving `"Not live"` as a clean fallback (while capturing, below zoom floor, if board stops/restarts, or if an uncompressible capture exceeds the 512 KiB cap) and refreshing automatically on workspace file saves:
- **Sequential per-card offscreen capture (no `/__aiden/board` mega-page, M3).** A global sequential queue (`main/services/design-canvas/components/component-snapshot-queue.ts`, concurrency 1, max 24 queued, zero retained PNG buffers in main) renders each visible off-live component card's own main-derived `origin + cardPath` at its own exact `frame.viewport` width/height and `colorScheme` through the hardened `renderAppFrame` window pipeline (`app-export.ts` + `app-export-core.ts`: `withAppExportRegistration`, `guardAppExportContents`, CSP `sandbox`, loopback-only filter, all permissions denied, downloads/popups/Bluetooth denied).
- **Per-capture `designFrameZoomGate` & Probe 5 Linux/X11 invariants (M3).** Enters `designFrameZoomGate.enter(1, signal)` strictly around each individual capture (never holding a long-lived window across cards that could starve 2× file-frame PNG exports). Calls `window.setContentSize(viewport.width, viewport.height)` **after** `loadURL` (bypassing Linux/X11's initial `1279×1023` window-creation clamp, proved in Probe 5) and attaches CDP `Emulation.setEmulatedMedia` (`"dark"` / `"light"`) **after** `loadURL` (never pre-load, which hung indefinitely in Probe 5) alongside `APP_EXPORT_DARK_SCRIPT`, detaching in `finally`.
- **512 KiB PNG byte cap & `NativeImage.resize` downscale (n3).** `encodeBoundedSnapshotPng` downscales oversized captures (`> 512 KiB`, e.g., high-entropy or `4000×4000` cards) iteratively via `NativeImage.resize({ width, height, quality: "good" })` up to 6 steps preserving aspect ratio, or skips cleanly with `{ error: "too-large" }` (falling back to `"Not live"`) if still over cap.
- **IPC contract & cancellation.** Adds `designCanvas:captureComponentSnapshot` and `designCanvas:cancelComponentSnapshots` under the existing `"designCanvas:"` preload prefix, gated strictly behind `designLiveEnabled()` (`live-off` under `AIDEN_DESIGN_LIVE=0`), deriving `origin`, `cardPath`, `viewport`, and `colorScheme` exclusively from `runningBoardOrigin` + the saved canvas document. Cancels/supersedes on newer request for `(workspaceId, frameId)`, board stop/crash/restart (`since`/`origin` change), workspace removal, renderer reload/crash/close (`whenSenderResets`), canvas page/chat switch, card promotion into `live`, zoom drop below `0.25`, and app `will-quit`.
- **Renderer cache, zoom floor & flicker-free refresh.** Widens `FrameSnapshotCache` (`renderer/design/frame-snapshots.ts`) to accept `number | string` keys with a 24 MiB total data-URL LRU byte budget alongside the 60-entry limit, keying component snapshots by `componentSnapshotKey({ boardRunKey, saveGen, viewport, dark })` where `boardRunKey = "${board.origin}#${board.since}"` (invalidating stale snapshots the instant a board stops or restarts). Aligns offscreen scheduling strictly with `DESIGN_LIVE_MIN_ZOOM` (`0.25`), renders crisp unobstructed `<img data-component-snapshot="true">` on off-live `ComponentNode` cards when available, and refreshes automatically on `designCanvas:appSaved` (`saveGen` bump).
- **Offline Electron E2E & docs.** Extends `tests/e2e/design-live-components.spec.ts` Scenario A to assert off-live cards #7–#8 render distinct non-blank snapshots at distinct `@media` viewport breakpoints and refresh on `Button.tsx` save (plus Light/Dark/Berry screenshots + axe), and updates `docs/design-mode.md`, `docs/plans/README.md`, live-app spec `S440–S448`, and `.memory/design-mode.md`.

**Architecture (Phase 6c):**
- **Main — Hardened snapshot capture & bounded PNG encoding (`main/services/design-canvas/app-frames/`):**
  - `app-export-core.ts` (+ `.test.ts`): exports `COMPONENT_SNAPSHOT_MAX_BYTES` (`512 * 1024`), `COMPONENT_SNAPSHOT_TIMEOUT_MS` (`15_000`), `COMPONENT_SNAPSHOT_QUIET_MS` (`250`), `COMPONENT_SNAPSHOT_SETTLE_CAP_MS` (`8_000`), `COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS` (`6`), `SnapshotNativeImage`, `BoundedSnapshotPngResult`, and pure injectable `encodeBoundedSnapshotPng(image, maxBytes)`.
  - `app-export.ts`: exports `ComponentSnapshotRenderRequest`, `ComponentSnapshotRenderResult`, and `renderComponentSnapshot(request, registry, signal)` sharing `appExportWindowOptions`, `markAuxiliaryWindow`, `guardAppExportContents`, `withAppExportRegistration`, `waitForQuietNetwork`, `APP_EXPORT_SETTLE_SCRIPT`, `APP_EXPORT_DARK_SCRIPT`, and per-capture `designFrameZoomGate.enter(1, signal)`.
- **Main — Sequential snapshot queue & lifecycle (`main/services/design-canvas/components/` & `main/services/design-canvas/`):**
  - `components/component-snapshot-queue.ts` (new, pure injectable) + `components/component-snapshot-queue.test.ts` (new): `createComponentSnapshotQueue` / `ComponentSnapshotQueue` with global concurrency 1, max 24 queued (dropping oldest queued as `"superseded"`), `(workspaceId, frameId)` supersedence (cancelling queued or aborting in-flight), pre-run `verifyRunning` re-check, `syncBoardStatus`, `cancelBoard`, `cancelWorkspace`, `cancelSender`, `cancelFrames`, and `dispose`.
  - `main/services/design-canvas/main.ts`: instantiates `designComponentSnapshots`, subscribes `designBoardServers.onStatus` → `syncBoardStatus`, cancels on `designCanvasWorkspaceCleanup.forgetWorkspace`.
  - `main/index.ts`: calls `designComponentSnapshots.dispose()` on `will-quit` alongside `designBoardServers.dispose()`.
- **Main — IPC handlers & preload bridge (`main/handlers/` & `renderer/lib/ipc.ts`):**
  - `main/handlers/design-canvas.ts` (+ `.test.ts`) & `main/handlers/design-canvas-main.ts`: registers `designCanvas:captureComponentSnapshot` and `designCanvas:cancelComponentSnapshots`, gated behind `deps.enabled()` + `deps.appFrames?.enabled()`, kind-strict `runningBoardOrigin`, sender reset hook (`whenSenderResets(event, "componentSnapshots", ...)`), returns `{ dataUrl, origin, width, height, bytes }` or `{ error }`.
  - `renderer/lib/ipc.ts`: adds `captureComponentSnapshot` and `cancelComponentSnapshots` to `designCanvasApi` (`"designCanvas:"` already allowlisted in `renderer/preload-channels.ts:19`).
- **Renderer — Cache, scheduler & `ComponentNode` (`renderer/design/`):**
  - `renderer/design/frame-snapshots.ts` (+ `.test.ts`) & `renderer/design/nodes/frame-parts.tsx`: widens `version` to `FrameSnapshotKey = number | string`, exports `componentSnapshotKey` & `DESIGN_SNAPSHOT_MAX_TOTAL_BYTES` (`24 * 1024 * 1024`), adds incremental byte-budget LRU eviction.
  - `renderer/design/component-snapshots.ts` (new) + `renderer/design/component-snapshots.test.tsx` (new): `selectOffLiveComponentTargets` (strict `DESIGN_LIVE_MIN_ZOOM = 0.25` floor, visible area sort, max 24 batch), `useBoardSaveGenerations` (independent `designCanvas:appSaved` listener per `workspaceId`/`appRoot`), and `useComponentSnapshots` (150 ms debounced sequential scheduler, flush-before-capture, skip-key tracking, automatic cancellation on unmount/switch/live-promotion/board-stop/zoom-drop).
  - `renderer/design/nodes/design-node-context.ts`, `renderer/design/nodes/component-node.tsx` (+ `.test.tsx`), `renderer/design/design-canvas.tsx`: threads `boardSaveGen` and `componentSnapshotSkipped` into `ComponentNodeView`, renders crisp unobstructed `<img data-component-snapshot="true">` when an off-live snapshot is available for the active `boardRunKey`, preserves previous-`saveGen` snapshot during save refresh (clearing immediately on board stop/restart/resize/dark/skip), and keeps `"Not live"` fallback whenever unavailable.

**Tech Stack:** Electron 43.8.4, React 19.2.7, `@xyflow/react` 12.11.6, TypeScript, `tsx --test`, `@testing-library/react`, happy-dom, Playwright Electron in Cua Space (`CUA_SPACE=aiden-p6c-e2e`).

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md) (§6.7, §8 row 6, §9, S73, S390, S396, S400, S403, S408, S413).

**Earlier plans:** [3a](2026-11-24-design-mode-v2-p3a-live-frames.md), [4a](2026-11-29-design-mode-v2-p4-see-and-point.md), [6a](2026-11-30-design-mode-v2-p6-component-cards.md), [6b](2026-12-01-design-mode-v2-p6b-next-runtime-design-md.md), [7](2026-11-30-design-mode-v2-p7-launch.md).

**Stacking:**
- Branch: `t3/design-mode-v2-p6c`, created locally from local `t3/design-mode-v2-p6b` (`8e684eb59`, Phase 6b CLEAN).
- **Release hold:** Do NOT `git push`, open PRs, or trigger/rerun CI while the shared CI runners are running a release. Commit locally only.
- When `t3/design-mode-v2-p6b` moves or lands on `origin/main`, merge it into `t3/design-mode-v2-p6c` (never rebase); resolve conflicts in `package.json`, `scripts/ci-test-registry.json`, `scripts/ci-e2e-spec-map.json`, and `docs/plans/README.md` by union.

---

## Scope

**In (Phase 6c — this plan):**
- Pre-build Spike Gate (**Probe 5**) — **completed on Linux arm64 under `xvfb-run` in Cua Space `aiden-p6c-probe` before plan finalization (12/12 checks PASS; see Spike Outcomes below)**.
- Pure bounded PNG encoder (`encodeBoundedSnapshotPng`, `512 KiB` cap, max 6 `NativeImage.resize` steps, clean `"too-large"` skip) in `app-export-core.ts` and hardened `renderComponentSnapshot` in `app-export.ts` (per-capture `designFrameZoomGate.enter(1, signal)`, post-load `setContentSize`, post-load CDP `Emulation.setEmulatedMedia` + `APP_EXPORT_DARK_SCRIPT` with `debugger.detach()` in `finally`, exact viewport `capturePage(rect, { stayHidden: true })`, abort-immediate window destroy).
- Sequential global queue `main/services/design-canvas/components/component-snapshot-queue.ts` (concurrency 1, max 24 queued, `(workspaceId, frameId)` supersedence, pre-run `runningBoardOrigin` check, cancellation on board stop/restart/workspace forget/sender reset/explicit cancel/quit).
- Main IPC handlers (`designCanvas:captureComponentSnapshot`, `designCanvas:cancelComponentSnapshots`) gated behind `designLiveEnabled()` + `renderer/lib/ipc.ts` wrappers.
- `FrameSnapshotCache` key widening (`number | string`), `componentSnapshotKey({ boardRunKey, saveGen, viewport, dark })`, and 24 MiB total byte-budget LRU cap.
- Renderer scheduler `renderer/design/component-snapshots.ts` (zoom floor `DESIGN_LIVE_MIN_ZOOM = 0.25`, `useBoardSaveGenerations` on `designCanvas:appSaved`, 150 ms debounce, flush-before-capture, cancellation on promotion/switch/unmount) and `ComponentNodeView` crisp snapshot rendering with `"Not live"` fallback.
- Offline Electron E2E extension to `tests/e2e/design-live-components.spec.ts` Scenario A (distinct viewports & `@media` queries on off-live cards #7–#8, `Button.tsx` save refresh, click-to-promote, Light/Dark/Berry screenshots + axe) and `scripts/ci-e2e-spec-map.json` mapping.
- Docs (`docs/design-mode.md`, `docs/plans/README.md`, spec `S440–S448`, `.memory/design-mode.md`).

**Out of scope for Phase 6c:**
- Offscreen snapshots for regular live app route frames (`kind: "app"`), static `file` frames, or `artifact` frames (they keep their existing retiring on-screen capture behavior).
- Multi-card `/__aiden/board` mega-page or pooled long-lived hidden `BrowserWindow` (explicitly rejected per M3).
- Disk persistence of snapshots across app restarts (`FrameSnapshotCache` remains memory-only for the current app run).
- Raising the 6-live iframe cap (`DESIGN_LIVE_LIMIT = 6` stays unchanged).
- New analytics events (zero files touched in `main/services/analytics/`), onboarding/art changes, or Remote/iOS/Android/`aiden serve` CLI changes (desktop-only).

---

## Pre-build Spike Outcomes (Probe 5 — Completed 2026-12-01)

Executed on **Linux arm64** inside an isolated Cua Space (`CUA_SPACE=aiden-p6c-probe`, gVisor, `xvfb-run --auto-servernum dbus-run-session`, **Electron 43.8.4**, Node `v24.22.1` inside Electron / `v22.23.4` outer runner; Space deleted and temp probe scripts removed after run) importing the real `appExportWindowOptions`, `guardAppExportContents`, `withAppExportRegistration`, `waitForQuietNetwork`, `APP_EXPORT_SETTLE_SCRIPT`, `APP_EXPORT_DARK_SCRIPT`, `abortableSleep`, `AppFrameRegistry`, and `createDesignZoomGate` directly from commit `8e684eb59`.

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
| Hardened app export window | `renderAppFrame(request, registry)` enters `designFrameZoomGate.enter(1)`, builds `new BrowserWindow(appExportWindowOptions(viewport))`, calls `markAuxiliaryWindow`, `guardAppExportContents(contents, origin)`, `withAppExportRegistration`, `loadURL`, `APP_EXPORT_DARK_SCRIPT`, `waitForQuietNetwork`, `APP_EXPORT_SETTLE_SCRIPT`, `setContentSize`, and `capturePage(rect, { stayHidden: true })`. Currently grows height to `scrollHeight` (up to `DESIGN_EXPORT_MAX_HEIGHT`) and returns raw `Uint8Array` with no `AbortSignal`, no `Emulation.setEmulatedMedia`, and no 512 KiB size cap. | `main/services/design-canvas/app-frames/app-export.ts:28-84`, `app-export-core.ts:13-237` |
| Zoom gate | `designFrameZoomGate = createDesignZoomGate()` in `frame-render.ts:51-52`; `zoom-gate.ts:42-71` supports `enter(wanted, signal)` with FIFO admission across zoom levels so a queued 2× waiter is never starved by arriving 1× waiters. | `main/services/design-canvas/frame-render.ts:51-52`, `zoom-gate.ts:10-73` |
| Kind-strict board origin & status | `runningBoardOrigin(live, workspaceId, appRoot)` checks `snapshot.boards` for `phase === "running"` and confirms `boardForOrigin(origin)` matches `{ workspaceId, appRoot, server: "board" }`. `designBoardServers.onStatus` emits `DesignBoardSnapshot` with per-board `{ phase, origin, since, revision }`. | `main/services/design-canvas/app-frames/running-app-origin.ts:37-51`, `components/board-server-main.ts:119-150,850-934` |
| Save watcher for boards | `designBoardServers.onStatus` already calls `designAppSaveWatcher.syncBoards(snapshot)`, broadcasting `designCanvas:appSaved` (`{ workspaceId, appRoot, elapsedMs, own? }`) whenever files under `appRoot` (including `Button.tsx` and `.aiden/canvas/setup.tsx`) change on disk. | `main/services/design-canvas/main.ts:579-597`, `renderer/shared/design-canvas/app-saved.ts:9-13` |
| Sender reset & workspace cleanup | `createSenderResets()` in `main/handlers/design-canvas-sender-resets.ts` supports multiple named keys per `webContents` (runs on `did-navigate`, `render-process-gone`, `destroyed`). `designCanvasWorkspaceCleanup.forgetWorkspace` cleans up save watcher, Styles watcher, errors, app servers, and board servers. `main/index.ts:480` calls `designBoardServers.dispose()`. | `main/handlers/design-canvas-sender-resets.ts:15-41`, `main/services/design-canvas/main.ts:184-200`, `main/index.ts:480` |
| Preload IPC allowlist | `renderer/preload-channels.ts:19` allows the `"designCanvas:"` prefix; `main/handlers/design-canvas.test.ts:228-234` asserts 0 `designCanvas:` handlers register when `enabled: false`. | `renderer/preload-channels.ts:19`, `main/handlers/design-canvas.test.ts:228-234` |
| Renderer snapshot cache & retiring hook | `FrameSnapshotCache` (`DESIGN_SNAPSHOT_LIMIT = 60`) keys by `frameId` with numeric `version: number` only and has no byte budget. `useFrameSnapshot(frameId, version)` and `useRetiringFrame({ frameId, version, live, showing, content })` also take `version: number`. | `renderer/design/frame-snapshots.ts:9-126`, `renderer/design/nodes/frame-parts.tsx:176-222` |
| Live set & zoom floor | `DESIGN_LIVE_LIMIT = 6`, `DESIGN_LIVE_MIN_ZOOM = 0.25`. `selectLiveFrames` returns an empty set below `0.25`, prioritizes `entered` then `selected`, then ranks remaining visible frames by screen-space intersection area descending (tie-broken by document order). | `renderer/design/live-set-core.ts:8-58` |
| `ComponentNodeView` | Subscribes to `useFrameSnapshot(frame.id, 0)` and captures on-screen via `useRetiringFrame` + 450 ms post-load timer. `componentNodeOverlay` unconditionally returns `{ title: "Not live", detail: "Click to load this card (up to 6 live frames at once)." }` whenever `!input.live` on a running board. | `renderer/design/nodes/component-node.tsx:101-144,254,402-426,749-788` |
| E2E fixture & Scenario A | `tests/fixtures/design-live-components/` has 8 exports in `Button.canvas.tsx` (`Primary`..`ExtraSmall`, all `260×140`) and `.aiden/canvas/setup.tsx` (`CanvasSetup`). `tests/e2e/design-live-components.spec.ts` Scenario A asserts 6 live iframes + 2 `"Not live"` overlays and click-to-promote. | `tests/fixtures/design-live-components/src/components/Button.canvas.tsx:1-55`, `.aiden/canvas/setup.tsx:1-31`, `tests/e2e/design-live-components.spec.ts:141-252` |

---

## Decisions (`S440–S448`)

Numbers `S390–S413` belong to Phase 6a and `S420–S430` belong to Phase 6b (`S431–S439` left spare). Phase 6c owns **`S440–S448`**:

| # | Decision | Spec ref |
|---|---|---|
| **S440** | **Sequential per-card offscreen snapshot architecture & Probe 5 gate (M3).** Visible off-live `component` frames outside the 6-live iframe cap render crisp PNG snapshots one card at a time from each card's own main-derived `origin + cardPath` at its own exact `frame.viewport` width/height — never via a shared `/__aiden/board` mega-page. Validated by Probe 5 on Linux arm64 (`xvfb-run`, Electron 43.8.4, Cua Space `aiden-p6c-probe`, 12/12 PASS, 565–727 ms/capture, zero hangs). | §6.7, §9, S400, S403, M3 |
| **S441** | **Hardened `renderComponentSnapshot` & per-capture `designFrameZoomGate` (M3).** `app-export.ts` exports `renderComponentSnapshot(request, registry, signal)` reusing `appExportWindowOptions`, `markAuxiliaryWindow`, `guardAppExportContents`, `withAppExportRegistration` (activating the default-session CSP `sandbox`, loopback filter, all-permissions deny layer, and download cancellation), `waitForQuietNetwork` (`quietMs: 250`, `capMs: 8_000`), `APP_EXPORT_SETTLE_SCRIPT`, and `APP_EXPORT_DARK_SCRIPT` with timeout `15_000 ms`. Enters `designFrameZoomGate.enter(1, signal)` strictly around each single capture and releases in `finally` immediately after `window.destroy()` (never starving 2× file-frame exports). Calls `window.setContentSize(viewport.width, viewport.height)` **after** `loadURL` (overcoming Linux/X11's `1279×1023` creation clamp) and applies post-load CDP `Emulation.setEmulatedMedia({ features: [{ name: "prefers-color-scheme", value: colorScheme }] })` (never pre-load, detaching in `finally`, wrapped best-effort so unavailable debuggers fall back cleanly to `APP_EXPORT_DARK_SCRIPT`). Captures exact `{ x: 0, y: 0, width: viewport.width, height: viewport.height }` via `capturePage(rect, { stayHidden: true })` (up to 3 attempts), downscales high-DPI (>1×) captures to `viewport`, never upscales OS-clamped bitmaps, and destroys the window immediately on `signal` abort. | §6.7, S73, S408, M3 |
| **S442** | **512 KiB PNG byte cap & `NativeImage.resize` downscale (`encodeBoundedSnapshotPng`, n3).** `app-export-core.ts` enforces `COMPONENT_SNAPSHOT_MAX_BYTES = 512 * 1024` (524,288 B) via `encodeBoundedSnapshotPng(image, maxBytes)`. If initial `toPNG().byteLength > maxBytes`, iteratively resizes with `NativeImage.resize({ width, height, quality: "good" })` using conservative step ratio `clamp(0.25, 0.85, sqrt(maxBytes / bytes) * 0.85)` preserving aspect ratio up to `6` steps (stopping at floor `32 px` on either side). If still `> maxBytes`, returns `{ ok: false, reason: "too-large" }` so main answers `{ error: "too-large" }` and the card falls back cleanly to `"Not live"`. | §6.7, n3 |
| **S443** | **Sequential `ComponentSnapshotQueue` with bounded depth, supersedence & lifecycle cancellation (M3).** `main/services/design-canvas/components/component-snapshot-queue.ts` runs globally at concurrency `1` with max queue depth `COMPONENT_SNAPSHOT_MAX_QUEUED = 24` (evicting the oldest queued job with `{ error: "superseded" }` when full) and retains zero PNG buffers in main after returning. Enqueuing a newer request for `(workspaceId, frameId)` supersedes any older queued or in-flight request for that card (aborting its `AbortController`). Re-verifies `verifyRunning()` (`runningBoardOrigin` + `enabled`) immediately before opening a window so stale queued jobs drop with `"app-not-running"`. Cancels in-flight and queued jobs on: `syncBoardStatus` (board stops, crashes, or changes `origin`/`since`), `cancelWorkspace` (`forgetWorkspace`), `cancelSender` (`whenSenderResets`), explicit `cancelFrames` IPC, and `dispose()` (`will-quit`). | §6.7, S408, M3 |
| **S444** | **IPC contract (`designCanvas:captureComponentSnapshot` & `designCanvas:cancelComponentSnapshots`).** Both channels sit under the existing `"designCanvas:"` prefix (`renderer/preload-channels.ts`), gated on `deps.enabled()` AND `deps.appFrames?.enabled()` (answering `{ error: "live-off" }` / `false` under `AIDEN_DESIGN_LIVE=0`). `captureComponentSnapshot(chatId, frameId)` validates `chatId`/`frameId` and attended chat, reads `frame` from `deps.store.get`, requires `frame.kind === "component"` with valid `appRoot`, `componentFile`, `exportName`, and `viewport`, resolves kind-strict `runningBoardOrigin`, constructs `${origin}${componentCardPath(...)}` in main (renderer never supplies URLs, paths, or dimensions), and returns `{ dataUrl, origin, width, height, bytes }` or `{ error: "live-off" \| "app-not-running" \| "too-large" \| "superseded" \| "canceled" \| "failed" \| "unavailable" }`. `cancelComponentSnapshots(chatId, frameIds?)` cancels queued/in-flight captures for that chat's workspace (all or specified `frameIds`, capped at 64 IDs). | §6.7, S390, S408 |
| **S445** | **`FrameSnapshotCache` composite key & 24 MiB renderer memory cap (M3, n3).** Widens `FrameSnapshotCache`, `captureFrameSnapshot`, `useFrameSnapshot`, and `useRetiringFrame` to accept `FrameSnapshotKey = number \| string` (100% backward compatible for numeric versions). Component cards key snapshots with `componentSnapshotKey({ boardRunKey, saveGen, viewport, dark })` = `c:${boardRunKey}\|g:${saveGen}\|${viewport.width}x${viewport.height}\|${dark ? "dark" : "light"}` where `boardRunKey = "${board.origin}#${board.since}"` (null when `board.phase !== "running"`, so stopped/restarted board snapshots never linger). Adds an incremental `DESIGN_SNAPSHOT_MAX_TOTAL_BYTES = 24 * 1024 * 1024` (24 MiB) LRU byte cap alongside `DESIGN_SNAPSHOT_LIMIT = 60` (evicting least-recently-used entries whenever count OR total string byte length exceeds its cap). | §6.7, M3, n3 |
| **S446** | **Renderer offscreen scheduler, `DESIGN_LIVE_MIN_ZOOM` alignment & save refresh (`renderer/design/component-snapshots.ts`).** `selectOffLiveComponentTargets` returns `[]` whenever `!(viewport.zoom >= DESIGN_LIVE_MIN_ZOOM)` (`0.25`), `!designLive`, or `hidden`; selects visible off-live `component` frames on the shown page whose board is `"running"`, not already cached under `snapshotKey`, and not marked skipped for `snapshotKey`, ordered by visible screen area descending then document order (capped at 24). `useBoardSaveGenerations(workspaceId, designLive)` subscribes directly to `designCanvasApi.onDesignAppSaved` and increments `saveGen` per `appRoot` for `workspaceId` (even when 0 component cards are currently live). `useComponentSnapshots` debounces `150 ms`, calls `flushCanvas()` when edits are pending, dispatches one capture at a time, validates returned `origin === board.origin`, writes via `designFrameSnapshots.set` with stamp guard, records skipped keys (`too-large`/`failed`) so failed cards do not spin-retry until `snapshotKey` changes, and calls `cancelComponentSnapshots` on unmount, chat/workspace/page switch, zoom `< 0.25`, board stop/restart, or card promotion into `live`. | §6.7, M3 |
| **S447** | **`ComponentNode` off-live crisp snapshot & `"Not live"` fallback.** When `board?.phase === "running"` and `!live`: if a snapshot is available for the active `boardRunKey` (exact `snapshotKey`, or previous `saveGen` for the same `(boardRunKey, viewport, dark)` while a save refresh is in flight and not skipped), `componentNodeOverlay` returns `null` and `ComponentNodeView` renders `<img data-component-snapshot="true" src={displayedSnapshot} alt={frame.title} draggable={false} className="block h-full w-full object-cover object-top" />` unobstructed (clicking selects & promotes the card to live, with the iframe loading over the snapshot without flashing a skeleton). While capturing initially, below `0.25` zoom with no snapshot, or when skipped/failed, `componentNodeOverlay` keeps `{ title: "Not live", detail: "Click to load this card (up to 6 live frames at once)." }`. When the board stops, crashes, installs, starts, awaits approval, or `designLive === false`, `boardRunKey` is `null` and existing status overlays take precedence with zero stale snapshot underneath. | §6.7, S396, M3 |
| **S448** | **Offline Electron E2E, docs & desktop-only boundary.** Extends `tests/e2e/design-live-components.spec.ts` Scenario A to assert off-live cards #7–#8 render distinct, non-blank PNG snapshots honoring distinct `@media` viewport queries, refresh automatically on `Button.tsx` disk save, promote to live on click, and pass axe + Light/Dark/Berry screenshots; maps new snapshot files in `scripts/ci-e2e-spec-map.json` and registers new unit suites in `package.json` + `scripts/ci-test-registry.json`. Updates `docs/design-mode.md`, `docs/plans/README.md`, spec `S440–S448`, and `.memory/design-mode.md`. Desktop-only (`darwin \|\| linux`); zero new analytics; zero Remote/iOS/Android/CLI changes. | §6.7, §6.10, §7, §8 |

---

## Implementation Tasks

### Task 1: Bounded PNG encoder & hardened `renderComponentSnapshot` (`S441`, `S442`)

**Files:**
- Modify: `main/services/design-canvas/app-frames/app-export-core.ts`
- Modify: `main/services/design-canvas/app-frames/app-export-core.test.ts`
- Modify: `main/services/design-canvas/app-frames/app-export.ts`

**Steps:**
- [ ] **1.1 Add component snapshot constants & `encodeBoundedSnapshotPng` to `main/services/design-canvas/app-frames/app-export-core.ts`:**
  - Export constants:
    - `COMPONENT_SNAPSHOT_MAX_BYTES = 512 * 1024` (524,288 bytes)
    - `COMPONENT_SNAPSHOT_TIMEOUT_MS = 15_000`
    - `COMPONENT_SNAPSHOT_QUIET_MS = 250`
    - `COMPONENT_SNAPSHOT_SETTLE_CAP_MS = 8_000`
    - `COMPONENT_SNAPSHOT_MAX_DOWNSCALE_STEPS = 6`
    - `COMPONENT_SNAPSHOT_MIN_SIDE = 32`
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
      colorScheme?: "light" | "dark";
    }
    export type ComponentSnapshotRenderResult =
      | { ok: true; dataUrl: string; width: number; height: number; bytes: number }
      | { ok: false; reason: "too-large" | "empty" };
    ```
  - Implement `renderComponentSnapshot(request, registry, signal?)`:
    1. Enter `const leave = await designFrameZoomGate.enter(1, signal);` — release `leave()` in outer `finally` **strictly after** `window.destroy()` (never held across cards).
    2. Check `signal?.aborted` before creating `new BrowserWindow(appExportWindowOptions(viewport))` + `markAuxiliaryWindow(window)`.
    3. Call `const guard = guardAppExportContents(contents as never, request.origin);`.
    4. Inside `withAppExportRegistration(live, contents.id, async (inner) => { ... }, { timeoutMs: COMPONENT_SNAPSHOT_TIMEOUT_MS, signal })`:
       - Register an abort listener on `inner` that immediately calls `if (!window.isDestroyed()) window.destroy()` so an aborted `loadURL`, `executeJavaScript`, or `capturePage` unwinds without hanging; clean up the listener in `finally`.
       - Record `startedAt = Date.now()`, await `window.loadURL(request.url)`, call `guard.markLoaded()`.
       - Check `if (inner.aborted)` → throw abort error.
       - **Post-load CDP colorScheme emulation (Probe 5 invariant 1):** inside a guarded `try/catch`, attach `contents.debugger.attach("1.3")`, set `cdpAttached = true`, and await `contents.debugger.sendCommand("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: request.colorScheme === "dark" ? "dark" : "light" }] })`. Always detach in `finally` (`if (cdpAttached && !contents.isDestroyed()) try { contents.debugger.detach(); } catch {}`).
       - If `request.colorScheme === "dark"`, await `contents.executeJavaScript(APP_EXPORT_DARK_SCRIPT)`.
       - **Post-load `setContentSize` (Probe 5 invariant 2):** call `window.setContentSize(viewport.width, viewport.height)` so Linux/X11 honors viewports exceeding the xvfb screen size (up to `4000×4000`).
       - Await `waitForQuietNetwork({ lastRequestAt: () => live?.lastExportRequest(contents.id), now: Date.now, sleep: abortableSleep, startedAt, quietMs: COMPONENT_SNAPSHOT_QUIET_MS, capMs: COMPONENT_SNAPSHOT_SETTLE_CAP_MS, signal: inner })`.
       - Await `contents.executeJavaScript(APP_EXPORT_SETTLE_SCRIPT)`.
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
      | "failed"
      | "unavailable";

    export type ComponentSnapshotResult =
      | { dataUrl: string; origin: string; width: number; height: number; bytes: number }
      | { error: ComponentSnapshotError };

    export interface ComponentSnapshotJobInput {
      workspaceId: string;
      appRoot: string;
      frameId: string;
      senderId: number;
      origin: string;
      boardSince?: number;
      url: string;
      width: number;
      height: number;
      colorScheme?: "light" | "dark";
      /** Re-checked immediately before opening the hidden window; false drops with "app-not-running". */
      verifyRunning(): Promise<boolean>;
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
      - Pops head job, creates fresh `AbortController`, checks `disposed` / already canceled, awaits `job.verifyRunning()` (catching errors as `false`), checks abort again; if not running, resolves `{ error: "app-not-running" }` and continues loop without calling `deps.render`.
      - Calls `deps.render({ url, origin, width, height, colorScheme }, controller.signal)`:
        - If aborted during render → resolves `{ error: cancelReason }` (`"superseded"` or `"canceled"`).
        - If `result.ok` → resolves `{ dataUrl: result.dataUrl, origin: job.origin, width: result.width, height: result.height, bytes: result.bytes }` (retains **zero** reference to `dataUrl` in the queue afterwards).
        - If `!result.ok && result.reason === "too-large"` → resolves `{ error: "too-large" }`.
        - Otherwise (empty / timeout / load error) → resolves `{ error: "failed" }`.
    - Cancellation methods:
      - `cancelWorkspace(workspaceId: string): void` — cancels queued + aborts active jobs matching `workspaceId` with `"canceled"`.
      - `cancelBoard(workspaceId: string, appRoot: string): void` — cancels queued + aborts active jobs matching `(workspaceId, appRoot)` with `"canceled"`.
      - `cancelSender(senderId: number): void` — cancels queued + aborts active jobs matching `senderId` with `"canceled"`.
      - `cancelFrames(workspaceId: string, frameIds?: ReadonlySet<string>): void` — cancels queued + aborts active jobs for `workspaceId` (all frames if `frameIds` omitted, else those in `frameIds`) with `"canceled"`.
      - `syncBoardStatus(snapshot: DesignBoardSnapshot): void` — tracks running `(workspaceId, appRoot)` → `${origin}#${since}`; for every board in `snapshot.boards` (and previously tracked boards for `snapshot.workspaceId` that vanished), if `phase !== "running"` or `${origin}#${since}` changed, calls `cancelBoard(workspaceId, appRoot)`.
      - `dispose(): void` — sets `disposed = true`, cancels all queued and active jobs with `"canceled"`.
      - `stats(): { active: number; queued: number }` — lightweight inspection for tests.
- [ ] **2.2 Write comprehensive behavioral tests in `main/services/design-canvas/components/component-snapshot-queue.test.ts`:**
  - Strictly sequential execution: enqueue 3 distinct cards with deferred renderers → assert `maxInFlight === 1`, FIFO order, and all 3 resolve with their own payload.
  - Supersedence of queued job: while card A runs, enqueue card B twice → first B resolves `{ error: "superseded" }`, second B runs after A and resolves with dataUrl.
  - Supersedence of in-flight job: while card A runs, enqueue a newer A → first A's `AbortSignal` fires and resolves `{ error: "superseded" }`, second A runs to completion.
  - Queue depth cap (`24`): while 1 job is active, enqueue 25 distinct jobs → oldest queued resolves `{ error: "superseded" }`, queue stays bounded at 24.
  - Pre-run `verifyRunning` re-check: job waiting in queue whose `verifyRunning()` returns `false` resolves `{ error: "app-not-running" }` with 0 calls to `render`.
  - `syncBoardStatus`: transitioning board from `running` to `stopped`/`crashed` OR restarting with new `since`/`origin` cancels in-flight & queued jobs for that `(workspaceId, appRoot)` without touching another `appRoot` or workspace.
  - `cancelWorkspace`, `cancelSender`, `cancelFrames`, and `dispose()` each abort active jobs and clear matching queued jobs cleanly.
  - Zoom-gate fairness test using real `createDesignZoomGate()`: enqueue 2 component snapshots whose fake `render` enters `gate.enter(1, signal)`; while snapshot #1 holds `zoom = 1`, enqueue a `gate.enter(2)` (simulating a 2× file-frame PNG export) → assert the 2× export enters BEFORE snapshot #2!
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
    ```
  - Wire `componentSnapshots: designComponentSnapshots` in `main/handlers/design-canvas-main.ts`.
  - Register `"designCanvas:captureComponentSnapshot"` (`async (event, chatId, frameId): Promise<ComponentSnapshotResult>`):
    1. If `!deps.enabled()` throw `new Error(UNAVAILABLE)` (matching all other `designCanvas:*` handlers so the flag-off registration test in `design-canvas.test.ts:228` stays green).
    2. Validate `assertDesignCanvasChatId(chatId)` and `typeof frameId === "string" && frameId.length > 0 && frameId.length <= 128` (else throw `"Invalid design frame."`).
    3. Check `const live = deps.appFrames; if (!live || !live.enabled()) return { error: "live-off" };`.
    4. If `!live.componentSnapshots` return `{ error: "unavailable" }`.
    5. Check attended chat (`const chat = await deps.getChat(chatId); if (!chat || !attended(chat)) return { error: "unavailable" };`).
    6. Read stored canvas doc (`const workspaceId = designCanvasWorkspaceOf(chat); const { doc } = await deps.store.get(chat.id, { workspaceId });`).
    7. Find `frame = doc.frames.find((entry) => entry.id === frameId)` and require `frame?.kind === "component"`, `typeof frame.appRoot === "string"`, `typeof frame.componentFile === "string"`, `typeof frame.exportName === "string"`, and `frame.viewport` with valid finite positive dimensions within `COMPONENT_FRAME_LIMITS`. Else return `{ error: "unavailable" }`.
    8. Resolve kind-strict `origin = await runningBoardOrigin(live, workspaceId, frame.appRoot)`. If `!origin` return `{ error: "app-not-running" }`.
    9. Compute `const cardPath = componentCardPath(frame.componentFile, frame.exportName);` and derive `senderId` from `deps.senderOf?.(event)` (using a WeakMap<object, number> or `sender.id` with `deps.whenSenderResets?.(event, "componentSnapshots", () => live.componentSnapshots?.cancelSender(senderId))`).
    10. Enqueue into `live.componentSnapshots.enqueue({ workspaceId, appRoot: frame.appRoot, frameId: frame.id, senderId, origin, url: `${origin}${cardPath}`, width: frame.viewport.width, height: frame.viewport.height, ...(frame.colorScheme ? { colorScheme: frame.colorScheme } : {}), verifyRunning: async () => live.enabled() && (await runningBoardOrigin(live, workspaceId, frame.appRoot!)) === origin })`.
  - Register `"designCanvas:cancelComponentSnapshots"` (`async (event, chatId, frameIds?): Promise<boolean>`):
    1. If `!deps.enabled()` throw `new Error(UNAVAILABLE)`.
    2. Validate `assertDesignCanvasChatId(chatId)`; if `frameIds !== undefined`, require array of ≤ 64 valid frame ID strings (else throw).
    3. If `!deps.appFrames?.enabled() || !deps.appFrames.componentSnapshots` return `false`.
    4. Resolve attended chat → `workspaceId`, call `deps.appFrames.componentSnapshots.cancelFrames(workspaceId, frameIds ? new Set(frameIds) : undefined)`, return `true`.
- [ ] **3.3 Expose renderer wrappers in `renderer/lib/ipc.ts`:**
  - Add `captureComponentSnapshot(chatId: string, frameId: string)` and `cancelComponentSnapshots(chatId: string, frameIds?: readonly string[])` to `designCanvasApi`.
- [ ] **3.4 Add behavioral IPC tests in `main/handlers/design-canvas.test.ts`:**
  - `designCanvas:captureComponentSnapshot`:
    - Under `live.enabled() === false` → `{ error: "live-off" }`.
    - Non-component frame (`app`, `file`, `note`) or missing frame → `{ error: "unavailable" }`.
    - Bot/owner chat → `{ error: "unavailable" }`.
    - Running app server only (no running board server) → `{ error: "app-not-running" }` (kind-strict `runningBoardOrigin`).
    - Running board server → constructs exact `${boardOrigin}/__aiden/card?file=…&export=…` with `frame.viewport` & `frame.colorScheme`, returns `{ dataUrl, origin, width, height, bytes }`.
    - Oversized render returning `"too-large"` → `{ error: "too-large" }`.
    - `designCanvas:cancelComponentSnapshots` aborts an in-flight capture and returns `{ error: "canceled" }` to the caller.
    - Sender reset callback cancels in-flight captures for that sender.
  - Run: `npx tsx --test main/handlers/design-canvas.test.ts`.

---

### Task 4: `FrameSnapshotCache` key widening & 24 MiB memory cap (`S445`)

**Files:**
- Modify: `renderer/design/frame-snapshots.ts`
- Modify: `renderer/design/frame-snapshots.test.ts`
- Modify: `renderer/design/nodes/frame-parts.tsx`

**Steps:**
- [ ] **4.1 Widen `FrameSnapshotCache` & add byte-budget LRU eviction in `renderer/design/frame-snapshots.ts`:**
  - Export `type FrameSnapshotKey = number | string;`
  - Export `DESIGN_SNAPSHOT_MAX_TOTAL_BYTES = 24 * 1024 * 1024;` (24 MiB)
  - Export pure key builder:
    ```ts
    export function componentSnapshotKey(input: {
      boardRunKey: string;
      saveGen: number;
      viewport: { width: number; height: number };
      dark: boolean;
    }): string {
      return `c:${input.boardRunKey}|g:${input.saveGen}|${input.viewport.width}x${input.viewport.height}|${input.dark ? "dark" : "light"}`;
    }
    ```
  - Update `FrameSnapshotCache`:
    - Constructor: `constructor(private readonly limit = DESIGN_SNAPSHOT_LIMIT, private readonly maxTotalBytes = DESIGN_SNAPSHOT_MAX_TOTAL_BYTES) {}`
    - Track `private totalBytes = 0;` and store `{ version: FrameSnapshotKey; dataUrl: string; bytes: number }` per `frameId` (`bytes = dataUrl.length`, i.e., ASCII base64 length matching UTF-8 bytes; UTF-16 is ≤ 2× and bounded cleanly).
    - On `set(frameId, version, dataUrl, stamp?)`:
      - Reject if `at <= (this.newest.get(frameId) ?? 0)`.
      - If replacing an existing `frameId`, subtract `prev.bytes` from `this.totalBytes`.
      - Add new entry and increment `this.totalBytes += bytes`.
      - While `this.entries.size > this.limit || (this.entries.size > 1 && this.totalBytes > this.maxTotalBytes)`, evict the oldest key (`this.entries.keys().next().value`) and subtract its `bytes`.
    - On `forget(frameId)`: subtract `removed.bytes` from `this.totalBytes`.
    - Expose `get(frameId: string, version: FrameSnapshotKey): string | undefined` (still moves read entry to MRU end!).
    - Expose `byteSize(): number` (for tests).
  - Widen `captureFrameSnapshot` and `useFrameSnapshot` to take `version: FrameSnapshotKey = 0`.
  - Widen `useRetiringFrame` in `renderer/design/nodes/frame-parts.tsx` to take `version: FrameSnapshotKey`.
- [ ] **4.2 Extend `renderer/design/frame-snapshots.test.ts`:**
  - Verify `componentSnapshotKey` produces distinct keys when any of `boardRunKey`, `saveGen`, `viewport.width`, `viewport.height`, or `dark` changes.
  - Verify string keys work identically with `get`/`set`/`forget`/`stamp` invalidation.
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
    - `COMPONENT_SNAPSHOT_MAX_BATCH = 24`
  - Export pure `boardRunKeyFor(board: DesignBoardStatus | undefined): string | null`:
    - Returns `board && board.phase === "running" && board.origin ? `${board.origin}#${board.since}` : null`.
  - Export pure `selectOffLiveComponentTargets(input)`:
    - Inputs: `{ frames, viewport, view, live, boardSnapshot, saveGens, cache, skipped, enabled, hidden }`.
    - If `!enabled || hidden || !(viewport.zoom >= DESIGN_LIVE_MIN_ZOOM)` return `[]`.
    - For each `frame` in `frames` with `frame.kind === "component" && !frame.hidden && !live.has(frame.id)`:
      - Resolve `board = boardStatusFor(boardSnapshot, frame.appRoot)`.
      - Compute `boardRunKey = boardRunKeyFor(board)`; if `!boardRunKey` skip.
      - Compute screen-space intersection area (identical formula to `selectLiveFrames`); if `visible <= 0` skip.
      - Compute `viewportBox = frame.viewport ?? COMPONENT_DEFAULT_VIEWPORT`, `dark = frame.colorScheme === "dark"`, `saveGen = saveGens.get(frame.appRoot ?? ".") ?? 0`, `key = componentSnapshotKey({ boardRunKey, saveGen, viewport: viewportBox, dark })`.
      - If `cache.get(frame.id, key) !== undefined` skip.
      - If `skipped.get(frame.id) === key` skip.
      - Push `{ frameId: frame.id, appRoot: frame.appRoot ?? ".", boardRunKey, origin: board!.origin!, key, area: visible, order }`.
    - Sort by `b.area - a.area || a.order - b.order`, slice to `COMPONENT_SNAPSHOT_MAX_BATCH`.
  - Export `useBoardSaveGenerations(workspaceId: string, enabled: boolean)`:
    - Holds `React.useState<ReadonlyMap<string, number>>(() => new Map())` reset when `workspaceId` changes.
    - Subscribes to `designCanvasApi.onDesignAppSaved` whenever `enabled` is true; when `saved.workspaceId === workspaceId`, increments `next.get(saved.appRoot) ?? 0` by `1`.
    - Returns `{ saveGens, saveGenOf(appRoot: string): number }`.
  - Export `useComponentSnapshots(input)`:
    - Inputs: `{ chatId, workspaceId, frames, viewport, view, live, boardSnapshot, saveGens, enabled, hidden, flushCanvas, cache?, api? }`.
    - Maintains a `skipped` map (`Map<string, string>`, `frameId -> snapshotKey`) + `skipVersion` state bump so `ComponentNodeView` re-renders immediately when a key is skipped (`too-large`/`failed`) and drops any stale previous-`saveGen` image back to `"Not live"`.
    - Tracks in-flight target `{ frameId, key, chatId }` in a ref.
    - Whenever the active `inFlight` target enters `live`, changes `key`, drops off-screen, board stops/restarts, zoom drops `< 0.25`, or chat/page/canvas unmounts: marks the current run stale and calls `void api.cancelComponentSnapshots(chatId, [inFlight.frameId]).catch(() => undefined)` (or omits `frameIds` on chat/workspace switch or unmount).
    - Debounces scheduling by `COMPONENT_SNAPSHOT_DEBOUNCE_MS` (`150 ms`), runs an async sequential loop over `selectOffLiveComponentTargets(...)`:
      1. Calls `await flushCanvas()` once per batch before capturing so main's stored doc reflects recent viewport/dark edits.
      2. Re-checks target eligibility after `flushCanvas()`.
      3. Takes `const stamp = cache.stamp(target.frameId)`.
      4. Calls `const res = await api.captureComponentSnapshot(chatId, target.frameId)`.
      5. Ignores result if run was superseded/cancelled, or if `target.key` is no longer current.
      6. On `"dataUrl" in res`: verifies `res.origin === target.origin`, stores `cache.set(target.frameId, target.key, res.dataUrl, stamp)` (clearing any `skipped` entry for `target.frameId`).
      7. On `"error" in res`: if `res.error === "too-large" || res.error === "failed"`, marks `skipped.set(target.frameId, target.key)` and bumps `skipVersion`; if `res.error === "superseded" || res.error === "canceled" || res.error === "app-not-running" || res.error === "live-off"`, does NOT mark skipped (so it cleanly re-runs when eligible again).
    - Returns `{ isSkipped(frameId: string, key: string): boolean }`.
- [ ] **5.2 Wire into `DesignCanvas` (`renderer/design/design-canvas.tsx`) and `DesignNodeContext` (`renderer/design/nodes/design-node-context.ts`):**
  - Add optional `boardSaveGen?(appRoot: string): number;` and `componentSnapshotSkipped?(frameId: string, key: string): boolean;` to `DesignNodeContextValue`.
  - In `DesignCanvas`:
    - Call `const { saveGens, saveGenOf } = useBoardSaveGenerations(workspaceId, designLive);`.
    - Call `const componentSnapshots = useComponentSnapshots({ chatId, workspaceId, frames: savePageFrames, viewport, view: viewSize, live, boardSnapshot, saveGens, enabled: designLive, hidden, flushCanvas: flush });`.
    - Provide `boardSaveGen: saveGenOf` and `componentSnapshotSkipped: componentSnapshots.isSkipped` in `DesignNodeContext` (`useMemo` deps updated!).
- [ ] **5.3 Update `ComponentNodeView` & `componentNodeOverlay` (`renderer/design/nodes/component-node.tsx`):**
  - Widen `componentNodeOverlay` input with optional `hasSnapshot?: boolean`:
    - At line 134 (`if (!input.live)`): if `input.hasSnapshot === true`, return **`null`** (letting the crisp offscreen PNG render unobstructed); otherwise return `{ title: "Not live", detail: "Click to load this card (up to 6 live frames at once)." }`.
  - In `ComponentNodeView`:
    - Compute `boardRunKey = boardRunKeyFor(board)` (null unless `board.phase === "running" && board.origin`).
    - Compute `saveGen = ctx.boardSaveGen?.(appRoot) ?? 0`.
    - Compute `snapshotKey = boardRunKey ? componentSnapshotKey({ boardRunKey, saveGen, viewport, dark }) : null`.
    - Call `const snapshot = useFrameSnapshot(frame.id, snapshotKey ?? "");` and `const exactSnapshot = snapshotKey ? snapshot.snapshot : undefined;`.
    - Compute `stableVisualKey = boardRunKey ? `${boardRunKey}|${viewport.width}x${viewport.height}|${dark ? "dark" : "light"}` : null`.
    - Maintain a flicker-free save-refresh fallback ref/state `lastGood`: whenever `exactSnapshot` and `stableVisualKey` are both present, record `{ visualKey: stableVisualKey, dataUrl: exactSnapshot }`; clear `lastGood` whenever `stableVisualKey` changes (board stop/restart, viewport resize, dark toggle) OR when `snapshotKey` is marked skipped (`ctx.componentSnapshotSkipped?.(frame.id, snapshotKey)`).
    - `const displayedSnapshot = exactSnapshot ?? (lastGood && lastGood.visualKey === stableVisualKey && !(snapshotKey && ctx.componentSnapshotSkipped?.(frame.id, snapshotKey)) ? lastGood.dataUrl : undefined);`
    - Pass `hasSnapshot: displayedSnapshot !== undefined` into `componentNodeOverlay`.
    - Pass `version: snapshotKey ?? ""` into `useRetiringFrame` and into the 450 ms post-load `captureFrameSnapshot` call (guarding `if (snapshotKey)` so captures never write under `""`).
    - When `!overlay && !pageCard && !iframeSrc && displayedSnapshot`: render crisp `<img data-component-snapshot="true" src={displayedSnapshot} alt={frame.title} draggable={false} className="block h-full w-full object-cover object-top" />`.
    - When `iframeSrc && loadedSrc !== iframeSrc && !overlay && !pageCard`: show `displayedSnapshot` underneath (if available) instead of `FrameSkeleton`, so clicking a snapshot card to promote it into the 6-live set transitions smoothly without flashing a skeleton!
- [ ] **5.4 Write behavioral tests in `renderer/design/component-snapshots.test.tsx` & extend `renderer/design/nodes/component-node.test.tsx`:**
  - `component-snapshots.test.tsx`:
    - `selectOffLiveComponentTargets`: returns `[]` at zoom `0.24` (`< DESIGN_LIVE_MIN_ZOOM`), returns visible off-live cards sorted by area descending at zoom `0.25`, excludes `live` / `hidden` / off-screen / non-running-board / already-cached / skipped cards, caps at 24.
    - `useComponentSnapshots`: captures 2 off-live cards sequentially after debounce, populates `FrameSnapshotCache` under `componentSnapshotKey`, ignores stale `origin` mismatch, marks `"too-large"` as skipped without spin-retrying, bumps `saveGen` on `designCanvas:appSaved` and re-captures, and sends `cancelComponentSnapshots` on card promotion to `live`, zoom `< 0.25`, and unmount.
  - `component-node.test.tsx`:
    - `componentNodeOverlay({ designLive: true, live: false, board: board(), mountResult: null, hasSnapshot: true })` returns `null`; with `hasSnapshot: false` returns `"Not live"`.
    - `ComponentNodeView` off-live with cached snapshot under active `componentSnapshotKey` renders `<img data-component-snapshot="true">` and hides `"Not live"`.
    - `ComponentNodeView` off-live when board stops (`phase: "stopped"`) or restarts with new `since` drops the stale snapshot immediately and shows `"Not running"` / `"Not live"`.
    - `ComponentNodeView` during a `saveGen` bump keeps the previous snapshot while refreshing and falls back to `"Not live"` if `componentSnapshotSkipped` becomes `true`.
- [ ] **5.5 Register `main/services/design-canvas/components/component-snapshot-queue.test.ts` and `renderer/design/component-snapshots.test.tsx` in `package.json` (`test:design-mode`) and `scripts/ci-test-registry.json`.**
  - Run: `npm run test:design-mode` and `npm run test:ci-policy`.

---

### Task 6: Offline Electron E2E & Light/Dark/Berry visual verification (`S448`)

**Files:**
- Modify: `tests/fixtures/design-live-components/.aiden/canvas/setup.tsx`
- Modify: `tests/e2e/design-live-components.spec.ts`
- Modify: `scripts/ci-e2e-spec-map.json`

**Steps:**
- [ ] **6.1 Add responsive `@media` accent to `tests/fixtures/design-live-components/.aiden/canvas/setup.tsx`:**
  - Add a clean `<style>` block inside `CanvasSetup` setting a clearly distinguishable, axe-compliant top accent band (`height: 24px` or wrapper background tint) by viewport width:
    - `@media (max-width: 320px)` → warm tint `#fef3c7` (light) / `#451a03` (dark)
    - `@media (min-width: 321px)` → cool tint `#dbeafe` (light) / `#172554` (dark)
    - Keeping existing `data-setup-wrapper="v1"`, `data-color-scheme={colorScheme}`, and high text contrast on all buttons so every existing Scenario A–G assertion & axe audit passes cleanly.
- [ ] **6.2 Extend `tests/e2e/design-live-components.spec.ts` Scenario A:**
  - After all 8 Button cards are placed, board is running, and `Fit to screen` brings all 8 cards in view (6 live iframes + 2 off-live cards):
    - Wait for both off-live cards (`Large` and `ExtraSmall`, i.e., cards #7 and #8) to receive crisp offscreen snapshots: assert **6** live `iframe[data-app-frame-id]` cards AND **2** off-live cards with `0` iframes, `0` `"Not live"` overlays, and visible `img[data-component-snapshot="true"]` (`src` starting with `data:image/png;base64,`, `naturalWidth > 0`, `naturalHeight > 0`).
    - **Distinct `@media` viewport verification:** resize card #7 (`Large`) to a wide viewport (`480×200`) while scaling its canvas box down (`scale: 0.5` → `240×128`, smaller screen area than cards #1–#6's `260×168` so cards #7 and #8 both remain outside the 6-live cap after clearing selection & fitting!) and keep card #8 (`ExtraSmall`) at `260×140` (`≤ 320px` narrow breakpoint).
    - Decode both off-live cards' `img[data-component-snapshot="true"]` PNGs (via an offscreen `<canvas>` inside `page.evaluate`) and assert:
      1. Both PNGs are **non-blank** (multiple distinct colors, not uniform white/transparent) and **distinct** (`src7 !== src8`);
      2. Sampled top-left background pixel of card #7 (`480×200`) matches the **wide `@media (min-width: 321px)`** cool tint (`#dbeafe`, RGB ≈ `219, 234, 254`), while card #8 (`260×140`) matches the **narrow `@media (max-width: 320px)`** warm tint (`#fef3c7`, RGB ≈ `254, 243, 199`) — proving per-card independent viewport rendering!
    - **Save refresh verification (`saveGen` bump):** edit `src/components/Button.tsx` on disk (changing primary button background from `#2563eb` to `#16a34a`, which affects off-live card #7 `Large` whose variant is `"primary"`). Poll until card #7's `img[data-component-snapshot="true"]` `src` changes (`afterSrc !== beforeSrc`), decode the refreshed PNG, and verify green `#16a34a` pixels appear inside the snapshot!
    - **Theme screenshots & accessibility:** wait for toasts to clear, run `auditAccessibility` on the canvas, and capture Light / Dark / Berry screenshots (`1440-p6c-snapshots-{light,dark,berry}.png`).
    - **Click-to-promote parity:** click an off-live snapshot card (card #8 `ExtraSmall`) and assert it smoothly promotes into the 6-live set (`iframe[data-app-frame-id]` mounts with `[data-setup-wrapper="v1"]` and `[data-testid="fixture-button"]`).
    - Confirm zero repo cache writes (`.vite-cache`, `node_modules/.vite` remain absent).
- [ ] **6.3 Update `scripts/ci-e2e-spec-map.json`:**
  - Map `main/services/design-canvas/components/component-snapshot-queue.ts`, `renderer/design/component-snapshots.ts`, and `renderer/design/frame-snapshots.ts` to `design-live-components.spec.ts`.
- [ ] **6.4 Run offline E2E in Linux Cua Space:**
  - `CUA_SPACE=aiden-p6c-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts`
  - Visually inspect `1440-p6c-snapshots-{light,dark,berry}.png` from `test-results/cua-space-aiden-p6c-e2e/`.

---

### Task 7: Documentation, spec amendments (`S440–S448`), `.memory/design-mode.md`, and Verification Gate (`S448`)

**Files:**
- Modify: `docs/design-mode.md`
- Modify: `docs/plans/README.md`
- Modify: `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`
- Modify: `.memory/design-mode.md`

**Steps:**
- [ ] **7.1 Update `docs/design-mode.md`:**
  - Under **Component cards → Live cap and parity**, replace *"cards beyond the 6 live frames show **Not live** over their last live capture, and clicking one promotes it into the live set"* with accurate Phase 6c behavior: visible component cards beyond the 6 live frames automatically render crisp offscreen PNG snapshots at each card's own viewport size and light/dark appearance (at zoom ≥ 25%), refresh automatically when workspace files are saved, downscale oversized snapshots to stay within 512 KiB (falling back to **Not live** while capturing, when the board stops, or if an image cannot fit the cap), and promote smoothly into the live set when clicked.
  - Note under **Privacy** that offscreen snapshots stay in memory for the current run only, run under the same localhost-only sandbox and permission rules, and record no new usage-data events.
- [ ] **7.2 Update `docs/plans/README.md`:**
  - Update the Phase 6c row from Planned to Built (local, PR pending) and update Phase 6a's parenthetical from `(6b built locally; 6c planned)` to `(6b & 6c built locally)`.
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
- [ ] `CUA_SPACE=aiden-p6c-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts` — PASS (Scenarios A–G, 0 retries, 0 flakes; Light/Dark/Berry screenshots visually verified)
- [ ] Boundary check: `git diff --stat 8e684eb59 -- protocol/ 'main/services/aiden-remote*' renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/ main/services/analytics/` — 0 files changed.
- [ ] **Release hold:** Local commits only on `t3/design-mode-v2-p6c` — do NOT `git push`, open PRs, or trigger/rerun CI until the release hold is lifted.

---

## Risks & Mitigations

| # | Risk | Mitigation |
|---|---|---|
| 1 | **CDP `Emulation.setEmulatedMedia` hanging hidden windows on Linux/xvfb.** | Empirically diagnosed in Probe 5: calling CDP before `loadURL` hangs indefinitely, whereas attaching and calling `Emulation.setEmulatedMedia` **post-`loadURL`** finishes in 2–4 ms with zero hangs (C1–C7). Wrapped in `try/catch` with guaranteed `debugger.detach()` in `finally` before `window.destroy()`. |
| 2 | **Linux/X11 clamping hidden `BrowserWindow` bounds to screen size (`1279×1023`).** | Empirically diagnosed in Probe 5: calling `window.setContentSize(viewport.width, viewport.height)` post-`loadURL` bypasses X11's creation clamp and renders exact `1600×1200` and `4000×4000` viewports with accurate `@media` queries. |
| 3 | **Offscreen snapshot queue starving 2× file-frame PNG exports on the shared `designFrameZoomGate`.** | Each individual card capture enters `designFrameZoomGate.enter(1, signal)` and leaves immediately after `window.destroy()`. Never holds a long-lived window across captures; FIFO interleaving verified in Probe 5 (`["enter-1a", "enter-2", "enter-1b"]`) and unit-tested in Task 2.2. |
| 4 | **Memory growth from many high-resolution offscreen PNGs in main or renderer.** | Main queue retains zero PNG buffers after returning and bounds queued jobs to 24 (evicting oldest as `"superseded"`). Each PNG is capped at `512 KiB` via `encodeBoundedSnapshotPng` (up to 6 `NativeImage.resize` steps, or clean `"too-large"` skip → `"Not live"`). Renderer `FrameSnapshotCache` adds a `24 MiB` total byte-budget LRU cap alongside its 60-entry cap. |
| 5 | **Stale snapshots lingering after board stop/restart, file save, resize, or dark toggle.** | `componentSnapshotKey` incorporates `boardRunKey = "${board.origin}#${board.since}"`, `saveGen`, `viewport`, and `dark`. Stopping or restarting a board invalidates `boardRunKey` immediately, clearing stale snapshots; `designCanvas:appSaved` bumps `saveGen` independently of live-set membership so off-live cards always refresh; main's `syncBoardStatus` cancels queued/in-flight captures on stop/restart and re-verifies `runningBoardOrigin` before opening any window. |
| 6 | **Zoomed-out boards or rapid panning thrashing background captures.** | `selectOffLiveComponentTargets` enforces the exact `DESIGN_LIVE_MIN_ZOOM` (`0.25`) floor, `useComponentSnapshots` debounces `150 ms`, skips cached and previously failed/too-large keys until `snapshotKey` changes, and cancels in-flight captures via `cancelComponentSnapshots` on pan/zoom drop, unmount, workspace/page switch, or click-to-promote. |
| 7 | **Offscreen window escaping localhost sandbox or reading arbitrary renderer URLs.** | Main derives `origin` from kind-strict `runningBoardOrigin`, `cardPath` from saved `frame.componentFile`/`exportName`, and `viewport`/`colorScheme` from the saved canvas doc; hidden window runs through `appExportWindowOptions` + `guardAppExportContents` + `withAppExportRegistration` (CSP `sandbox`, loopback filter, all permissions/downloads/popups/Bluetooth denied). |

---

## Open Questions

None blocking — all technical unknowns were resolved empirically in Probe 5 and aligned with Phase 6a/6b's architecture (`S440–S448`). Minor builder-confirmable choices already defaulted in the plan (overridable before build):
1. **Flicker-free save refresh (`S447`):** During an in-flight `saveGen` refresh for the same `(boardRunKey, viewport, dark)`, keep displaying the previous `saveGen`'s PNG until the new PNG arrives (clearing immediately back to `"Not live"` if the refresh fails/`too-large` or if `boardRunKey`/`viewport`/`dark` changes). *Default: yes — avoids flashing `"Not live"` on every edit.*
2. **Explicit cancel IPC (`S444`):** Include lightweight `designCanvas:cancelComponentSnapshots(chatId, frameIds?)` alongside `whenSenderResets` and `syncBoardStatus` so clicking an off-live card to promote it to live, switching pages, or zooming out below 25% immediately destroys any in-flight hidden window instead of waiting ~600 ms. *Default: yes.*
