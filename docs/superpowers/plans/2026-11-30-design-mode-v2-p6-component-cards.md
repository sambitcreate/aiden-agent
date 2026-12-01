# Design mode v2 — Phase 6a: Component cards (`*.canvas.tsx`, Vite-family React apps) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-30).** First draft (`0e7ec3f63`). Planned Phase 6 as a single XL slice against local `t3/design-mode-v2-p7` (`036e4c0de`).
>
> **Revision 2 (2026-11-30), after Opus plan review round 1** (`review-p6-plan-r1.md`: 2 blockers, 10 majors, 15 minors, 6 nits) and orchestrator decisions (**S403–S413**):
> - **Split (M2, S403):** Split Phase 6 into **6a** (this plan in full: Vite-family React apps only, zero install, zero network, zero new `extraResources`, off-live cards show `"Not live"`), **6b** (outlined below: Next.js bundled runner + consented userData install + `next/*` shims + `tsconfig` `paths` + `DESIGN.md` `@*.canvas.tsx` refs & Styles **Show cards**), and **6c** (outlined below: offscreen snapshots redesigned per M3 as sequential per-card `renderAppFrame` captures).
> - **Pre-build Spike executed NOW (M1, S404):** Ran Probes 1 (Vite 8.3.5 + TanStack fixture + hostile config), 1b (Vite 5.4.19, 6.3.5, 7.0.6 in scratchpad), 1c (hoisted monorepo + `packages/ui` + single React), 2 (React 19 `_debugStack` → `Button` at `src/components/Button.tsx:3`), and 4 (`.aiden/canvas/setup.tsx` HMR + 403s on `.aiden/hooks.json`, `.aiden/canvas.json`, `.env`, symlink escape). Recorded empirical results and per-probe fallbacks below.
> - **B1 (S405):** Replaced `scanTsTokens` with a dedicated O(n) JSX-safe top-level-`export`-only scanner (`component-discovery-core.ts`), added explicit `problem: "unreadable"` state, and added all JSX/syntax test rows.
> - **B2 (S406):** Added post-merge `sanitizeBoardConfig` forcing `cacheDir` into `<userData>/design-board-cache/<hash>`, `host: "127.0.0.1"`, `port`/`strictPort`, `hmr` pinned to board server, `open: false`, `proxy: undefined`, `https: undefined`, `cors: false`, `base: "/"`, `preview` deleted, and `aiden-board-serve-guard` (`enforce: "pre"`) registered FIRST before every user plugin middleware.
> - **M4 (S407):** Pick `app-vite` strictly from 2a's detected framework (Vite-family + 3d mocks), resolve `vite` via Node resolution confined to `workspaceReal`, support empirically verified Vite majors 5–8 (`board-vite-unsupported` otherwise, no silent fallback), require React ≥ 18 (`board-react-unsupported`), and refuse missing `node_modules` with `not-installed`.
> - **M5 (S408):** Distinct `boardForOrigin` returning `{ workspaceId, appRoot, server: "board" }`, added `runningBoardOrigin` in `running-app-origin.ts`, kind-strict admission in `appFrameMount`/`app-export`/`app-inspect`, and `cardPath` on `DesignAppFrameMountResult` in `app-frame-events.ts`.
> - **M6 (S409):** Workspace-confined imports (`workspaceReal`, allowing `packages/ui` and both `<appRoot>/.aiden/canvas/` and `<workspaceRoot>/.aiden/canvas/`), with workspace-root `setup.*` fallback requiring identical `react` realpath from both roots (`board-setup-duplicate-react` otherwise).
> - **M7 (S410):** Complete undo/redo/`removedComponentCards` lifecycle mirroring app routes (`shownComponentCards`, `withRemovedComponentCards`, `undoneCards`/`redoneCards` validated separately in `saveOptions`, step-key pruning, `store.ts` merge, `evenIfRemoved` on explicit person placement).
> - **M8 (S411):** Board NEVER auto-starts on design-mode entry; persisted board consent in `main/services/design-canvas/app-server/app-records.ts`.
> - **M10 (S412):** Spawns `build/main/design-board-runner.mjs` (bundled via `scripts/build-electron.mjs`, unpacked via `asarUnpack`) with the toolchain's standalone `node` (never `ELECTRON_RUN_AS_NODE`), checking selected Vite's `engines.node` before showing the consent card (`node-too-old` / `node-missing`).
> - **Minors & nits (m1–m15, n1–n6, S413):** Created (not modified) `design-toolbar.test.tsx` (m1); registered `component-frame.test.ts` in `renderer-other` (m2); moved m3/m4/m10/m14 to 6b and M3/m12/n3 to 6c; added setup-folder save watch & documented workspace-root source limit (m5); renamed chip/menu to `"Components · :PORT"` / **"Component cards"** (m6); explicitly barred `design_app_started` & `design_app_frame_added` from board/component paths (m7); added `docs/linux.md` & live-only onboarding copy check (m8); fenced untrusted discovered text as data (m9); added `design-side-panel.tsx` to Task 7 (m11); documented props/router guidance in skill & docs (m13); port 0 + strict teardown + zero sleeps in `board-runner.test.ts` (m15) and injected clocks (n1); recorded `/__aiden/card` per-card departure from §6.7 (n2); phrased `canBeLive` as module-private (n4); corrected Space cleanup note (n5); specified `aria-disabled` focusable treatment on toolbar item (n6).
>
> **Revision 3 (2026-11-30), after Opus plan review round 2** (`review-p6-plan-r2.md`: 0 blockers, 2 majors `M-A`/`M-B`, 7 minors `m-A`..`m-G`, 5 nits `n-A`..`n-E`):
> - **M-A (S406, Task 3.1, P1-hostile R2):** Specified hook-level `configureServer: { order: "pre" }` + `stack.unshift` + returned post-hook re-hoist to `stack[0]` on `aiden-board-serve-guard`; added late `aiden-board-enforce` plugin (`enforce: "post"`, `config: { order: "post" }` mutating forced fields in place, deleting `https`/`proxy`/`preview`) + `configResolved` hard assertions + post-`listen()` `httpServer.address()` verification failing closed with `board-config-refused`; stated the guard threat model; re-ran hostile probe against `basic-ssl`-style, host/proxy-widening, `cacheDir`-moving, `order: "pre"`, and `stack.unshift` plugins and recorded results; softened P1-hostile fallback note.
> - **M-B (S406, S407, S409, Tasks 3.1/4.2):** Defined `servedFileGuard` allow-set and `server.fs.allow` verbatim (mirroring 3d `vite.config.js`): `served = [workspaceReal]`, `unruled = [cacheReal, ...nodeModulesDirs, ...nodeModulesReals, viteClientReal]`, `load(id)` hook, credential rule applied ONLY to workspace-relative paths *after* `.aiden/canvas/` exemption (so Linux `~/.config/Aiden Agent/design-board-cache/…` works), and S407 upward resolution stopping at `workspaceReal` while allowing symlinked `node_modules` inside the workspace (refusing hoisted-above-workspace with `not-installed` + `"Open the repo root as the workspace"`).
> - **m-A..m-G & n-A..n-E:** Eligibility requires detected framework **and** `vite.config.*` (or `mock: true`), explicitly refusing classic Remix, vinxi TanStack Start, and `remix-3` (m-A); fixed test file ref to `app-frame.test.ts` (m-B); added Node-only `resolveDesignNode` in `app-toolchain.ts` so pnpm workspaces never fail with `manager-missing` (m-C); exempted confined `.aiden/canvas/` from `appSaveExcluded`'s leading-dot rule while keeping `.aiden/canvas/.env` excluded (m-D); specified self-contained runner esbuild options without `packages: "external"` + bare-import check (m-E); added unpacked-runner + `node --check` checks to `scripts/verify-macos-package.mjs` and `scripts/verify-linux-package.mjs` (m-F); switched cache path to `<userData>/design-board-cache/<wsHash>/<appHash>` with `forgetWorkspace` cleanup + docs (m-G); noted Task 3.1 as durable probe reproduction (n-A); dropped unused `redoneCards` (n-B); narrowed 6a `DesignBoardConsentRecord.runtime` to `"app-vite"` with 6b comment (n-C); added missing React plugin handling + `optimizeDeps.entries` (n-D); trimmed `docs/plans/README.md` row (n-E).

**Goal (Phase 6a):** render React component variants from `*.canvas.tsx` files in Vite-family React apps as live, interactive cards on the design canvas beside an app's routes — with **zero installs, zero network calls, and zero writes to the user's repo**:
- **File convention (`*.canvas.tsx` & `.aiden/canvas/setup.tsx`).** Any `*.canvas.tsx` / `*.canvas.jsx` file inside a Vite-family React app root defines one component card per uppercase-initial named zero-argument export (`export function Primary() { ... }`), with optional static `export const meta = { width, height, title }`. An optional `.aiden/canvas/setup.{tsx,ts,jsx,js}` (in `<appRoot>` or `<workspaceRoot>`, when both resolve to the same React copy) wraps every card with global CSS, fonts, providers, and mocks.
- **JSX-safe static discovery (zero code execution).** Main discovers canvas files and uppercase named exports using a dedicated O(n), regex-free top-level-`export` scanner and a confined no-follow disk walker. Unreadable/unparseable files are surfaced with `problem: "unreadable"` rather than silently dropped.
- **Aiden-managed board Vite dev server (`DesignBoardServers`, `app-vite` only).** A separate loopback-only (`127.0.0.1:<port>`) Vite dev server per `(workspaceId, appRoot)` running the app's own installed Vite (majors 5–8) via Aiden's self-contained, `asarUnpack`-ed `build/main/design-board-runner.mjs` under the person's standalone `node` (`resolveDesignNode`, checking Vite's `engines.node`). Supervised via `backgroundJobs.startDesign` (`design` owner), gated by its own `kind: "board"` consent card persisted in `app-records.ts`, never auto-starting on design-mode entry, and enforcing safe Vite settings post-plugin-config so `cacheDir` lives in `<userData>/design-board-cache/<wsHash>/<appHash>` (zero repo writes, deleted on `forgetWorkspace`), host/HMR pin to `127.0.0.1`, `proxy`/`open`/`https`/`cors` are disabled, `configResolved` + post-`listen()` assert the resolved posture fail-closed (`board-config-refused`), and `aiden-board-serve-guard` runs at `stack[0]` and in `load(id)`.
- **Canvas frame kind `component` + full v2 live parity.** Document v3 (no migration) adds `kind: "component"` + full `removedComponentCards` undo/redo lifecycle. Each live card loads main-constructed `/__aiden/card?file=<enc>&export=<enc>` through kind-strict `runningBoardOrigin` + `AppFrameRegistry` + localhost-only `webRequest` + `app-bridge`, giving full parity with Inspect (X), Measure (⌥/⌥S), Element chips, Comments (C), Edit text, Tokens & Drift, Check consistency, Error cards + Fix with Aiden, Save feedback + HMR dots, Dark mode, Side Panel Properties & Code tab (`*.canvas.tsx`), and PNG/PDF Download. Cards outside the 6-live iframe cap show a calm `"Not live"` overlay over their last live capture (offscreen capture pool lands in 6c).
- **Person & agent entry points.** `Add ▸ Component cards…` (`ComponentCardPicker`), `"Components · :PORT"` chip & **"Component cards"** menu + logs drawer, extended `design_app` (`components`, `board_start|stop|restart|logs`), `canvas_place_frame kind: "component"`, `canvas_update_frame`, `canvas_read`, `design_inspect`, auto-placement on `*.canvas.{tsx,jsx}` write, and updated `aiden-design` skill & static prompt.

**Architecture (Phase 6a):**
- **Runner bundle (built by `scripts/build-electron.mjs` without `packages: "external"`, unpacked via `package.json` `asarUnpack`, verified by `verify-macos-package.mjs` & `verify-linux-package.mjs`, zero `extraResources`):**
  - `main/services/design-canvas/components/board-runner-core.ts` (new, pure + fs helpers): `stripConflictingPlugins`, `sanitizeBoardConfig`, `createBoardServeGuard` (mirroring 3d `servedFileGuard`, importing `isProtectedCredentialPath` directly from `main/services/model-file-policy.ts`), `boardServeGuardPlugin` (`configureServer: { order: "pre" }` + `stack[0]` re-hoist + `load`), `boardEnforcePlugin` (`enforce: "post"`, `config: { order: "post" }` in-place mutation + `configResolved` assertions), `boardCardPlugin`, `assertListeningLoopback`.
  - `main/services/design-canvas/components/board-runner.ts` (new, CLI entry bundled to `build/main/design-board-runner.mjs`): reads private `0700` temp JSON config (`--config <path>`), loads app's Vite via `pathToFileURL`, calls `loadConfigFromFile`, applies `sanitizeBoardConfig` + `boardServeGuardPlugin` + `boardEnforcePlugin`, ensures a React plugin and `optimizeDeps.entries`, starts Vite strictly on `127.0.0.1:<port>`, and verifies `httpServer.address()` post-`listen()`.
- **Shared pure code (`renderer/shared/`):**
  - `renderer/shared/design-canvas/component-frame.ts` (new): `COMPONENT_FRAME_LIMITS`, `COMPONENT_SIZE_PRESETS`, `isComponentCanvasFile`, `isComponentExportName`, `componentCardKey`, `isComponentCardKey`, `componentCardPath`, `componentFrameBox`.
  - `renderer/shared/design-canvas/schema.ts`: adds `"component"` to `DesignFrameKind`, `componentFile?`, `exportName?`, `removedComponentCards?`, `shownComponentCards`, `withRemovedComponentCards`.
  - `renderer/shared/design-canvas/app-frame-events.ts`: widens `DesignAppFrameMountResult` / `parseDesignAppFrameMountResult` with validated optional `cardPath`.
  - `renderer/shared/design-app.ts`: adds `DesignBoardStatus`, `DesignBoardSnapshot`, `DesignComponentFileEntry` (with optional `problem: "unreadable"`), `DesignComponentDiscovery`, `kind: "board"` consent card, `node-too-old` / `board-config-refused` / `board-vite-unsupported` / `board-react-unsupported` / `board-setup-duplicate-react` / `not-installed` problems, and `DESIGN_APP_CHANNELS` board channels.
  - `renderer/shared/design-canvas/element-chips.ts`: adds `componentFile`/`exportName` provenance + `kind: "components"` chip.
- **Main (`main/services/design-canvas/components/` & existing modules):**
  - `component-discovery-core.ts` (new, pure): O(n) JSX-safe top-level-`export` & static `meta` scanner.
  - `component-discovery.ts` (new): confined no-follow disk walker + `.aiden/canvas/setup.*` resolver (with single-React realpath check) + 5 s clock-injectable cache.
  - `board-fingerprint.ts` (new): confined launch surface hash for board consent (Vite/PostCSS/Tailwind/tsconfig/package.json/lockfile/RC/`aiden.mock.json`).
  - `board-runtime.ts` (new): Vite-family framework + `vite.config.*` eligibility (`isViteFamilyApp`), workspace-confined upward walk for `vite` + `react` (allowing symlinked `node_modules` inside workspace, refusing hoisted-above-workspace with `not-installed`), Vite major 5–8 check, React ≥ 18 check, `engines.node` check against standalone `resolveDesignNode`, and unpacked `resolveBoardRunnerPath`.
  - `board-server-main.ts` (new): `DesignBoardServers` (`backgroundJobs.startDesign`, `app-records.ts` persistence, `DesignAppConsent`, shared exposure poller, 60 s presence grace, `forgetWorkspace` userData cache cleanup, `isBoardOrigin`, `boardForOrigin → { workspaceId, appRoot, server: "board" }`).
  - `app-server/app-toolchain.ts`: adds Node-only `resolveDesignNode` (no package manager required).
  - `app-frames/running-app-origin.ts`: adds `runningBoardOrigin`.
  - `app-server/app-records.ts`: adds `boardConsentOf` / `approveBoardShown` / `boardPortOf` / `setBoardPort` (forgotten on `forgetWorkspace`).
  - `main/services/design-canvas/main.ts`, `main/index.ts`, `main/handlers/design-app.ts`, `main/handlers/design-canvas.ts`, `main/handlers/design-canvas-main.ts`, `app-frames/app-inspect.ts`, `app-frames/app-export.ts`, `app-frames/app-save-watch.ts`, `store.ts`, `canvas-tools.ts`, `app-server/app-tool.ts`, `written-pages.ts`, `skill.ts`, `llm-client.ts`.
- **Renderer (`renderer/design/`):**
  - `design-board-client.ts` (new): `useDesignBoardSnapshot` (cache-first + revision merge).
  - `nodes/component-node.tsx` (new): `ComponentNode` reusing `AppFrame` mount/bridge/error/inspect/dark/resize primitives + component size presets + `"Not live"` overlay when outside the 6-live set.
  - `component-card-picker.tsx` (new): `Add ▸ Component cards…` dialog.
  - `design-toolbar.tsx`, `design-app-consent.tsx`, `design-app-chip.tsx`, `design-side-panel.tsx`, `design-canvas.tsx`, `canvas-adapter-core.ts`, `live-set-core.ts`, `use-design-canvas.ts`, `nodes/registry.ts`, `consistency-check.ts`, `design-inspect.tsx`.

**Tech Stack:** Electron 43.8.4, React 19.2.7, Vite 5–8 (app's own installed Vite), `@xyflow/react` 12.11.6, Radix via `renderer/components/ui.tsx`, TypeScript, `tsx --test`, `@testing-library/react`, happy-dom, Playwright Electron in Cua Space (`CUA_SPACE=aiden-p6-e2e`) and macOS host for darwin paths.

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md) (§3 G7 & Non-goals, §6.7, §6.9, §6.10, §8 row 6, §9, S1–S15, S25–S32, S57–S78, S105–S112, S118–S286, S380–S387).

**Earlier plans:** [3a](2026-11-24-design-mode-v2-p3a-live-frames.md), [3b](2026-11-27-design-mode-v2-p3b-routes-skill.md), [3d](2026-11-27-design-mode-v2-p3d-mock-apps.md), [4a/4](2026-11-29-design-mode-v2-p4-see-and-point.md), [4b](2026-11-29-design-mode-v2-p4b-feedback.md), [5a](2026-11-29-design-mode-v2-p5-explore-consistency.md), [5b](2026-11-29-design-mode-v2-p5b-styles-frame.md), [5c](2026-11-29-design-mode-v2-p5c-directions-adopt.md), [7](2026-11-30-design-mode-v2-p7-launch.md).

**Stacking:**
- Branch: `t3/design-mode-v2-p6`, created locally from local `t3/design-mode-v2-p7` (`036e4c0de`).
- **Release hold:** Do NOT `git push`, open PRs, or trigger/rerun CI while the shared CI runners are running a release. Commit locally only.
- When `t3/design-mode-v2-p7` moves or lands on `origin/main`, merge it into `t3/design-mode-v2-p6` (never rebase); resolve conflicts in `package.json`, `scripts/ci-test-registry.json`, `scripts/ci-e2e-spec-map.json`, and `docs/plans/README.md` by union.

---

## Scope

**In (Phase 6a — this plan, built in full):**
- Pre-build Spike Probes 1, 1b (Vite 5/6/7), 1c (hoisted monorepo + `packages/ui`), 2 (React 19 `_debugStack`), and 4 (`.aiden/canvas/setup.tsx` HMR + 403s) — **completed before plan revision (see Spike Outcomes below)**.
- `*.canvas.{tsx,jsx}` + `.aiden/canvas/setup.{tsx,ts,jsx,js}` convention, O(n) JSX-safe top-level-`export` static scanner (`problem: "unreadable"` on unreadable/unparseable files), and confined no-follow disk walker with single-React check for workspace-root setup fallback.
- Bundled runner `build/main/design-board-runner.mjs` (`asarUnpack`, zero `extraResources`, zero network, zero npm install) with `stripConflictingPlugins`, post-merge `sanitizeBoardConfig`, and first-registered `aiden-board-serve-guard` (`enforce: "pre"`).
- `DesignBoardServers` (`app-vite` only for Vite-family React apps + 3d mocks, Vite majors 5–8, React ≥ 18, toolchain standalone `node` + `engines.node` check, `kind: "board"` consent persisted in `app-records.ts`, never auto-starts on design-mode entry, distinct `boardForOrigin` + `runningBoardOrigin`).
- Document v3 `kind: "component"` frame + full `removedComponentCards` undo/redo lifecycle + full v2 live parity (Inspect, Measure, Comments, Edit text, Tokens & Drift, Consistency check, Save watch including `.aiden/canvas/`, Error cards + Fix with Aiden, Dark mode, Side Panel Properties & Code tab, PNG/PDF Download, Edge resize + component size presets, canvas-only ⌘D). Cards outside the 6-live cap show `"Not live"` over their last live capture.
- `Add ▸ Component cards…` (`ComponentCardPicker`), `"Components · :PORT"` status chip & **"Component cards"** menu + logs drawer, `components` chip.
- Extended agent surface (`design_app` `components` / `board_start|stop|restart|logs`, `canvas_place_frame kind: "component"`, `canvas_update_frame`, `canvas_read`, `design_inspect`, auto-placement on `*.canvas.{tsx,jsx}` write, `AIDEN_DESIGN_SKILL`, `LIVE_DESIGN_MODE_PROMPT_SECTION`) with data-fenced untrusted names.
- Unit suites, offline Vite React E2E fixture, Playwright Electron E2E (`tests/e2e/design-live-components.spec.ts` scenarios A, B, E, F, G), live-only onboarding copy update, and docs (`docs/design-mode.md`, `docs/linux.md`, `README.md`, `PRODUCT.md`, `docs/plans/README.md`, spec Phase 6a amendments, `.memory/design-mode.md`).

**Deferred to Phase 6b (outlined at end of this plan):**
- Bundled `resources/design-board-runner/` (`extraResources` with dotfiles `.npmrc`, exact `vite 8.3.5` + `@vitejs/plugin-react 6.0.3` pins, lockfile, concurrent-safe atomic userData `npm ci` install), Next.js support (`framework === "next"`, React ≥ 18) with zero-network `next/*` shims and `tsconfig.json` `paths`, `bundled-vite` consent card variant, `DESIGN.md` `@*.canvas.tsx` refs + Styles frame **Show cards** / **Focus cards**, and E2E scenarios C & D.

**Deferred to Phase 6c (outlined at end of this plan):**
- Offscreen snapshots for component cards outside the 6-live iframe cap, redesigned per M3 as a sequential per-card queue rendering each card at its own viewport via the existing hardened `renderAppFrame` path (`app-export.ts`) into `FrameSnapshotCache`, gated by Probe 5 in the Linux Cua Space.

**Out of scope for Phase 6 (6a–6c):**
- Non-React frameworks (Vue, Svelte, Angular, Nuxt, plain Astro — §3 Non-goals).
- CRA, Gatsby, and classic Remix (refuse with `not-supported`, M9).
- React < 18 (refuse with `board-react-unsupported`, M9).
- Interactive prop knobs / Storybook CSF / MDX parsers.
- New analytics events (§6.10 defines none; S401, m7) or `DesignModeArt` redraw (S401).
- Remote protocol, iOS, Android, or `aiden serve` CLI changes (desktop-only).

---

## Gating and kill-switch behavior (`AIDEN_DESIGN_LIVE=0`)

Component cards ship under `designLiveEnabled()` (default on whenever `designModeEnabled()` is on; off when `AIDEN_DESIGN_LIVE=0` or `AIDEN_DESIGN_MODE=0`, S380/S390) and `hostPlatformCapabilities().backgroundJobs` (`darwin || linux`) for running the board server:
- **Default (unset):**
  - **Zero auto-start (S411):** Opening Aiden, restoring a design-mode chat, or turning design mode on **never** starts a board server on its own, even when prior board consent exists or the page already holds `component` frames. Stopped component frames display `"Not running"` with **Start board** (S77).
  - A board server starts **only** on an explicit gesture: Allow on the `kind: "board"` consent card, `Add ▸ Component cards…` (when placing a card), **Start board** on a stopped card or in the chip's **Component cards** menu, or Aiden's `design_app { action: "board_start" }` (which still goes through the consent card).
- **`AIDEN_DESIGN_LIVE=0` (kill switch):**
  - Stored `component` frames stay intact in the v3 document (never dropped on save) and display `"Live apps are off"` over their last snapshot.
  - `Add ▸ Component cards…`, the status chip's **Component cards** section, and `design_app` board actions are hidden/refused; all `designApp:board*`, `designApp:components`, and `designCanvas:placeComponents` IPCs answer `{ error: "unavailable" }`; `designCanvas:appFrameMount` answers `{ error: "live-off" }`; zero board servers spawn.

---

## Pre-build Spike Outcomes (Task 0, S404 — Completed 2026-11-30)

All Phase 6a spike probes were executed on macOS arm64 (`Node v22.23.4`, Playwright Chromium `chromium-1234`, isolated scratchpad — zero repo modifications, scratchpad cleaned after run; **n-A:** **Task 3.1's real-Vite suite in `board-runner.test.ts` is the durable, CI-run reproduction** of P1a, P1-hostile, P1c, and P4, and every guard/enforcement rule is written in full in S406 and S409 below):

| Probe | Target & Test | Result | Empirical Evidence | Stated Fallback (if future drift breaks it) |
|---|---|---|---|---|
| **P1a (Vite 8.3.5 + TanStack fixture + HMR)** | `tests/fixtures/design-live-routes` (Vite `8.3.5`, `@vitejs/plugin-react 6.0.3`, React `19.2.7`, `cacheDir: ".vite-cache"`), `loadConfigFromFile` + `sanitizeBoardConfig` + `/__aiden/card` + edit `Button.tsx` | **PASS** | Initial render `"Save changes"` → HMR update `"Save changes (HMR)"` in <1 s, `errors: []`, `base: "/"`, `host: "127.0.0.1"`, fixture `.vite-cache` untouched (`exists: false`), `userDataCacheUsed: true`. | If a framework plugin breaks under denylist stripping, switch `stripConflictingPlugins` to an allowlist (React, Tailwind, CSS, SVG, tsconfig-paths). |
| **P1-hostile (Top-level + plugin `config`/`configureServer` hooks + hidden Linux cache + `load` hook)** | Round 1: hostile top-level `vite.config.js` (`base: "/app/"`, `cacheDir`, `host: "0.0.0.0"`, `open`, `cors`, `proxy`, `hmr`, plain middleware serving `/.env`). Round 2 (M-A/M-B): hostile user plugins (`basic-ssl`-style `config` returning `server.https`, host/proxy-widening `config` returning `host: true`/`proxy`/`open`/`cors`, `cacheDir`-moving `config` returning `.repo-vite-cache` + `base: "/app/"`, `configureServer: { order: "pre" }` serving `/.env`, `server.middlewares.stack.unshift` serving `/.env`), symlinked external `node_modules`, Linux-style hidden `cacheDir` (`~/.config/Aiden Agent/design-board-cache/app-hash`), and `load(id)` import of `api_secret.json?raw` + `.env?raw`. | **PASS** | R1: `envStatus: 403`, `cardStatus: 200`, forced fields clean. R2: `aiden-board-enforce` (`enforce: "post"`, `config: { order: "post" }` in-place mutation) overrode all 3 hostile `config` plugins (`base: "/"`, `host: "127.0.0.1"`, `https: false`, `proxyKeys: []`, `open: false`, `cors: false`, `addr: 127.0.0.1:62811`, `repoCacheCreated: false`); `aiden-board-serve-guard` (`order: "pre"` unshift + post-hook re-hoist) held `stack[0]` (`guardIsStack0: true`) ahead of both `order: "pre"` and `stack.unshift` plugins (`envStatus: 403`, `apiSecretStatus: 403`, `canvasEnvStatus: 403`, `hooksStatus: 403`); hidden `.config/Aiden Agent` pre-bundled dep `react.js` returned `200`, `setupStatus: 200`, `viteClientStatus: 200`, `viteEnvStatus: 200`, `cardModStatus: 200`; `load(id)` refused `api_secret.json?raw` (`"Aiden board server refuses to load this file."`); a late `order: "post"` tamper plugin after our enforce hook failed closed in `configResolved` (`"board-config-refused: host"`) without listening. | Tested against top-level overrides, `config`-hook mutations (`https`, `host`, `proxy`, `cacheDir`, `base`), `order: "pre"` middleware, and `stack.unshift`. If a future plugin mutates config past `aiden-board-enforce` or binds a non-loopback address/TLS, `configResolved` and post-`listen()` `httpServer.address()` fail closed with `board-config-refused` instead of serving. |
| **P1b (Older Vite 5, 6, 7)** | Scratchpad installs of `vite@5.4.19` + `@vitejs/plugin-react@4.4.1`, `vite@6.3.5` + `@vitejs/plugin-react@4.4.1`, `vite@7.0.6` + `@vitejs/plugin-react@4.6.0` with React `19.2.7` + hostile config + real Chromium render & HMR | **PASS (5, 6, 7)** | **Vite 5.4.19** (`engines.node: "^18.0.0 \|\| >=20.0.0"`): `"Ready"` → HMR `"Ready!"`, `envStatus: 403`, `repoCacheUntouched: true`, `errors: []`. **Vite 6.3.5** (`"^18.0.0 \|\| ^20.0.0 \|\| >=22.0.0"`): identical PASS. **Vite 7.0.6** (`"^20.19.0 \|\| >=22.12.0"`): identical PASS. **Vite 8.3.5** (`"^20.19.0 \|\| >=22.12.0"`): PASS. | Supported majors locked strictly to **5–8** (`board-vite-unsupported` for anything else; never silent fallback). |
| **P1c (Hoisted monorepo + `packages/ui`)** | Workspace with `apps/web` + `packages/ui` (`@acme/ui`) + hoisted root `node_modules` + workspace-root `.aiden/canvas/setup.tsx` + `useState` hook click inside `@acme/ui`'s `<Badge>` | **PASS** | `reactSingleCopy: true`, `setupAttr1: "v1"`, click incremented `<Badge>` state `"Pro:0"` → `"Pro:1"` (hooks intact across workspace-root setup + `apps/web` + `packages/ui`), `errors: []`. | Refuse workspace-root setup fallback with `board-setup-duplicate-react` whenever `react` realpaths diverge between `appReal` and `workspaceReal`. |
| **P2 (React 19 `_debugStack` source mapping)** | Evaluated real `REACT_SOURCE_WALK_SOURCE` inside Chromium on `<button>` inside `<Button />` rendered via `/__aiden/card` | **PASS** | Returned `{ component: "Button", owners: ["Primary", "Mount"], path: "src/components/Button.tsx", line: 3 }` — exact component file and line, not the virtual wrapper! | Fall back to component name + owner chain only (§9) if a future React build drops `_debugStack`. |
| **P4 (`.aiden/canvas/setup.tsx` HMR & serve-guard 403s)** | Edited `.aiden/canvas/setup.tsx` (`"v1"` → `"v2"`) + fetched `/.aiden/hooks.json`, `/.aiden/canvas.json`, `/.env`, symlink `src/escape.txt → /etc/hosts` | **PASS** | Setup hot-reloaded `"v1"` → `"v2"` in <1 s; `hooksStatus: 403`, `canvasJsonStatus: 403`, `envStatus: 403`, `escapeStatus: 403`. | Hard blocker if broken — guard must never degrade open. |

*(Probes 3 and 5 belong to 6b and 6c respectively; see their outlines below.)*

---

## What exists today (checked against `036e4c0de`)

Named symbols win over line numbers.

| Area | Fact | Evidence |
|---|---|---|
| Feature flags | `DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE"`, `designLiveEnabled()` on by default with design mode | `main/services/studio/feature-flags.ts:27-33` |
| Schema v3 & route removals | `DesignFrameKind` (12 kinds); `removedAppRoutes?: string[]`, `appRouteKey`, `isAppRouteKey`, `shownAppRoutes`, `withRemovedAppRoutes` | `renderer/shared/design-canvas/schema.ts:29-41,548-586` |
| Store save merge | `DesignCanvasStore.save` takes `undoneRoutes` and calls `withRemovedAppRoutes(current, { ...merged.doc, revision }, true, new Set(options.undoneRoutes ?? []))` | `main/services/design-canvas/store.ts:143-195` |
| App frame rules & mount reply | `APP_FRAME_SANDBOX`, `APP_FRAME_ALLOW`, `appFrameBox`, `fitAppScale`, `appEdgeResize`, `appFrameName`, `isAppSourcePath`; `DesignAppFrameMountResult` & `parseDesignAppFrameMountResult` | `renderer/shared/design-canvas/app-frame.ts:12-279`; `app-frame-events.ts:29-30,89-104` |
| Running origin lookup | `runningAppOrigin(live, workspaceId, appRoot)` checks `snapshot.apps` + `appForOrigin(origin)` | `main/services/design-canvas/app-frames/running-app-origin.ts:20-29` |
| App detection & toolchain | `DetectedApp` has `framework?: FrameworkId`, `usesReact: boolean`, `mock?: true`, `installed: boolean`, `packageManager`; `resolveDesignToolchain` resolves standalone Node ≥ 22 (`DESIGN_NODE_MIN_MAJOR`) | `main/services/design-canvas/app-server/app-server-core.ts:44-108`; `app-toolchain.ts:37-88` |
| Consent & records | `DesignAppConsent` (`launch \| attach \| scaffold` cards, `request`/`answer`/`forgetDecline`/`closeAll`); `DesignAppRecords` (`consents`, `installs`, `ports`, `attaches` in one `0600` userData JSON) | `main/services/design-canvas/app-server/app-consent.ts:24-152`; `app-records.ts:15-120` |
| Electron build & `asarUnpack` | `scripts/build-electron.mjs` builds standalone workers (`build/main/design-md-lint-worker.js`, etc.); `package.json:414` has `build.asarUnpack` | `scripts/build-electron.mjs:37-74`; `package.json:414-423` |
| Credential policy | `isProtectedCredentialPath` in `main/services/model-file-policy.ts` (bundled directly into `board-runner.ts` by esbuild!) | `main/services/model-file-policy.ts` |
| Network, admission & bridge | `AppFrameRegistry`, `installAppNetwork`, `installAppBridge`, `decideFrameNavigation`, `app-sw-origins.ts` | `main/services/design-canvas/app-frames/app-frame-registry.ts`, `app-network-main.ts`, `app-bridge-main.ts` |
| Save watch, inspect & export | `DesignAppSaveWatcher` (`confinedFolder`, `linuxPinFolder`); `runDesignInspect` (`app-inspect.ts:249`); `renderAppFrame` (`app-export.ts:28`) | `main/services/design-canvas/app-frames/` |
| Preload & IPC | `INVOKE_PREFIXES` allows `"designCanvas:"` and `"designApp:"`; `NOTIFICATION_CHANNEL_VALUES` lists exact broadcasts (`ipc-contract.test.ts` enforces it) | `renderer/preload-channels.ts:19-20,137-162` |
| Renderer canvas & side panel | `designNodeTypes` (`nodes/registry.ts`), private `canBeLive` (`live-set-core.ts:18`), `useDesignCanvas` (`undoneRoutes`/`redoneRoutes`), `DesignToolbar` (no `design-toolbar.test.tsx` yet), `DesignAppChip`, `DesignAppConsentCard`, `DesignSidePanel` (`kindIcon`, Properties, Code tab) | `renderer/design/` |
| Onboarding | `onboarding-feature-gallery.tsx:127-134` (`designMode` live copy) vs `onboarding-provider.ts` (`designLive: false` non-live copy); tested in `onboarding-bots-step.test.tsx` | `renderer/components/onboarding-feature-gallery.tsx:127-134`; `renderer/lib/onboarding-provider.ts`; `renderer/components/onboarding-bots-step.test.tsx` |

---

## Decisions (S390–S413)

Numbers S380–S387 belong to Phase 7; S388–S389 are left spare. S390–S402 were drafted in Rev 1; **S403–S413** amend and finalize them for Phase 6a (with 6b and 6c outlined separately).

| # | Decision | Spec ref |
|---|---|---|
| **S390** | **Gating (`designLiveEnabled()`).** Component cards ship under `designLiveEnabled()` (default on unless `AIDEN_DESIGN_LIVE=0` or `AIDEN_DESIGN_MODE=0`, matching Phase 7 S380), desktop-only (`darwin \|\| linux` for the board server). Under `AIDEN_DESIGN_LIVE=0`, stored `component` frames stay in v3 documents and show `"Live apps are off"`, and all board/component IPCs and tools answer `unavailable`. *(Auto-start portion amended by S411.)* | §8, S380 |
| **S391** | **`*.canvas.{tsx,jsx}` & `.aiden/canvas/setup.{tsx,ts,jsx,js}` convention.** Canvas files live anywhere inside a Vite-family React app root (skipping `node_modules`, hidden folders, build outputs `dist`/`build`/`out`/`coverage`/`storybook-static`, symlinks, and credentials). Each uppercase-initial named export (`^[A-Z][A-Za-z0-9_$]{0,63}$`) is one zero-argument component card (`<Export />`), with optional static `export const meta = { width?, height?, title? }` (plain literals clamped `120–4000` × `80–4000`, default `400 × 240`). Optional setup wrapper resolves `<appRoot>/.aiden/canvas/setup.{tsx,ts,jsx,js}` then `<workspaceRoot>/.aiden/canvas/setup.{tsx,ts,jsx,js}` (confined, regular file ≤ 512 KiB, no symlinks; default or `CanvasSetup`/`Setup` export wrapping `{ children, colorScheme }`). | §6.7 |
| **S392** | **Confined static discovery & React-only gate.** Confined no-follow disk walk + `O_NOFOLLOW` single-handle reads (`confinedRoot` / `readRouteFile` pattern, S78). Caps: depth 10, 2,000 folder entries, 100 canvas files, 256 KiB per file, 40 exports per file, 500 total cards per app root (`truncated: true`). Cached 5 s per `(workspaceReal, appRoot)` with injectable clock (n1), invalidated on saves. Non-React apps (`usesReact === false`) refuse with `not-react` (`"Component cards require a React app."`). *(Scanner mechanics replaced by S405.)* | §3, §6.7, S22, S78 |
| **S393** | **Separate loopback-only `DesignBoardServers`.** One Aiden-managed Vite board dev server per `(workspaceId, appRoot)` bound strictly to `127.0.0.1:<free-port>` (`--strictPort`), supervised via `backgroundJobs.startDesign` (`design` owner, S7/S25: shared 8-job cap, `setsid` descendant kill, crash-reaping marker, shared `ps`/`lsof` exposure poller S29, 60 s presence-grace stop S30, teardown on workspace remove / folder or permission change / quit). Never edits any repo file. Never listed in Browser panel's Local servers (S53). Composes `isAppOrigin` and network-side `appForOrigin` so S57–S76 network/permission/focus/bridge/SW guarantees enforce automatically. *(Origin separation refined by S408; Node resolution by S412.)* | §6.7, S1–S15, S25–S30, S57–S76 |
| **S394** | **Dedicated `kind: "board"` launch consent card & fingerprint.** Keyed by `boardConsentKey(workspaceId, appRoot) = "${workspaceId}\0${appRoot}\0board"` on `DesignAppConsent`. `board-fingerprint.ts` hashes `package.json`, `vite.config.*`, `postcss.config.*`, `tailwind.config.*`, `tsconfig.json`/`jsconfig.json`, lockfile, RC/workspace files (`.npmrc`, `.yarnrc*`, `pnpm-workspace.yaml`, `bunfig.toml`), and `aiden.mock.json` (for 3d mocks). Editing `*.canvas.tsx` or `.aiden/canvas/setup.tsx` does NOT re-prompt (they execute in the sandboxed iframe, not Node). Refuses `none`/read-only workspaces (`no-access`), symlinked/unreadable configs (`launch-file-unreadable`), and remote/windowless owners (`desktop-only`/`consent-unavailable`). *(Persistence defined in S411.)* | S2, S26, S102 |
| **S395** | **6a runner packaging (`build/main/design-board-runner.mjs`, `asarUnpack`, self-contained, verified on macOS & Linux; m-E, m-F).** In 6a, `main/services/design-canvas/components/board-runner.ts` is bundled by `scripts/build-electron.mjs` into `build/main/design-board-runner.mjs` with `bundle: true, platform: "node", format: "esm"` and **NO `packages: "external"`** (importing `isProtectedCredentialPath` directly from `model-file-policy.ts`; zero bare imports outside `node:*`, zero `extraResources`, zero network), unpacked via `package.json` `build.asarUnpack` so standalone `node` can execute it in packaged builds, and verified in both `scripts/verify-macos-package.mjs` and `scripts/verify-linux-package.mjs` (ASAR-unpacked regular non-empty file, `node --check`, zero non-`node:` bare imports). *(Bundled Next.js runner, lockfile, `.npmrc`, userData install, and `next/*` shims move to Phase 6b per S403.)* | §6.7, S403, m-E, m-F |
| **S396** | **Canvas schema (`kind: "component"`, v3 no migration) & live frame parity.** Adds `"component"` to `DesignFrameKind` with `appRoot`, `componentFile` (`isComponentCanvasFile`), `exportName` (`isComponentExportName`), `viewport` (default `400 × 240`, min `120 × 80`, max `4000 × 4000`), `scale` (default `1`, `0.05–2`), `colorScheme`, `label`, `guide`, `measures`. Reuses `appFrameBox(viewport, scale)` (S62) and module-private `canBeLive` (6-live cap). Cards outside the 6-live cap display `"Not live"` over their last live capture in 6a (offscreen capture moves to 6c). Full live parity: Inspect (X), Measure (⌥/⌥S), Element chips (`componentFile` + `exportName`), Element comments (C + `data-aiden-comment`), Edit text, Tokens & Off scale & Check consistency (5a), Save feedback & updated dots, Error cards + Fix with Aiden, Dark mode, Breakpoints, Side Panel Properties & Code tab (`designCanvas:source` returns confined `*.canvas.{tsx,jsx}` ≤ 512 KiB), PNG/PDF Download (`renderAppFrame`), Edge resize + component size presets (`Compact 280×160`, `Card 400×240`, `Wide 640×320`, `Mobile 390×600`, `Custom…`). ⌘D duplicates the canvas frame only; `Explore 3 directions`, `Adopt`, and `Move page file to Trash` remain `app`-only. | §6.7, S62, S89, S118–S286 |
| **S397** | *(`DESIGN.md` `@*.canvas.tsx` refs & Styles frame links — moved to Phase 6b per S403.)* | §6.9, S403 |
| **S398** | **Person's UI: `Add ▸ Component cards…`, `ComponentCardPicker`, status chip & `components` chip.** Adds `Add ▸ Component cards…` to `DesignToolbar` (hidden when `AIDEN_DESIGN_LIVE=0`, focusable `aria-disabled` with reason sublabel when no Vite-family React app exists, n6). Opens borderless `Dialog` `ComponentCardPicker` (`rankMatches`/`MatchText`, `revealInList`, `useDebouncedAnnouncement`, arrow keys + Return, multi-app selector, per-file **Add all N cards** grouped in one labelled group OR single export pick, `.aiden/canvas/setup.*` indicator, unreadable-file rows with reason, Refresh, empty state with **Ask Aiden to create cards** adding a `components` chip without sending). Zero brain icons, semantic tokens only, no decorative borders. *(Chip & menu naming finalized in S413.)* | §6.7, GUI.md, design-guide.md |
| **S399** | **Agent surface (extended tools, auto-placement, skill & prompt).** Zero new top-level tools. Extends `design_app` with `components` (read-only discovery + board status), `board_start`, `board_stop`, `board_restart`, `board_logs` (sharing `DESIGN_APP_STARTS_PER_TURN = 4`, cardless in `REVIEWED_CARDLESS_TOOLS` because `board_start` uses the `kind: "board"` card). Extends `canvas_place_frame` with `kind: "component"` (`appRoot?`, `componentFile`, `exportName?`; omitting `exportName` places all discovered exports grouped, up to 24/call), `canvas_update_frame`, `canvas_read`, and `design_inspect` (via `runningBoardOrigin`). Auto-places newly exported cards on `write_file`/`edit_file` of `*.canvas.{tsx,jsx}` (respecting `removedComponentCards`, up to 12/turn). Updates `AIDEN_DESIGN_SKILL` (including props-required error-boundary note and router-in-`setup.tsx` guidance, m13) and static `LIVE_DESIGN_MODE_PROMPT_SECTION`. | §6.5, §6.7, S82–S86 |
| **S400** | *(Offscreen snapshots — redesigned per M3 and moved to Phase 6c per S403.)* | §9, S403 |
| **S401** | **Analytics, onboarding & desktop-only boundary.** Zero new analytics events (§6.10 defines none; see S413 for zero metric drift). Onboarding adds `"and component cards"` strictly to the live `designMode` tile copy (leaving the `designLive: false` non-live copy and `DesignModeArt` unchanged, verified in `onboarding-bots-step.test.tsx`, m8). Desktop-only: zero edits to `protocol/`, `main/services/aiden-remote*`, `visible-chat-projection.ts`, `ios/`, `android/`, or `packages/cli/src`. | §6.10, §6.11, AGENTS.md, S383 |
| **S402** | *(Superseded by S404: 6a probes 1, 1b, 1c, 2, 4 executed empirically prior to plan revision.)* | §6.7 |
| **S403** | **Three-slice split (6a / 6b / 6c; M2).** **6a** (this plan in full): Vite-family React apps only, zero install, zero network, zero `extraResources`, off-live cards show `"Not live"`. **6b** (outlined below): Next.js bundled runner (`resources/design-board-runner/` + userData `npm ci`) + `next/*` shims + `tsconfig` `paths` + `DESIGN.md` `@*.canvas.tsx` refs & Styles links. **6c** (outlined below): sequential per-card offscreen snapshots via `renderAppFrame`. | §8, M2 |
| **S404** | **Completed 6a spike results & probe fallbacks (M1).** Probes 1a, 1-hostile, 1b (Vite 5.4.19/6.3.5/7.0.6), 1c (hoisted monorepo + `packages/ui`), 2 (React 19 `_debugStack` → `Button` at `src/components/Button.tsx:3`), and 4 (`.aiden/canvas/setup.tsx` HMR + 403s) all passed before Task 1 (see table above). Stated fallbacks recorded per probe. | §6.7, M1 |
| **S405** | **JSX-safe top-level-`export` scanner & `unreadable` state (B1).** Dedicated O(n), regex-free scanner in `component-discovery-core.ts` scanning only brace-depth-0 `export` statements while safely skipping comments, strings, templates, regex literals, and JSX text (`Don't`, `"Hi`, backticks, `http://`). Skips `export default`, `export async function`, `export class`, `export type/interface/enum`, `export * from`; includes `export function`, `export const/let/var`, `export { A, B as C }`, `export { A as B } from "./x"`. Files failing read, size cap, or scan return `{ file, title, cards: [], problem: "unreadable" }` (never silently dropped). | B1 |
| **S406** | **Post-merge & post-plugin config enforcement, guard precedence, cache lifecycle, React plugin & `optimizeDeps.entries` (B2, M-A, m-G, n-D).** (1) **Pre-create & post-plugin enforcement:** `sanitizeBoardConfig` strips conflicting router/SSR plugins and sets initial safe fields; then a late `aiden-board-enforce` plugin (`enforce: "post"`, `config: { order: "post", handler(c) { ... } }`) **mutates forced fields in place** (deleting `c.server.https`, `c.server.proxy`, `c.preview`, because returning `undefined` doesn't clear keys under `mergeConfig`): `base = "/"`, `cacheDir = <userData>/design-board-cache/<wsHash>/<appHash>` (where `wsHash = sha256(workspaceReal).slice(0, 16)`, `appHash = sha256(appReal).slice(0, 16)`, deleted per workspace on `forgetWorkspace`, m-G), `clearScreen = false`, `server.host = "127.0.0.1"`, `server.port = port`, `server.strictPort = true`, `server.open = false`, `server.cors = false`, `server.hmr = { host: "127.0.0.1", port, protocol: "ws" }`, `server.fs = { strict: true, allow: fsAllow, deny: [...defaultDeny, ...aidenDeny] }`. (2) **Fail-closed verification:** `aiden-board-enforce`'s `configResolved(cfg)` asserts `base === "/"`, `path.resolve(cacheDir) === path.resolve(expectedCacheDir)`, `server.host === "127.0.0.1"`, `!server.https`, zero `server.proxy` keys, `server.open === false`, `server.cors === false`, and pinned `server.hmr` — throwing `board-config-refused` before listening if any check fails; after `server.listen()`, `assertListeningLoopback` verifies `httpServer.address()` is plain HTTP `127.0.0.1:<port>`, closing and failing with `board-config-refused` if not. (3) **Guard precedence & threat model:** `aiden-board-serve-guard` (`enforce: "pre"`, `plugins[0]`) uses `configureServer: { order: "pre", handler }` installing its guard at `stack[0]` (`server.middlewares.stack.unshift(...)`) AND returns a post-hook that re-hoists the guard to `stack[0]` if any user plugin called `stack.unshift(...)`. Threat model: the guard is the boundary against **card code** (sandboxed iframe requests and module imports like `?raw`/`?url`); the person's own consented `vite.config.*` executes in Node with their privileges anyway, so precedence over user middleware is defense-in-depth and the post-resolve/post-listen checks ensure Aiden's stated posture holds rather than defending against a hostile person. (4) **React plugin & `optimizeDeps` (n-D):** if the loaded config contains no React plugin (`vite:react-babel` / `vite:react-swc` / `vite:react-oxc`), auto-attach the app's own resolved `@vitejs/plugin-react` (or `@vitejs/plugin-react-swc`) when present, else fail closed with `board-config-refused`; set `optimizeDeps.entries` to the discovered `*.canvas.{tsx,jsx}` files + resolved setup file to prevent 6-iframe reload cascades on first mount. | B2, M-A, m-G, n-D |
| **S407** | **Vite-family + `vite.config.*` eligibility, workspace-confined resolution, supported majors 5–8 & React ≥ 18 (M4, M-B, m-A).** Eligibility requires `usesReact === true` AND either 3d `mock: true` OR (`framework ∈ { "vite", "tanstack-router", "react-router", "remix", "tanstack-start" }` **and** a `vite.config.{ts,mts,cts,js,mjs,cjs}` exists in `appRoot`) — NEVER "`node_modules/vite` exists". Explicitly refuses Next.js, CRA, Gatsby, classic Remix (no `vite.config.*`), vinxi TanStack Start (no `vite.config.*`), and `remix-3` with `not-supported`. Resolves `vite` and `react` by walking upward from `appReal` and **stopping at `workspaceReal`** (never walking into parent dirs above `workspaceReal`); a `node_modules` entry *inside* the workspace MAY be a symlink (supporting pnpm and symlinked E2E fixtures). When a hoisted `node_modules` lies only above `workspaceReal` (or is absent), refuses with `not-installed` (including `"Open the repo root as the workspace"` hint when detected above the workspace). Accepts only empirically proved Vite majors **5–8** (`board-vite-unsupported` otherwise; zero silent fallback) and React **≥ 18** (`board-react-unsupported` otherwise). | M4, M-B, m-A |
| **S408** | **Distinct board origin identity & kind-strict admission (M5).** `boardForOrigin(origin)` returns `{ workspaceId, appRoot, server: "board" }`. Adds `runningBoardOrigin(live, workspaceId, appRoot)` in `running-app-origin.ts`. `designCanvas:appFrameMount`, `app-export.ts`, and `app-inspect.ts` enforce kind-strict matching (`app` → `runningAppOrigin`; `component` → `runningBoardOrigin`). `DesignAppFrameMountResult` / `parseDesignAppFrameMountResult` (`app-frame-events.ts`) carry optional validated `cardPath` (`/^\/__aiden\/card\?/`). `isAppOrigin` and network-side `appForOrigin` compose both servers so stopped board origins stay restricted for the session (S29) and `app-sw-origins.ts` clears board SWs on exit. | M5 |
| **S409** | **Exact guard allow-set (`servedFileGuard` mirror), `load` hook, Linux hidden userData & single-React workspace setup check (M6, M-B).** `createBoardServeGuard` mirrors 3d's `servedFileGuard` (`resources/design-app-template/vite.config.js:301–366, 381–419`) verbatim: (1) **`served`:** `[workspaceReal]` (covering `appReal` and workspace packages like `packages/ui`). (2) **`unruled`:** `[cacheReal, ...nodeModulesDirs, ...nodeModulesReals, viteClientReal]` where `cacheReal` is the userData board cache realpath, `nodeModulesDirs` are every lexical `node_modules` directory found on the upward walk from `appReal` to `workspaceReal`, `nodeModulesReals` are their `realpath`s (supporting symlinked E2E `node_modules` and pnpm stores), and `viteClientReal` is `path.join(vitePkgReal, "dist", "client")`. (3) **Evaluation order for every candidate file (checked on both `path.resolve(file)` and `fs.realpathSync(file)`):** if `real` is outside `[...served, ...unruled]` → **refuse**; if `file` is inside `unruled` → **allow without credential rule** (so Linux userData `~/.config/Aiden Agent/design-board-cache/…`, symlinked `node_modules`, and Vite's client are never tripped by `isProtectedCredentialPath`'s hidden-folder check); if `file` is inside `<appRoot>/.aiden/canvas/` or `<workspaceRoot>/.aiden/canvas/` → exempt the leading `.aiden/canvas` prefix and apply `isProtectedCredentialPath(subRelative, kind)` to the remainder (so `.aiden/canvas/setup.tsx` passes while `.aiden/canvas/.env` is refused 403); otherwise apply `isProtectedCredentialPath(path.relative(workspaceReal, file), kind)` strictly to workspace-relative paths. (4) **Middleware & `load` hook:** middleware parses `requestedFiles(req.url, appReal)` (`/@fs/` absolute paths, root-relative & `public/` paths; letting virtual `/@vite/`, `/@id/`, `/__aiden/` pass) returning 400 on malformed/NUL paths and 403 on refused files; `load(id)` skips `\0`-prefixed virtual IDs and throws on any absolute path where `refused(id.split("?")[0])` is true (blocking `import "/@fs/<ws>/.env?raw"` and non-`.env` credentials like `api_secret.json?raw`). (5) **`server.fs`:** `strict: true`, `allow: [workspaceReal, cacheReal, viteClientReal, ...nodeModulesReals]`, preserving Vite's default `fs.deny`. (6) **Workspace-root setup fallback:** `<workspaceRoot>/.aiden/canvas/setup.*` for a nested `appRoot` is accepted ONLY when `react` resolves to the identical `realpath` from both `appReal` and `workspaceReal`; otherwise refuses with `board-setup-duplicate-react`. | M6, M-B |
| **S410** | **Complete undo/redo/`removedComponentCards` lifecycle (M7, n-B).** Full mirror of `removedAppRoutes` minus unused `redoneCards` (only 5c's page ledger reads `redoneRoutes`; store merge needs `undone` alone): `shownComponentCards(doc)` and `withRemovedComponentCards(before, after, byPerson, undone)` in `schema.ts`; `undoneCards` save option validated by `isComponentCardKey` in `design-canvas.ts:saveOptions`; step-key pruning in `use-design-canvas.ts` (redo clears keys from `undoneCards` so redo removal still records into `removedComponentCards`); store merge in `store.ts`; and `evenIfRemoved` on explicit person placement (`designCanvas:placeComponents`) clearing the card from `removedComponentCards`. | M7, n-B |
| **S411** | **Never auto-start board on entry & persist consent in `app-records.ts` (M8).** Board never starts on design-mode entry. Starts only on explicit action (Allow on board card, `Add ▸ Component cards…` placement, **Start board** on a frame or chip menu, or Aiden's `design_app board_start` through consent). Persists board approvals and sticky ports in `main/services/design-canvas/app-server/app-records.ts` (`boards` / `boardPorts` per workspace, `0600` atomic JSON, cleared on `forgetWorkspace`). | M8 |
| **S412** | **Node-only toolchain resolution (`resolveDesignNode`) & Vite `engines.node` pre-card check (M10, m-C).** Spawns `build/main/design-board-runner.mjs` with the person's standalone `node` resolved via a new Node-only `resolveDesignNode(runtime, deps)` helper in `app-toolchain.ts` using `defaultAppToolchainDeps().node` (`DESIGN_NODE_MIN_MAJOR = 22`) — **never** requiring a package manager (so a pnpm workspace with installed `node_modules` never fails with `manager-missing`/`manager-conflict`) and never using `process.execPath` / `ELECTRON_RUN_AS_NODE`. Runs through `backgroundJobs.startDesign` with S28's scrubbed environment. Before raising the consent card, reads resolved `node`'s full semver (`node -v`) and checks it against the selected `vite/package.json`'s `engines.node` — note that Node < 22 already reports `node-missing` from `isStandaloneNodeExecutable`, while `node-too-old` catches Node `22.0–22.11` against Vite 7/8 (`>=22.12.0`), with Retry before any card. | M10, m-C |
| **S413** | **Per-card `/__aiden/card`, calm naming, zero metric drift, untrusted data & setup save watch (n2, m5–m7, m9, m-D).** (1) **n2:** Intentional departure from spec §6.7's single sliced `/__aiden/board?files=…` iframe: each live card runs its own `/__aiden/card?file=<enc>&export=<enc>` iframe inside the 6-live cap for full Inspect/Measure/Comment/Token/Error/HMR parity. (2) **m6:** Closed chip shows `"Components · :PORT"` / `"Components: Starting…"` / `"Components: Crashed"` (when only the board runs or crashed); chip menu section is **"Component cards"**. (3) **m7:** Board starts never emit `design_app_started`, and component placements never emit `design_app_frame_added`. (4) **m9:** Discovered `meta.title`, `componentFile`, and `exportName` are fenced as data (`fenceAsData` / `aboutComponents`) in `design_app components` and `canvas_read` and rendered as plain text in the picker. (5) **m5, m-D:** `DesignAppSaveWatcher` explicitly watches the confined `.aiden/canvas/` folder when a setup file exists AND exempts that confined `.aiden/canvas/` prefix from `appSaveExcluded`'s leading-dot rule (while still excluding hidden files *inside* it such as `.aiden/canvas/.env` and all other `.aiden/*` paths) so setup edits reliably fire save dots; documents that elements directly from a workspace-root `setup.tsx` outside `appRoot` omit `file:line` under S11/S166. | §6.7, S11, m5–m7, m9, m-D, n2 |

---

## Interfaces & Contracts (Phase 6a)

### Shared Types & Schema

- **`renderer/shared/design-canvas/component-frame.ts` (new, pure):**
  ```ts
  export const COMPONENT_FRAME_LIMITS = {
    fileChars: 256,
    exportChars: 64,
    cardKeyChars: 600,
    minWidth: 120,
    minHeight: 80,
    maxViewport: 4000,
    minScale: 0.05,
    maxScale: 2,
    defaultWidth: 400,
    defaultHeight: 240,
    defaultScale: 1,
    maxPlacePerCall: 24,
  } as const;

  export const COMPONENT_SIZE_PRESETS = [
    { id: "compact", label: "Compact", width: 280, height: 160 },
    { id: "card", label: "Card", width: 400, height: 240 },
    { id: "wide", label: "Wide", width: 640, height: 320 },
    { id: "mobile", label: "Mobile", width: 390, height: 600 },
  ] as const;

  export function isComponentCanvasFile(value: unknown): value is string;
  export function isComponentExportName(value: unknown): value is string;
  export function componentCardKey(appRoot: string, componentFile: string, exportName: string): string; // `${appRoot}\0${componentFile}\0${exportName}`
  export function isComponentCardKey(value: unknown): value is string;
  export function componentCardPath(componentFile: string, exportName: string): string; // "/__aiden/card?file=...&export=..."
  export function isComponentCardPath(value: unknown): value is string;
  export function componentFrameBox(viewport: { width: number; height: number }, scale: number): { w: number; h: number };
  ```
- **`renderer/shared/design-canvas/schema.ts`:**
  - `DesignFrameKind`: adds `"component"`.
  - `DesignFrame`: adds `componentFile?: string; exportName?: string;`.
  - `DesignCanvas`: adds `removedComponentCards?: string[];` (cap 200).
  - Exports `shownComponentCards(doc)` and `withRemovedComponentCards(before, after, byPerson, undone)`.
- **`renderer/shared/design-canvas/app-frame-events.ts`:**
  - `DesignAppFrameMountResult`: `{ origin: string; cardPath?: string } | { error: DesignAppFrameMountError }` (where `cardPath` is validated by `isComponentCardPath`).
- **`renderer/shared/design-app.ts`:**
  - `ToolchainProblem`: adds `| { problem: "node-too-old"; required: string; found: string }`.
  - `DesignAppProblem`: adds `| { problem: "not-react" } | { problem: "not-installed"; hint?: "open-repo-root" } | { problem: "board-config-refused"; reason?: string } | { problem: "board-vite-unsupported"; found?: string } | { problem: "board-react-unsupported"; found?: string } | { problem: "board-setup-duplicate-react" } | { problem: "not-supported"; framework?: FrameworkId }`.
  - `DesignBoardStatus`: `{ workspaceId, appRoot, phase: DesignAppPhase, since, origin?, port?, startedBy?, exitCode?, signal?, tail?, problem?, runtime: "app-vite", revision }`.
  - `DesignBoardSnapshot`: `{ workspaceId, boards: DesignBoardStatus[] }`.
  - `DesignComponentCardEntry`: `{ exportName: string; title?: string; width?: number; height?: number }`.
  - `DesignComponentFileEntry`: `{ file: string; title: string; cards: DesignComponentCardEntry[]; problem?: "unreadable" }`.
  - `DesignComponentDiscovery`: `{ status: "ok"; appRoot: string; framework?: FrameworkId; setupFile?: string; files: DesignComponentFileEntry[]; truncated: boolean } | { status: "not-react" | "not-supported" | "unavailable"; appRoot?: string; message: string }`.
  - `DesignAppConsentRequest`: adds `kind: "board"` arm:
    ```ts
    | {
        kind: "board";
        requestId: string;
        chatId: string;
        workspaceId: string;
        appRoot: string;
        packageName?: string;
        frameworkLabel: string;
        reason: "first" | "changed";
        runtime: "app-vite";
        runCommand: string;
        launchFiles: string[];
      }
    ```
  - `DESIGN_APP_CHANNELS`: adds `boardStatusGet: "designApp:boardStatus:get"`, `boardStatus: "designApp:boardStatus"`, `boardStart: "designApp:boardStart"`, `boardStop: "designApp:boardStop"`, `boardRestart: "designApp:boardRestart"`, `boardRetry: "designApp:boardRetry"`, `boardLogs: "designApp:boardLogs"`, `components: "designApp:components"`.

### Records (`main/services/design-canvas/app-server/app-records.ts`)

```ts
export interface DesignBoardConsentRecord {
  fingerprint: string;
  /** Phase 6a accepts only "app-vite"; Phase 6b widens this to "app-vite" | "bundled-vite" (n-C). */
  runtime: "app-vite";
  installShown: boolean;
  at: number;
}
// Added to WorkspaceRecords:
//   boards: Record<string, DesignBoardConsentRecord>;
//   boardPorts: Record<string, { port: number; at: number }>;
// Added to DesignAppRecords:
//   boardConsentOf(workspaceId, appRoot)
//   approveBoardShown(workspaceId, appRoot, consent: { runtime: "app-vite"; installShown: boolean }, shown, current)
//   boardPortOf(workspaceId, appRoot)
//   setBoardPort(workspaceId, appRoot, port)
```

### IPC & Preload Channels

- **Invokes** (existing `INVOKE_PREFIXES`: `"designApp:"`, `"designCanvas:"`):
  - `designApp:boardStatus:get (chatId) → DesignBoardSnapshot`
  - `designApp:boardStart (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardStop (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardRestart (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardRetry (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardLogs (chatId, { appRoot, after?, maxBytes? }) → DesignAppLogs`
  - `designApp:components (chatId, { appRoot?, refresh? }) → DesignComponentDiscovery`
  - `designCanvas:placeComponents (chatId, { appRoot, componentFile, exportName?, pageId, view? }) → { placed: string[]; already: string[]; pageId: string; groupId?: string } | { error: "unavailable" | "not-found" | "not-react" | "not-supported" | "full" | "invalid" }`
  - `designCanvas:appFrameMount` (widened): kind-strict (`kind: "app"` → `runningAppOrigin` → `{ origin }`; `kind: "component"` → `runningBoardOrigin` → `{ origin, cardPath }`).
  - `designCanvas:save` (widened): `saveOptions` accepts `undoneCards` validated by `isComponentCardKey` (n-B).
- **Broadcasts** (`NOTIFICATION_CHANNEL_VALUES` in `renderer/preload-channels.ts`):
  - `"designApp:boardStatus"` (`DesignBoardSnapshot`).

---

## Global Constraints

1. **Zero network calls in Phase 6a:** No `npm ci`, no downloads, no remote fonts/APIs; rendered cards stay strictly loopback-only (`app-network-main.ts`).
2. **Zero writes to the user's repo:** `sanitizeBoardConfig` + `aiden-board-enforce` force `cacheDir` into `<userData>/design-board-cache/<wsHash>/<appHash>` (deleted per workspace on `forgetWorkspace`, m-G; verified by unit test and E2E).
3. **UI design rules (`AGENTS.md`, `GUI.md`, `docs/design-guide.md`):** Semantic tokens only, zero brain icons (`check:aiden-rules`), zero decorative coloured borders or outlines, text-entry focus keeps resting border with no ring/outline, shared squircle `Button` & borderless `Dialog`/`Popover`/`DropdownMenu`, visible neutral `:focus-visible` rings on non-text controls, Reduce Motion via `data-reduce-motion`.
4. **Testing rules (`AGENTS.md`):** Behavioral tests failing on old code; zero source-grep tests; zero change-detector tests; injected clocks for all time-based tests (n1); port 0 + strict teardown for live server unit tests (m15). Every new test file MUST be registered in `package.json` `test:design-mode` AND `scripts/ci-test-registry.json` (`renderer-other` for `renderer/**`, `core-git` for `main/**`).
5. **E2E & Cua Space:** Window-opening E2E in `CUA_SPACE=aiden-p6-e2e` (`npm run test:e2e:space`); macOS host checks for darwin paths and packaged `asarUnpack` verification.
6. **Release hold:** Local commits only on `t3/design-mode-v2-p6`; no `git push`, PRs, or CI triggers.

---

## Phase 6a Tasks

### Task 1: Shared schema, component frame rules, `removedComponentCards`, and element chips (S391, S396, S410)

**Files:**
- Create: `renderer/shared/design-canvas/component-frame.ts`
- Create: `renderer/shared/design-canvas/component-frame.test.ts` (register in `package.json` `test:design-mode` and `scripts/ci-test-registry.json` **`renderer-other`**, m2)
- Modify: `renderer/shared/design-canvas/schema.ts` & `schema.test.ts`
- Modify: `renderer/shared/design-canvas/measures.ts`
- Modify: `renderer/shared/design-canvas/element-chips.ts` & `element-chips.test.ts`
- Modify: `renderer/shared/design-canvas/canvas-summary.ts`
- Modify: `renderer/shared/design-canvas/placement.ts`
- Modify: `renderer/shared/design-canvas/layers.ts`

- [ ] **1.1 (Red)** Write `renderer/shared/design-canvas/component-frame.test.ts`:
  - `isComponentCanvasFile` accepts `src/Button.canvas.tsx`, `Button.canvas.jsx`; rejects `Button.tsx`, `.hidden/Button.canvas.tsx`, `node_modules/x.canvas.tsx`, `../a.canvas.tsx`, `a:b.canvas.tsx`, >256 chars;
  - `isComponentExportName` accepts `Primary`, `Card_2`; rejects `default`, `primary`, `meta`, `1Bad`, spaces, >64 chars;
  - `componentCardKey` / `isComponentCardKey` round-trip, NUL-split validation, and cap enforcement;
  - `componentCardPath` / `isComponentCardPath` URL encoding and prefix check (`/__aiden/card?...`);
  - `componentFrameBox` and edge/corner resize clamping at `120 × 80` min viewport.
- [ ] **1.2 (Red)** Extend `renderer/shared/design-canvas/schema.test.ts`:
  - valid `component` frame preserves `appRoot`, `componentFile`, `exportName`, `viewport`, `scale`, `colorScheme`, `label`, `guide`, `measures`, and recomputes `w`/`h` via `appFrameBox(viewport, scale)`;
  - invalid `componentFile` or missing `exportName` drops frame and increments `dropped`;
  - `shownComponentCards` and `withRemovedComponentCards(before, after, byPerson, undone)`: person removal adds key, undo (`undone.has(key)`) does NOT add key, re-showing removes key, non-person removal does NOT add key, cap 200;
  - `canDesignGuide("component") === true` and `canKeepMeasures("component") === true`.
- [ ] **1.3 (Red)** Extend `renderer/shared/design-canvas/element-chips.test.ts`:
  - `element`, `error`, and `text-edit` chips carrying `componentFile` + `exportName` format deterministic labels/details and `<attached-design-elements>` block lines under the data-not-instructions guard;
  - new `kind: "components"` chip (`{ kind: "components", id, appRoot }`) deduplicates per `appRoot`, produces `"Create component cards"` (or `"Create component cards for <appRoot>"`), and formats its block entry + empty-composer sentence.
- [ ] **1.4 (Green)** Implement `component-frame.ts` and update `schema.ts`, `measures.ts`, `element-chips.ts`, `canvas-summary.ts`, `placement.ts`, `layers.ts`.
- [ ] **1.5 (Verify)** Register `component-frame.test.ts` in `package.json` `test:design-mode` and `scripts/ci-test-registry.json` (`renderer-other`); run all modified tests + `npm run test:ci-policy`.

---

### Task 2: JSX-safe static `*.canvas.tsx` discovery & setup resolver (S391, S392, S405, S409)

**Files:**
- Create: `main/services/design-canvas/components/component-discovery-core.ts`
- Create: `main/services/design-canvas/components/component-discovery-core.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/components/component-discovery.ts`
- Create: `main/services/design-canvas/components/component-discovery.test.ts` (register: `core-git`)

- [ ] **2.1 (Red)** Write `component-discovery-core.test.ts` (B1):
  - extracts `export function Primary()`, `export const Secondary = () => ...`, `export { Destructive, internal as Outline }`, and `export { A as B } from "./x"`;
  - skips `export default`, `export default function`, `export async function`, `export class`, `export type Foo = ...`, `export interface Bar {}`, `export enum Baz {}`, `export { type T, Real }`, `export * from "./y"`, and lowercase exports;
  - handles JSX text containing apostrophes (`<p>Don't miss this</p>`, `<p>You're in</p>`), unclosed double quotes (`<q>"Hi</q>`), backticks in JSX text, regex literals (`/'/`), `http://example.com` in JSX text, template literals, and `//` / `/* */` comments — without dropping exports;
  - parses static `export const meta = { width: 320, height: 180, title: "Buttons" }` clamped to `120–4000` × `80–4000` and safely ignores dynamic `meta`;
  - returns `{ status: "unreadable" }` on unclosed multi-line block/string/malformed top-level export syntax (never silently drops the file);
  - enforces 40 exports/file cap and O(n) linear growth check on 64 KiB adversarial input (8× input under 24× time).
- [ ] **2.2 (Red)** Write `component-discovery.test.ts`:
  - discovers `*.canvas.tsx` & `*.canvas.jsx` across nested folders inside `appRoot`, skips `node_modules`, `.git`, `.aiden`, `dist`, `build`, `out`, `coverage`, `storybook-static`, symlinks (file or directory escape), and surfaces files > 256 KiB or failing scan with `problem: "unreadable"`;
  - locates `.aiden/canvas/setup.{tsx,ts,jsx,js}` in `appRoot`, else falls back to `workspaceRoot` ONLY when `react` resolves to the exact same realpath from both roots (otherwise answers `{ setupError: "board-setup-duplicate-react" }`, S409); refuses symlinks and files > 512 KiB;
  - enforces depth 10 / 2,000 entries / 100 files / 500 cards caps (`truncated: true`);
  - tests 5 s cache hit & expiry using an injected `now` clock (zero sleeps, n1), plus explicit invalidation.
- [ ] **2.3 (Green)** Implement `component-discovery-core.ts` and `component-discovery.ts`.
- [ ] **2.4 (Verify)** Register both new test files in `package.json` `test:design-mode` and `scripts/ci-test-registry.json` (`core-git`); run them.

---

### Task 3: Board runner core (`sanitizeBoardConfig`, `aiden-board-serve-guard`, `aiden-board-enforce`, `/__aiden/card`), self-contained bundle & macOS/Linux package verify (S395, S406, S409, S413, M-A, M-B, m-E, m-F, n-D)

**Files:**
- Create: `main/services/design-canvas/components/board-runner-core.ts`
- Create: `main/services/design-canvas/components/board-runner.ts`
- Create: `main/services/design-canvas/components/board-runner.test.ts` (register: `core-git`, m15; durable CI reproduction of P1a, P1-hostile, P1c, P4 per n-A)
- Modify: `scripts/build-electron.mjs` (add self-contained runner target: `entryPoints: ["main/services/design-canvas/components/board-runner.ts"]`, `outfile: "build/main/design-board-runner.mjs"`, `bundle: true`, `platform: "node"`, `format: "esm"`, **NO `packages: "external"`**, m-E)
- Modify: `package.json` (`build.asarUnpack`: add `"build/main/design-board-runner.mjs"`)
- Modify: `scripts/verify-macos-package.mjs` & `scripts/verify-macos-package.test.mjs` (add `verifyPackagedDesignBoardRunner(appAsar)` checking ASAR-unpacked regular non-empty `build/main/design-board-runner.mjs`, `node --check`, and zero non-`node:` bare imports, m-F)
- Modify: `scripts/verify-linux-package.mjs` & `scripts/verify-linux-package.test.mjs` (call `verifyPackagedDesignBoardRunner(asar)` in `verifyLinuxPackage` and assert `"build/main/design-board-runner.mjs"` in `build.asarUnpack` inside `assertLinuxBuildConfiguration`, m-F)

- [ ] **3.1 (Red)** Write `main/services/design-canvas/components/board-runner.test.ts` (m15: port 0, strict `t.after` teardown, zero sleeps):
  - `sanitizeBoardConfig` + `boardEnforcePlugin` against hostile top-level config (`base: "/app/"`, `cacheDir: "node_modules/.vite"`, `server: { host: "0.0.0.0", port: 9998, open: true, cors: true, proxy: { "/api": "https://example.com" }, https: {}, hmr: { host: "0.0.0.0", port: 9999 } }`, `preview: {}`): asserts every field forced cleanly (`base: "/"`, `cacheDir` in userData, `host: "127.0.0.1"`, `port`/`strictPort`, `open: false`, `proxy` deleted, `https` deleted, `cors: false`, `hmr` pinned to `127.0.0.1:<port>`, `preview` deleted), `aiden-board-serve-guard` is `plugins[0]`, and `aiden-board-enforce` is last;
  - `stripConflictingPlugins` strips `tanstack-router*`, `tanstack-start*`, `react-router*`, `remix*`, `vike*`, `nitro*`, `astro*`, `sveltekit*`, `nuxt*`, `vite-plugin-ssr*`, `vite-plugin-pwa*`, `vite:legacy*` while keeping `vite:react-babel`, `@tailwindcss/vite`, and `aiden-jsx-source`;
  - missing React plugin handling & `optimizeDeps.entries` (n-D): when config has no React plugin, auto-attaches app's resolved `@vitejs/plugin-react` if present, else fails closed with `board-config-refused`; sets `optimizeDeps.entries` to discovered canvas files + setup file;
  - `createBoardServeGuard` (M-B, mirroring 3d `servedFileGuard`):
    - allows `appRoot` files, workspace-confined `packages/ui` imports, `<appRoot>/.aiden/canvas/setup.tsx`, `<workspaceRoot>/.aiden/canvas/setup.tsx`, `cacheDir` under a hidden Linux ancestor (`<tmp>/.config/Aiden Agent/design-board-cache/ws/app`), symlinked `node_modules` pointing outside the workspace, and resolved `vite/dist/client`;
    - refuses `.aiden/hooks.json`, `.aiden/canvas.json`, `.env`, `.ssh/id_rsa`, `api_secret.json`, `.aiden/canvas/.env`, and symlink escapes outside `workspaceReal`;
  - real-Vite integration rows (port 0, symlinked root `node_modules` resolved from `process.cwd()`, hidden Linux-style `<tmp>/.config/Aiden Agent/design-board-cache/...`):
    - **hostile plugin hooks (M-A):** a `basic-ssl`-style plugin (`config` setting `server.https`), a host/proxy-widening plugin (`config` setting `host: true`, `proxy`, `open`, `cors`), a `cacheDir`-moving plugin (`config` setting `cacheDir: ".repo-vite-cache"`, `base: "/app/"`), an `order: "pre"` middleware plugin serving `/.env`, AND a `server.middlewares.stack.unshift` plugin serving `/.env` — asserts `aiden-board-enforce` overrides all `config` mutations, `httpServer.address()` is `127.0.0.1:<port>`, `aiden-board-serve-guard` stays at `stack[0]`, `GET /.env` returns 403, `GET /@fs/.../.aiden/hooks.json` returns 403, `.repo-vite-cache` is NOT created, and a late `order: "post"` tamper plugin after `aiden-board-enforce` fails closed in `configResolved` with `board-config-refused` without listening;
    - **hidden cacheDir, symlinked `node_modules` & `load` hook (M-B):** pre-bundled dep under `<tmp>/.config/Aiden Agent/design-board-cache/.../deps/*.js` returns 200, `/@vite/client` and `/@fs/<vite>/dist/client/env.mjs` return 200, `GET /__aiden/card?file=...&export=...` returns 200 (invalid export → 400, missing file → 404), and `transformRequest("/@fs/<ws>/.env?raw")` & `transformRequest("/@fs/<ws>/api_secret.json?raw")` are refused by `load(id)`.
- [ ] **3.2 (Green)** Implement `board-runner-core.ts` and `board-runner.ts`, add the self-contained esbuild target (no `packages: "external"`) in `scripts/build-electron.mjs`, add `"build/main/design-board-runner.mjs"` to `package.json` `build.asarUnpack`, and add `verifyPackagedDesignBoardRunner` to `scripts/verify-macos-package.mjs` and `scripts/verify-linux-package.mjs` (+ unit tests verifying both scripts reject missing/packed/bare-import runner files).
- [ ] **3.3 (Verify)** Run `npm run build:electron`, assert `build/main/design-board-runner.mjs` passes `node --check` and has zero non-`node:` bare imports, register `board-runner.test.ts`, and run `board-runner.test.ts`, `scripts/verify-macos-package.test.mjs`, `scripts/verify-linux-package.test.mjs`, and `npm run check:aiden-rules`.

---

### Task 4: Board fingerprint, Vite runtime/Node checks, `app-records.ts` persistence & `DesignBoardServers` (S393, S394, S407–S409, S411, S412, m-A, m-C, m-G)

**Files:**
- Modify: `renderer/shared/design-app.ts` (board types, problems `node-too-old` / `board-config-refused` / `not-react` / `not-installed` / `board-vite-unsupported` / `board-react-unsupported` / `board-setup-duplicate-react` / `not-supported`, `kind: "board"` consent card, `DESIGN_APP_CHANNELS`)
- Modify: `renderer/preload-channels.ts` (add `"designApp:boardStatus"` to `NOTIFICATION_CHANNEL_VALUES`)
- Modify: `main/services/design-canvas/app-server/app-toolchain.ts` & `app-toolchain.test.ts` (add Node-only `resolveDesignNode(runtime, deps)` resolving `node` alone with `defaultAppToolchainDeps().node` + reading full semver version, never requiring a package manager, m-C)
- Modify: `main/services/design-canvas/app-server/app-consent.ts` & `app-consent.test.ts` (add `BoardConsentCard`, `boardConsentKey`)
- Modify: `main/services/design-canvas/app-server/app-records.ts` & `app-records.test.ts` (add `boards` consent records validating `runtime === "app-vite"` per n-C & `boardPorts` per workspace, `0600` atomic write, `forgetWorkspace` cleanup)
- Create: `main/services/design-canvas/components/board-fingerprint.ts`
- Create: `main/services/design-canvas/components/board-fingerprint.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/components/board-runtime.ts`
- Create: `main/services/design-canvas/components/board-runtime.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/components/board-server-main.ts`
- Create: `main/services/design-canvas/components/board-server-main.test.ts` (register: `core-git`)

- [ ] **4.1 (Red)** Write `board-fingerprint.test.ts`:
  - fingerprint changes on edits to `vite.config.*`, `postcss.config.*`, `tailwind.config.*`, `tsconfig.json`, `jsconfig.json`, `package.json`, lockfile, `.npmrc`/RC files, or `aiden.mock.json`;
  - fingerprint does NOT change on edits to `*.canvas.tsx` or `.aiden/canvas/setup.tsx`;
  - symlinked or oversized config file refuses with `{ problem: "launch-file-unreadable", file }`.
- [ ] **4.2 (Red)** Write `board-runtime.test.ts`:
  - classifies framework strictly from 2a's `DetectedApp` + `vite.config.*` presence (`isViteFamilyApp`: `vite` / `tanstack-router` / `react-router` / `remix` / `tanstack-start` WITH a `vite.config.*` in `appRoot`, or 3d `mock: true`, plus `usesReact === true`); refuses Next.js, CRA, Gatsby, classic `remix` without `vite.config.*`, vinxi `tanstack-start` without `vite.config.*`, and `remix-3` with `not-supported` even if `node_modules/vite` exists (M4, m-A!), and refuses non-React apps with `not-react`;
  - upward `node_modules` walk stops at `workspaceReal` while allowing symlinked `node_modules` *inside* the workspace (M-B): hoisted monorepo inside workspace works; `node_modules` symlinked outside workspace (E2E/pnpm) is accepted; a `node_modules` located ONLY above `workspaceReal` is refused with `not-installed` (`hint: "open-repo-root"`, `"Open the repo root as the workspace"`);
  - accepts Vite majors 5–8 and refuses Vite 4 or 9 with `board-vite-unsupported` (no silent fallback); accepts React ≥ 18 and refuses React 17 with `board-react-unsupported`; refuses missing `node_modules` with `not-installed`;
  - uses Node-only `resolveDesignNode` (never fails with `manager-missing`/`manager-conflict` on a pnpm workspace whose `pnpm` isn't on PATH, m-C!) and checks resolved `node` full semver against `vite/package.json`'s `engines.node` (e.g. `v22.10.0` fails Vite 8's `^20.19.0 || >=22.12.0` → `node-too-old`, `v22.23.4` passes; Node < 22 or absent → `node-missing`, M10, m-C);
  - `resolveBoardRunnerPath` resolves `app.asar.unpacked/build/main/design-board-runner.mjs` when packaged and `build/main/design-board-runner.mjs` when unpackaged.
- [ ] **4.3 (Red)** Write `board-server-main.test.ts` (fake `backgroundJobs`, fake `consent`, fake `records`, injected `now`/`timers` clock — zero sleeps, n1):
  - **never** auto-starts on construction, detection, or design-mode entry (S411);
  - refuses `not-react`, `not-supported`, `not-installed`, `node-missing`, `node-too-old`, `board-vite-unsupported`, `board-react-unsupported`, `board-setup-duplicate-react`, `no-access`, `desktop-only`/`consent-unavailable` BEFORE raising any card;
  - shows `kind: "board"` consent card on first start and again when fingerprint changes; persists approval in `app-records.ts`; skips card on subsequent explicit Start when fingerprint matches;
  - spawns standalone toolchain `node` + `design-board-runner.mjs` via `backgroundJobs.startDesign` with S28 scrubbed env and userData `cacheDir` (`<userData>/design-board-cache/<wsHash>/<appHash>`), strictly on `127.0.0.1:<port>`; maps runner exit with `board-config-refused` to `{ problem: "board-config-refused" }`;
  - `boardForOrigin(origin)` returns `{ workspaceId, appRoot, server: "board" }`; stopped board origins remain restricted in `isBoardOrigin(origin)` for the session (S29, M5);
  - stops on exposure failure or 3 failed socket reads (S29), 60 s after `views.onPresence` drops to 0 (S30, injected clock), and immediately on `forgetWorkspace` (also deleting `<userData>/design-board-cache/<wsHash>/`, m-G), folder/permission change, or quit;
  - explicitly verifies ZERO calls to `design_app_started` analytics reporter (m7).
- [ ] **4.4 (Green)** Implement `board-fingerprint.ts`, `board-runtime.ts`, `board-server-main.ts`, and update `design-app.ts`, `preload-channels.ts`, `app-toolchain.ts`, `app-consent.ts`, `app-records.ts`.
- [ ] **4.5 (Verify)** Register the 3 new test files (`core-git`) and run them + `app-toolchain.test.ts` + `app-consent.test.ts` + `app-records.test.ts` + `main/handlers/ipc-contract.test.ts`.

---

### Task 5: Main wiring, kind-strict origins, IPC handlers, save watch, inspect, export & store merge (S393, S396, S408, S410, S413, m-B, m-D, n-B)

**Files:**
- Modify: `main/services/design-canvas/app-frames/running-app-origin.ts` & `running-app-origin.test.ts` (add `runningBoardOrigin`, M5)
- Modify: `renderer/shared/design-canvas/app-frame-events.ts` & `renderer/shared/design-canvas/app-frame.test.ts` (add validated optional `cardPath` to `DesignAppFrameMountResult` / `parseDesignAppFrameMountResult`, M5, m-B)
- Modify: `main/services/design-canvas/main.ts` (instantiate `designBoardServers`, wire `forgetWorkspace` & quit teardown, feed running board roots + `.aiden/canvas/` setup folder into `designAppSaveWatcher`)
- Modify: `main/index.ts` (compose `isAppOrigin` and network-side `appForOrigin` across `designAppServers` + `designBoardServers` for `installAppNetwork` and `installAppBridge`)
- Modify: `main/handlers/design-app.ts` & `design-app.test.ts` (add `boardStatus:get`, `boardStart`, `boardStop`, `boardRestart`, `boardRetry`, `boardLogs`, `components` — all gated on `designLiveEnabled()`)
- Modify: `main/handlers/design-canvas.ts` & `design-canvas.test.ts`:
  - `designCanvas:appFrameMount`: kind-strict (`app` → `runningAppOrigin` only; `component` → `runningBoardOrigin` only returning `{ origin, cardPath }`; refuses cross-server mounts with `app-not-running`, M5!);
  - `designCanvas:placeComponents`: confined discovery, places single export or grouped row/grid of all file exports (cap 24), passes `evenIfRemoved` to clear `removedComponentCards` (M7), one undo step, focuses, emits ZERO `design_app_frame_added` analytics (m7);
  - `designCanvas:source`: returns confined `*.canvas.{tsx,jsx}` source (≤ 512 KiB) for `kind: "component"`;
  - `designCanvas:export`: exports `kind: "component"` via `renderAppFrame` using `runningBoardOrigin` + `cardPath`;
  - `designCanvas:save`: `saveOptions` parses & validates `undoneCards` via `isComponentCardKey` (M7, n-B; `redoneCards` omitted because nothing reads it).
- Modify: `main/handlers/design-canvas-main.ts` (wire `designBoardServers`, `componentDiscovery`)
- Modify: `main/services/design-canvas/store.ts` & `store.test.ts` (merge `removedComponentCards` via `withRemovedComponentCards` alongside `withRemovedAppRoutes`, M7)
- Modify: `main/services/design-canvas/app-frames/app-inspect.ts` & `app-inspect.test.ts` (support `kind: "component"` via `runningBoardOrigin` + `cardPath`)
- Modify: `main/services/design-canvas/app-frames/app-save-watch.ts` & `app-save-watch.test.ts` (watch an app root while either its app server OR its board server runs; explicitly watch confined `.aiden/canvas/` when a setup file exists AND exempt that confined `.aiden/canvas/` prefix from `appSaveExcluded`'s leading-dot rule while still excluding hidden files inside it like `.aiden/canvas/.env` and all other `.aiden/*` paths, m5, m-D; invalidate component discovery cache on save)
- Modify: `renderer/lib/ipc.ts` (add `designAppApi` board/component methods + `onBoardStatus`, `designCanvasApi.placeComponents`, `undoneCards` on `save`)

- [ ] **5.1 (Red)** Extend `running-app-origin.test.ts`, `renderer/shared/design-canvas/app-frame.test.ts`, `main/handlers/design-app.test.ts`, `main/handlers/design-canvas.test.ts`, `store.test.ts`, `app-inspect.test.ts`, `app-save-watch.test.ts`, and `app-network-main.test.ts`:
  - kind-strict mount tests: `app` frame refuses `app-not-running` when only board runs, and `component` frame refuses `app-not-running` when only app runs;
  - `app-network-main.test.ts`: stopped board origin stays restricted for the session (S29), and `forgetWorkspace` clears board service workers via `app-sw-origins.ts` (M5);
  - `store.test.ts` & `design-canvas.test.ts`: `undoneCards` validation, person removal → `removedComponentCards`, undo (`undoneCards` includes key) → not recorded, redo (key removed from `undoneCards`) → recorded, explicit `placeComponents` (`evenIfRemoved`) → cleared (M7, n-B);
  - `designCanvas:placeComponents` never calls `onAppFrameAdded` (m7);
  - `AIDEN_DESIGN_LIVE=0` refuses every new channel with `unavailable` / `live-off`;
  - `app-save-watch.test.ts`: watching runs while only board runs; edits to `.aiden/canvas/setup.tsx` emit a `DesignAppSaved` event (firing the save dot) while `.aiden/canvas/.env` and `.aiden/hooks.json` stay excluded (m5, m-D).
- [ ] **5.2 (Green)** Implement all main wiring, handler, store, inspect, and save-watch changes.
- [ ] **5.3 (Verify)** Run all updated main test suites + `renderer/shared/design-canvas/app-frame.test.ts` + `main/handlers/ipc-contract.test.ts`.

---

### Task 6: Agent surface — `design_app`, `canvas_*`, auto-placement, skill & prompt (S399, S413)

**Files:**
- Modify: `main/services/design-canvas/app-server/app-tool.ts` & `app-tool.test.ts` (`components`, `board_start`, `board_stop`, `board_restart`, `board_logs`)
- Modify: `main/services/design-canvas/canvas-tools.ts` & `canvas-tools.test.ts` (`canvas_place_frame kind: "component"`, `canvas_update_frame`, `canvas_read`, `design_inspect`, `LIVE_DESIGN_MODE_PROMPT_SECTION`)
- Modify: `main/services/design-canvas/written-pages.ts` & `written-pages.test.ts` (auto-place newly exported cards on `write_file`/`edit_file` of `*.canvas.{tsx,jsx}`, respecting `removedComponentCards`, up to 12/turn)
- Modify: `main/services/design-canvas/skill.ts` & `skill.test.ts` (component cards, `.aiden/canvas/setup.tsx`, props-required error-boundary behavior & router-in-`setup.tsx` guidance per m13)
- Modify: `main/services/llm-client.ts` (pass `designBoardServers` and component discovery deps into `design_app`, `canvas-tools`, `design_inspect`, and `routeWrittenFile`)
- Modify: `main/services/on-demand-tools.test.ts` & `main/services/prompt-prefix-stability.test.ts`

- [ ] **6.1 (Red)** Extend `app-tool.test.ts`, `canvas-tools.test.ts`, `written-pages.test.ts`, and `skill.test.ts`:
  - `design_app { action: "components" }` returns discovered files, exports, `problem: "unreadable"` files, `setupFile`, and board status while stopped with no card, fencing untrusted `meta.title`/`exportName` as data (m9); `board_start` counts toward `DESIGN_APP_STARTS_PER_TURN = 4` and waits for the `kind: "board"` card;
  - `canvas_place_frame { kind: "component", componentFile }` places one export or all discovered exports grouped (cap 24), reuses existing cards unless `duplicate: true`, emits ZERO `design_app_frame_added` (m7), refuses under `AIDEN_DESIGN_LIVE=0`;
  - `canvas_read` lists `component` frames with `componentFile`, `exportName`, `live`, `blocked`, `error`, `measures`, and `aboutComponents` data note (m9);
  - writing `src/components/Button.canvas.tsx` auto-places exports once, skips keys in `removedComponentCards`, and respects undo/redo/re-add transitions (M7).
- [ ] **6.2 (Green)** Implement tool, written-file placement, skill, prompt, and `llm-client.ts` wiring.
- [ ] **6.3 (Verify)** Run `app-tool.test.ts`, `canvas-tools.test.ts`, `written-pages.test.ts`, `skill.test.ts`, `on-demand-tools.test.ts`, `prompt-prefix-stability.test.ts`.

---

### Task 7: Renderer board client, `ComponentNode`, side panel & full canvas integration (S396, S410, S413)

**Files:**
- Create: `renderer/design/design-board-client.ts`
- Create: `renderer/design/design-board-client.test.ts` (register: `renderer-other`)
- Create: `renderer/design/nodes/component-node.tsx`
- Create: `renderer/design/nodes/component-node.test.tsx` (register: `renderer-other`)
- Modify: `renderer/design/nodes/registry.ts` (add `component: ComponentNode`)
- Modify: `renderer/design/live-set-core.ts` & `live-set-core.test.ts` (extend module-private `canBeLive` to include `"component"`, n4)
- Modify: `renderer/design/canvas-adapter-core.ts` & `canvas-adapter-core.test.ts` (edge/corner resize on `kind: "component"` with `120 × 80` min)
- Modify: `renderer/design/use-design-canvas.ts` & `use-design-canvas.test.tsx` (track `undoneCards` with step-key pruning matching `undoneRoutes` — clearing on redo so redo removal records cleanly, M7, n-B)
- Modify: `renderer/design/design-side-panel.tsx` & `design-side-panel-arrange.test.tsx` (add `Component` icon in `kindIcon`, Properties W/H/guide/measures, and Code tab reading `*.canvas.{tsx,jsx}` via `designCanvas:source`, m11)
- Modify: `renderer/design/design-canvas.tsx` (mount `useDesignBoardSnapshot`, pass board status & component actions through `DesignNodeContext`, canvas-only ⌘D on `component` frames, Inspect/Comment/Measure/Consistency/Find ⌘F support)
- Modify: `renderer/design/consistency-check.ts` & `consistency-check.test.ts` (include live `component` frames)
- Modify: `renderer/design/design-inspect.tsx` & `design-inspect.test.tsx` (`componentFile · exportName` provenance in chips/comments)

- [ ] **7.1 (Red)** Write `design-board-client.test.ts` (cache-first snapshot + revision merge) and `component-node.test.tsx`:
  - mounts via `designCanvas:appFrameMount` using main-returned `origin + cardPath`, applies `APP_FRAME_SANDBOX`, `APP_FRAME_ALLOW`, `inert` until entered, focus guard;
  - displays board phase overlays (`Not running` with **Start board**, `Waiting for approval`, `Starting…`, `Crashed` with **Retry** & **Fix with Aiden**, `Not live` when outside the 6-live set over last live capture, `Live apps are off` when `designLive === false`);
  - component size menu changes viewport (`Compact`, `Card`, `Wide`, `Mobile`, `Custom…`) keeping scale;
  - More menu offers **Check consistency**, **Duplicate**, **Remove from canvas** — never **Explore 3 directions**, **Adopt**, or **Move page file to Trash**.
- [ ] **7.2 (Red)** Extend `use-design-canvas.test.tsx` (undo → `undoneCards`, redo clears key so removal records, step-key pruning, M7, n-B) and `design-side-panel` tests (Properties & Code tab on a `component` frame, m11).
- [ ] **7.3 (Green)** Implement `design-board-client.ts`, `component-node.tsx`, and wire into all canvas, live-set, side-panel, consistency, and inspect modules.
- [ ] **7.4 (Verify)** Register both new test files (`renderer-other`) and run all modified renderer suites.

---

### Task 8: Renderer UI — `ComponentCardPicker`, `DesignToolbar`, `DesignAppConsentCard`, `DesignAppChip` (S398, S413)

**Files:**
- Create: `renderer/design/component-card-picker.tsx`
- Create: `renderer/design/component-card-picker.test.tsx` (register: `renderer-other`)
- Create: `renderer/design/design-toolbar.test.tsx` (m1 — file does not exist at `036e4c0de`; register in `package.json` `test:design-mode` and `scripts/ci-test-registry.json` `renderer-other`)
- Modify: `renderer/design/design-toolbar.tsx` (`Add ▸ Component cards…`, focusable `aria-disabled` with reason sublabel when unavailable, n6)
- Modify: `renderer/design/design-app-consent.tsx` & `design-app-consent.test.tsx` (`kind: "board"` consent card with Deny focused, exact launch command & config file list)
- Modify: `renderer/design/design-app-chip.tsx` & `design-app-chip.test.tsx` (`"Components · :PORT"` / `"Components: Crashed"` calm closed chip fallback & **"Component cards"** menu section with Start/Stop/Restart/Retry/Show logs/Fix with Aiden, m6)
- Modify: `renderer/design/design-element-chips.test.tsx` (render `components` chip)

- [ ] **8.1 (Red)** Write `component-card-picker.test.tsx` and `design-toolbar.test.tsx`, and extend `design-app-consent.test.tsx`, `design-app-chip.test.tsx`, `design-element-chips.test.tsx`:
  - `ComponentCardPicker`: search ranking + `<MatchText>`, plain-text rendering of untrusted `meta.title`/`exportName` (m9), arrow/Enter selection, **Add all N cards** vs single export, `problem: "unreadable"` file row, multi-app switch, `.aiden/canvas/setup.*` indicator, `not-react`/`not-supported` messages, empty state with **Ask Aiden to create cards** adding a `components` chip without sending;
  - `DesignToolbar`: `Add ▸ Component cards…` hidden when `designLive === false`, focusable `aria-disabled` with `"No Vite React app in this workspace"` when unavailable (n6), opens picker when enabled;
  - `DesignAppConsentCard`: renders `kind: "board"` with Deny holding initial focus and Allow/Not now answering IPC;
  - `DesignAppChip`: shows app when app runs, `"Components · :5174"` when only board runs, **"Component cards"** menu triggers start/stop/restart/retry/logs (m6).
- [ ] **8.2 (Green)** Implement `component-card-picker.tsx` and update `design-toolbar.tsx`, `design-app-consent.tsx`, `design-app-chip.tsx`.
- [ ] **8.3 (Verify)** Register both new test files (`renderer-other`) and run all modified renderer tests + `npm run check:aiden-rules`.

---

### Task 9: Live-only onboarding copy & Offline Electron E2E (`design-live-components.spec.ts`) (S390–S413)

**Files:**
- Modify: `renderer/components/onboarding-feature-gallery.tsx` (add `"and component cards"` strictly to the live `designMode` tile description; keep `designLive: false` non-live copy and `DesignModeArt` unchanged, m8)
- Modify: `renderer/components/onboarding-bots-step.test.tsx` (assert `"component cards"` appears when `designLive: true` and does NOT appear when `designLive: false`, m8)
- Create: `tests/fixtures/design-live-components/` (Vite 8.3.5 + React 19 fixture with `vite.config.ts`, `src/components/Button.tsx`, `src/components/Button.canvas.tsx` exporting 8 cards `Primary`..`ExtraSmall` + `meta` + JSX apostrophe copy `"Don't click"`, `.aiden/canvas/setup.tsx`, `.env`, `.aiden/hooks.json`, symlinked root `node_modules` for zero network)
- Create: `tests/e2e/design-live-components.spec.ts`
- Modify: `scripts/ci-e2e-spec-map.json` (register `design-live-components.spec.ts`)

- [ ] **9.1** Update `onboarding-feature-gallery.tsx` (live copy only) and extend `onboarding-bots-step.test.tsx`; run `npm run test:onboarding`.
- [ ] **9.2** Create `tests/fixtures/design-live-components/`.
- [ ] **9.3** Write `tests/e2e/design-live-components.spec.ts` covering Phase 6a scenarios:
  - **A (Discovery, consent, live rendering & 6-live cap):** open design mode on `design-live-components` (confirm board does NOT auto-start on entry, S411); open `Add ▸ Component cards…`, add all 8 cards from `Button.canvas.tsx` → `kind: "board"` consent card appears (Deny focused) → click Allow → board starts on `127.0.0.1` → 6 cards render live iframes wrapped by `.aiden/canvas/setup.tsx`, cards #7–#8 show `"Not live"`, clicking card #7 promotes it into the 6-live set; assert fixture's `node_modules/.vite` and `.vite-cache` are UNTOUCHED (B2!).
  - **B (HMR live update, setup HMR, Inspect, Error card & localhost containment):** edit `Button.tsx` and `.aiden/canvas/setup.tsx` on disk → live cards update via HMR and show updated dots; Inspect (X) shows `Button` + resolved `file:line` (`src/components/Button.tsx`); a card fetching `https://example.com` is blocked (`1 blocked`, zero outbound requests); throwing in a card shows `AppFrameErrorCard` with **Fix with Aiden**; Code tab displays `Button.canvas.tsx`.
  - **E (Agent flow & undo/redo removal):** fake model calls `design_app { action: "components" }`, writes `Badge.canvas.tsx` (auto-places cards), user removes a card (persisted in `removedComponentCards`, not re-placed on edit), undoes/redoes cleanly (M7), and calls `design_inspect` on a live component card.
  - **F (Kill switch `AIDEN_DESIGN_LIVE=0`):** relaunch with `LIVE_OFF` → stored `component` frames stay on disk and display `"Live apps are off"`, `Add ▸ Component cards…` is absent, zero board process spawns.
  - **G (Accessibility):** run `auditAccessibility` (`tests/e2e/axe-gate.ts`) on `ComponentCardPicker` and the `kind: "board"` consent card.
- [ ] **9.4** Run in Cua Space: `CUA_SPACE=aiden-p6-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts tests/e2e/design-live-frames.spec.ts tests/e2e/design-live-inspect.spec.ts tests/e2e/design-mode.spec.ts tests/e2e/guided-setup.spec.ts`.
- [ ] **9.5** Capture one-off Light/Dark/Berry screenshots of component cards + `ComponentCardPicker` + `kind: "board"` consent card for visual review (do not commit screenshots).

---

### Task 10: Docs, spec amendments, memory & `As built` (AGENTS.md, m8, m13, m-G, n-E)

**Files:**
- Modify: `docs/design-mode.md` (add `## Component cards` covering `*.canvas.{tsx,jsx}`, `.aiden/canvas/setup.*`, Vite-family React apps 5–8 + `vite.config.*` + React ≥ 18, board consent, props-required error-boundary & router-in-`setup.tsx` guidance per m13, workspace-root setup `file:line` limit per m5, `"Not live"` past 6 live frames, localhost-only rules, zero repo cache writes, `<userData>/design-board-cache/` path + automatic cleanup on workspace removal + manual removal instructions per m-G, and `AIDEN_DESIGN_LIVE=0`)
- Modify: `docs/linux.md` (note board server runs on Linux alongside live apps, m8)
- Modify: `README.md` (mention component cards in Design mode bullet)
- Modify: `PRODUCT.md` (add component cards summary aligned with `hostPlatformCapabilities().backgroundJobs` macOS/Linux)
- Modify: `docs/plans/README.md` (update Phase 6 row concisely toward neighbouring rows' style from `Planned` to `6a Built, PR pending (6b/6c planned)`, n-E; update spec row at line 70)
- Modify: `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md` (update status paragraph and append `### Phase 6a amendments` S390–S413)
- Modify: `.memory/design-mode.md` (append `## v2 Phase 6a: component cards`)
- Modify: `docs/superpowers/plans/2026-11-30-design-mode-v2-p6-component-cards.md` (fill in `## As built`)

- [ ] **10.1** Update all 8 files above in the same change.
- [ ] **10.2** Verify desktop-only & zero-analytics boundary: `git diff t3/design-mode-v2-p7 -- protocol/ 'main/services/aiden-remote*' renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/ main/services/analytics/` is empty (0 files).

---

## Verification (Phase 6a)

Run in this order before calling 6a done (all local during the CI release hold):

1. **Focused unit suites:**
   - `npx tsx --test renderer/shared/design-canvas/component-frame.test.ts renderer/shared/design-canvas/schema.test.ts renderer/shared/design-canvas/element-chips.test.ts renderer/shared/design-canvas/app-frame.test.ts`
   - `npx tsx --test main/services/design-canvas/components/component-discovery-core.test.ts main/services/design-canvas/components/component-discovery.test.ts main/services/design-canvas/components/board-runner.test.ts main/services/design-canvas/components/board-fingerprint.test.ts main/services/design-canvas/components/board-runtime.test.ts main/services/design-canvas/components/board-server-main.test.ts`
   - `npx tsx --test main/services/design-canvas/app-frames/running-app-origin.test.ts main/services/design-canvas/app-frames/app-network-main.test.ts main/services/design-canvas/app-frames/app-inspect.test.ts main/services/design-canvas/app-frames/app-save-watch.test.ts main/services/design-canvas/app-server/app-toolchain.test.ts main/services/design-canvas/app-server/app-consent.test.ts main/services/design-canvas/app-server/app-records.test.ts main/services/design-canvas/store.test.ts main/handlers/design-app.test.ts main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts`
   - `npx tsx --test main/services/design-canvas/app-server/app-tool.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/written-pages.test.ts main/services/design-canvas/skill.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`
   - `npx tsx --test renderer/design/design-board-client.test.ts renderer/design/nodes/component-node.test.tsx renderer/design/component-card-picker.test.tsx renderer/design/design-toolbar.test.tsx renderer/design/design-app-consent.test.tsx renderer/design/design-app-chip.test.tsx renderer/design/use-design-canvas.test.tsx renderer/design/design-side-panel-arrange.test.tsx`
   - `node --test scripts/verify-macos-package.test.mjs scripts/verify-linux-package.test.mjs`
2. **Design-mode & onboarding suites:**
   - `npm run test:design-mode`
   - `npm run test:onboarding`
3. **Type-checks, lint, rules & CI policy:**
   - `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .`
   - `npx tsc --noEmit -p tests/e2e/tsconfig.json`
   - `npm run lint && npm run check:aiden-rules && npm run test:ci-policy`
4. **Full local test suite:**
   - `npm run test`
5. **Production build:**
   - `npm run build`
6. **Electron E2E in Cua Space (`CUA_SPACE=aiden-p6-e2e`):**
   - `CUA_SPACE=aiden-p6-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts tests/e2e/design-live-frames.spec.ts tests/e2e/design-live-inspect.spec.ts tests/e2e/design-live-consistency.spec.ts tests/e2e/design-mode.spec.ts tests/e2e/guided-setup.spec.ts`
   - *(Note per n5: `scripts/cua-space-e2e.sh` automatically deletes custom `CUA_SPACE=aiden-p6-e2e` on exit unless `CUA_SPACE_KEEP=1` is set.)*
7. **macOS host darwin & automated packaging verification (after `npm run build`, m-F):**
   - `npx playwright test tests/e2e/design-live-components.spec.ts -g "Discovery, consent"` on macOS host to verify darwin `O_NOFOLLOW_ANY` confinement and standalone Node spawn.
   - Run `npm run package && npm run package:verify` (which invokes `scripts/verify-macos-package.mjs`'s `verifyPackagedDesignBoardRunner` checking ASAR-unpacked `build/main/design-board-runner.mjs`, `node --check`, and zero non-`node:` bare imports; CI Linux packaging runs `npm run package:linux:verify` calling the same check in `scripts/verify-linux-package.mjs`).
8. **Post-hold hosted CI gate (before merge):**
   - Do **not** merge until hosted macOS + Linux CI (including E2E) is green on the PR's exact head commit.

---

## Risks and edge cases (Phase 6a)

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Third-party Vite plugins hijacking `/__aiden/card`, re-enabling HTTPS/host/proxy/cacheDir via `config` hooks, or unshifting middleware ahead of the guard.** | `stripConflictingPlugins` strips router/SSR plugins; `aiden-board-enforce` (`enforce: "post"`, `config: { order: "post" }` mutating in place) re-forces userData `cacheDir`, `base: "/"`, `127.0.0.1`, deletes `https`/`proxy`/`preview`, and fails closed in `configResolved` + post-`listen()` `httpServer.address()` (`board-config-refused`); `aiden-board-serve-guard` (`enforce: "pre"`, `configureServer: { order: "pre" }` + `stack[0]` re-hoist + `load` hook) stays first; proved in Probe 1-hostile R1/R2 and Task 3.1 (B2, M-A, M-B). |
| 2 | **JSX text breaking static discovery.** | Dedicated O(n) JSX-safe top-level-`export` scanner ignores apostrophes/quotes/backticks/URLs inside JSX text, and surfaces unparseable files explicitly as `problem: "unreadable"` (B1, S405). |
| 3 | **Workspace-root `setup.tsx` pulling a duplicate React in nested monorepos.** | `component-discovery.ts` compares `realpath(react)` from both `appReal` and `workspaceReal` and refuses workspace-root setup fallback with `board-setup-duplicate-react` when they differ (M6, S409; proved in Probe 1c). |
| 4 | **Board origin admitted for `app` frame or vice versa.** | Distinct `boardForOrigin` (`server: "board"`) + `runningBoardOrigin` enforce kind-strict mounts, inspect, and export; stopped board origins stay restricted for the session (M5, S408). |
| 5 | **Vite major, framework variant, or Node engine incompatibility.** | Eligibility requires 2a's Vite-family framework + `vite.config.*` (or `mock: true`), excluding classic Remix, vinxi Start, and `remix-3` (m-A); upward resolution stops at `workspaceReal` (accepting symlinked `node_modules` inside workspace, refusing hoisted-above-workspace with `"Open the repo root as the workspace"`, M-B); accepts only Vite majors 5–8 (`board-vite-unsupported`) and React ≥ 18 (`board-react-unsupported`); Node-only `resolveDesignNode` checks `vite/package.json`'s `engines.node` before consent (`node-too-old` / `node-missing`, m-C). |
| 6 | **Undo/redo leaving re-added or undone component cards stuck in `removedComponentCards`.** | Complete mirror of app routes (`shownComponentCards`, `withRemovedComponentCards`, `undoneCards` save option, step-key pruning, `store.ts` merge, `evenIfRemoved` on explicit person add; M7, S410, n-B). |
| 7 | **Cards requiring props or router context (`<Link>`) after router plugin stripping.** | Caught cleanly inside per-card `<CardErrorBoundary>` with **Fix with Aiden**; `AIDEN_DESIGN_SKILL` and `docs/design-mode.md` document no-arg cards and wrapping a router provider in `.aiden/canvas/setup.tsx` (m13). |

---

## Open questions (Phase 6a)

All resolved in S390–S413 (overridable before build):
1. **Split into 6a / 6b / 6c?** *Yes (S403).*
2. **Never auto-start board on design-mode entry?** *Yes (S411).*
3. **Accept Vite majors 5–8 (all empirically proved in Probes 1 + 1b)?** *Yes (S407).*
4. **Ship behind `designLiveEnabled()` (`AIDEN_DESIGN_LIVE=0` kill switch) with zero new analytics events?** *Yes (S390, S401, S413).*

---

## Phase 6b Outline: Next.js bundled runtime & `DESIGN.md` component links (full plan before build)

**Goal:** bring component cards to Next.js apps (`framework === "next"`, React ≥ 18; CRA, Gatsby, and classic Remix remain `not-supported`, M9) and link `DESIGN.md` `@*.canvas.tsx` references from the Styles frame (§6.9).

**Spike gate (Probe 3, before 6b plan finalization):**
- Run against a Next.js-shaped fixture importing `next/link`, `next/image` (both string URL and `{ src, width, height }` static-import shape, M9), `next/navigation`, `next/font/google`, `process.env.NEXT_PUBLIC_FOO` (verifying `process.env` defined as `{ NODE_ENV: "development" }` does not throw `ReferenceError` and never reads `.env`, M9), and `@/*` via `tsconfig.json` `paths` under the bundled Vite 8.3.5 runner with zero network requests.
- **Fallback if Probe 3 fails:** Next.js stays `not-supported` and 6b ships `DESIGN.md` component refs + Styles links alone.

**Planned scope for 6b:**
- **Bundled runner (`resources/design-board-runner/`):**
  - `package.json` with exact pins (`vite: "8.3.5"`, `@vitejs/plugin-react: "6.0.3"`, NO `react`/`react-dom` pin — always uses the app's React ≥ 18), committed `package-lock.json` (`npm run design-board-runner:lock`), `.npmrc` (`ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`), and generated `CREDENTIAL_RULE` (`scripts/design-app-credential-rule.ts`).
  - `package.json` `build.extraResources` entry copying `resources/design-board-runner` with explicit dotfiles filter (`["**/*", ".npmrc"]`, m3), verified in packaged build check.
  - Zero-network `shims/next/` (`link`, `image` accepting string & `{src, width, height}`, `navigation`, `router`, `head`, `dynamic`, `script`, virtual `next/font/google` & `next/font/local`), confined JSONC `tsconfig.json` `paths` loader (confined to `workspaceReal`), and `define: { "process.env": JSON.stringify({ NODE_ENV: "development" }) }` (never reading `.env`, M9).
- **Consented userData runtime installer (`board-runtime.ts`):**
  - Installs once into `<userData>/design-board-runtime/<lockHash>/` ONLY after user Allow on the `bundled-vite` `kind: "board"` consent card (which shows `npm ci`, exact pinned packages, and config files; records `installShown: true` in `app-records.ts`).
  - **Concurrent-install safety (m4):** installs into a per-attempt temp folder under a cross-workspace lock, passes `--ignore-scripts --no-audit --no-fund` on CLI in addition to `.npmrc`, renames atomically into `<lockHash>/`, and writes the S8 completion stamp AFTER the rename.
  - **Unpackaged E2E hook (m10):** `AIDEN_E2E_DESIGN_BOARD_NODE_MODULES` symlink hook gated strictly on `!runtime.isPackaged`, with a unit test confirming packaged builds ignore it.
  - **Next.js fixture detection (m14):** verify `detectWebApp` reports `framework: "next"` and `usesReact: true` even when `next` is not installed (and document exact fixture expectations).
  - **Docs (m8):** document `<userData>/design-board-runtime/` and how to delete it in `docs/design-mode.md`.
- **`DESIGN.md` `@*.canvas.tsx` refs & Styles links (S397):**
  - Pure O(n) linear scanner `main/services/design-canvas/design-md/component-refs.ts` extracting `@<path>` (optional `#<ExportName>`) from `DESIGN.md`'s `Components` section (YAML + prose), confined inside `appRoot`, cap 40, with confined `exists: boolean` check in `DesignMdReader` and `designCanvas:designSystem`.
  - `StylesNode` `ComponentsSection` renders entered-only **Show cards** / **Focus cards** button (S319) invoking `designCanvas:placeComponents` (or muted `"File not found"` when `exists: false`).
  - E2E scenarios **C** (Styles **Show cards** / **Focus cards**) and **D** (Next.js zero-network shims).

---

## Phase 6c Outline: Offscreen snapshots for off-live-set component cards (full plan before build)

**Goal:** populate crisp PNG snapshots for visible `component` frames outside the 6-live iframe cap (§9 scale work), replacing 6a's `"Not live"` placeholder — **redesigned per M3** to avoid shared-viewport media-query bugs, Chromium texture limits, and zoom-gate starvation.

**Spike gate (Probe 5, before 6c plan finalization):**
- Run on Linux arm64 inside Cua Space via `CUA_SPACE=aiden-p6c-probe npm run test:e2e:space -- --run node <scratch-probe-5.mjs>` (m12) verifying sequential hidden-window `renderAppFrame` captures at distinct card viewports (`280×160`, `390×600`, `640×320`) using `webContents.capturePage(rect, { stayHidden: true })` with zero hangs and accurate responsive media queries.
- **Fallback if Probe 5 fails:** skip 6c and keep 6a's `"Not live"` overlay + last live capture.

**Planned scope for 6c (M3, n3):**
- **No `/__aiden/board` multi-card mega-page:** instead, a sequential per-card queue (`main/services/design-canvas/components/component-snapshot-queue.ts`) loads each off-live visible card's own `origin + cardPath` at its own exact `frame.viewport` width/height through the existing hardened `renderAppFrame` path (`app-export.ts`: `withAppExportRegistration`, `guardAppExportContents`, CSP sandbox, loopback filter, all permissions denied).
- **Per-capture zoom gate (M3):** enters `designFrameZoomGate` (`frame-render.ts` / `zoom-gate.ts`) ONLY for each individual capture (never holding a long-lived 30 s window at 1× that starves 2× file-frame exports).
- **Zoom floor & cache (M3, n3):** aligns capture zoom floor with `DESIGN_LIVE_MIN_ZOOM` (`0.25`) so zoomed-out boards don't thrash captures; stores results in existing `FrameSnapshotCache` (`renderer/design/frame-snapshots.ts`) keyed by `(frameId, saveGen, viewport, dark)`; downscales captures whose PNG exceeds `512 KiB` (e.g. `4000 px` cards) to fit under `512 KiB` via `NativeImage.resize` (or skips with fallback to `"Not live"` if still over cap, n3).
- **E2E:** extends `design-live-components.spec.ts` Scenario A to assert cards #7–#8 render distinct non-blank snapshots at their own viewport media queries and refresh on `Button.tsx` save.

---

## As built (Phase 6a)

### Pre-build Spike outcomes (S404, run 2026-11-30)
- **Probe 1a (Vite 8.3.5 + `design-live-routes` + HMR):** PASS (`"Save changes"` → `"Save changes (HMR)"`, `errors: []`, fixture `.vite-cache` untouched, `userDataCacheUsed: true`).
- **Probe 1-hostile (`sanitizeBoardConfig` + `aiden-board-enforce` + `aiden-board-serve-guard`):** PASS — R1 top-level overrides (`envStatus: 403`, `cardStatus: 200`, `base: "/"`, `host: "127.0.0.1"`, `open: false`, `proxy: null`, `cors: false`); R2 hostile plugins (`basic-ssl`-style `https`, host/proxy/open/cors-widening, `cacheDir`-moving to `.repo-vite-cache` + `base: "/app/"`, `configureServer: { order: "pre" }`, `server.middlewares.stack.unshift`, symlinked external `node_modules`, Linux hidden `~/.config/Aiden Agent/design-board-cache/app-hash`, and `load(id)` on `api_secret.json?raw` + `.env?raw`): `aiden-board-enforce` (`enforce: "post"`, `config: { order: "post" }` in-place mutation) overrode all 3 `config` plugins (`addr: 127.0.0.1:62811`, `https: false`, `proxyKeys: []`, `repoCacheCreated: false`); `aiden-board-serve-guard` (`order: "pre"` + post-hook re-hoist) held `stack[0]` (`guardIsStack0: true`, `envStatus: 403`, `apiSecretStatus: 403`, `canvasEnvStatus: 403`, `hooksStatus: 403`); hidden `.config/Aiden Agent` pre-bundled `react.js` returned `200` (`setupStatus: 200`, `viteClientStatus: 200`, `viteEnvStatus: 200`, `cardModStatus: 200`); `load(id)` threw `"Aiden board server refuses to load this file."` on `api_secret.json?raw`; a post-enforce tamper failed closed in `configResolved` (`"board-config-refused: host"`).
- **Probe 1b (Vite 5.4.19, 6.3.5, 7.0.6 in scratchpad):** ALL 3 PASS (`"Ready"` → HMR `"Ready!"`, `envStatus: 403`, `repoCacheUntouched: true`, `errors: []`; `engines.node` verified: Vite 5 `^18.0.0 || >=20.0.0`, Vite 6 `^18.0.0 || ^20.0.0 || >=22.0.0`, Vite 7 & 8 `^20.19.0 || >=22.12.0`).
- **Probe 1c (Hoisted monorepo + `@acme/ui` + workspace-root `setup.tsx`):** PASS (`reactSingleCopy: true`, `useState` click `"Pro:0"` → `"Pro:1"`, `errors: []`).
- **Probe 2 (React 19 `_debugStack` source mapping in `/__aiden/card`):** PASS (`{ component: "Button", owners: ["Primary", "Mount"], path: "src/components/Button.tsx", line: 3 }`).
- **Probe 4 (`.aiden/canvas/setup.tsx` HMR & serve-guard 403s):** PASS (setup HMR `"v1"` → `"v2"`, `hooksStatus: 403`, `canvasJsonStatus: 403`, `envStatus: 403`, `escapeStatus: 403`).

### Commits (local on `t3/design-mode-v2-p6`, stacked on `t3/design-mode-v2-p7` `036e4c0de`)
- `0e7ec3f63` — Initial Phase 6 plan.
- `7483e0458` — Plan Rev 2 (6a full + 6b/6c outlines + pre-build spike results, S403–S413).
- `14b4ba4d0` — Plan Rev 3 (round-2 review fixes: M-A, M-B, m-A..m-G, n-A..n-E).
- `5c4b0b1cc` — Task 1: shared component frame schema (`kind: "component"`, `component-frame.ts`, `removedComponentCards` / `shownComponentCards` / `withRemovedComponentCards`), `element-chips.ts` (`componentFile`/`exportName` + `kind: "components"`), `canvas-summary.ts`.
- `95924a115` — Task 2: JSX-safe O(n) static scanner (`component-discovery-core.ts`), confined no-follow walker + `.aiden/canvas/setup.*` resolver with `realpath(react)` single-copy guard & 5 s clock-injectable cache (`component-discovery.ts`).
- `c40be16cf` — Task 3: leaf `component-card-id.ts`, `board-runner-core.ts`, `board-runner.ts`, esbuild `build/main/design-board-runner.mjs` (0 bare imports, `asarUnpack`), macOS & Linux package verifiers.
- `5ec84d920` — Task 4: `design-app.ts` board types/channels/problems, Node-only `resolveDesignNode` (`app-toolchain.ts`), `kind: "board"` consent (`app-consent.ts`, `app-records.ts`), `board-fingerprint.ts`, `board-runtime.ts`, `board-server-main.ts`.
- `9008d1801` — Task 5: kind-strict `running-app-origin.ts`, `app-frame-events.ts` (`cardPath`), `frame-export.ts`, `store.ts` (`removedComponentCards` merge), `app-save-watch.ts` (confined `.aiden/canvas/`), `app-frame-errors.ts`, `app-inspect.ts`, `main/handlers/design-canvas.ts` & `design-app.ts`, `main.ts`, preload & renderer IPC.
- `57b27a5ad` — Task 6: `design_app` (`components`, `board_start|stop|restart|logs`), `canvas_place_frame` / `canvas_update_frame` / `canvas_read`, `written-pages.ts` auto-placement, `skill.ts`, `llm-client.ts`.
- `2c9c976ec` — Task 7: `design-board-client.ts`, `ComponentNode` (`component-node.tsx`), `registry.ts`, `live-set-core.ts`, `canvas-adapter-core.ts`, `use-design-canvas.ts`, `frame-source.ts`, `design-side-panel.tsx`, `item-names.ts`, `frame-search.ts`, `consistency-check.ts`, `design-inspect.tsx`, `design-canvas.tsx`.
- `7cf1c7361` — Task 8: `ComponentCardPicker`, `Add ▸ Component cards…`, `kind: "board"` consent card, `"Components · :PORT"` / `"Components: Crashed"` closed chip fallback & **"Component cards"** menu section, `DesignAppLogs`, `DesignElementChips`, registered in `package.json` & `scripts/ci-test-registry.json`.
- `b3f087574` — Task 9: offline fixture `tests/fixtures/design-live-components/`, E2E `tests/e2e/design-live-components.spec.ts` (Scenarios A, B, E, F, G + Light/Dark/Berry screenshots + axe), `scripts/ci-e2e-spec-map.json`, live-only onboarding copy (`"and component cards"`), `design-live-routes.spec.ts` Add menu update, plus integration fixes found during E2E.
- `413dddf70` — Task 10: Docs (`docs/design-mode.md`, `docs/linux.md`, `README.md`, `PRODUCT.md`, `docs/plans/README.md`, live-app spec S390–S413, `.memory/design-mode.md`, plan As built).
- `79b31d4ca` — Round-1 Main/Security review fixes (`M1`–`M7`, `m1`–`m9`, `n1`–`n7`): Vite runner `publicDir`/`envDir`/`resolve.alias`/`allowedHosts`/`server.headers`/`server.fs` hardening, desktop-only check before stored consent, nested-app `setupFile` confinement, linear O(n) non-recursive JSX scanner, per-attempt abort/consent cleanup/strict port ready-line/`board-config-load-failed`/post-crash logs, `discoverWorkspaceComponentsWith` & longest-prefix monorepo matching, shared `placeComponentCardGrid`, explicit `server` tagging on frame errors.
- `5b1d3057c` — Round-1 UI/Renderer review fixes (`B1`, `M1`–`M3`, `m1`–`m3`, `m6`–`m7`, `n1`–`n4`, `n7`–`n8`): React 19 `inert={!inside}` & `entered && covered` leave, `Enter` enters component cards, Dark toggle + PNG/PDF Download + `liveAppFrame` tokens, `comment-geometry` component scale, single canvas-level board snapshot, picker `<Select>` stability + uncluttered unfiltered export rows, board consent `"workspace folder"` + board-specific scope sentence, distinct board chip phases & no duplicate `Restart`.
- `322cddd20` — Round-1 Batch 3: Strengthened E2E (`design-live-components.spec.ts` `m4`–`m5`, `n6`), `BlockedLabel` + `useLayoutEffect` on `ComponentNodeView`, `useAppSaveFeedback` / `useForgetRemovedFrames` widened for `kind: "component"` (caught by `[data-updated-dot]` E2E), `ComponentCardPicker` `returnFocus` preserving `Not now` focus on consent card, compact `"Board · Approval"` / `"Board · Starting…"` chip labels avoiding 3-row toolbar wrap at 1440px, `S402` traceability row (`n5`), CI registry & memory/plan updates.
- Round-2 Polish (this commit) — Main/Security (`M1-R2`, `m1-R2`–`m4-R2`, `n2-R2`–`n5-R2`): Vite root-relative alias resolution (`{ "@": "/src" }` pinned inside `appReal`) with `AIDEN_BOARD_WARN alias-dropped` stderr diagnostics & direct `server.config.resolve.alias` assertion, `server.origin` deletion + `server.ws` loopback pinning & assertion, removed `consent.closeAll` from `stopOne` so remembered `"Not now"` declines survive stop/restart, strictly O(n) single-pass `export const meta` + acronym-preserving `ALL_CAPS` data-initializer check + deterministic step-counter tests in `component-discovery-core`, sleep-free deterministic `board-server-main.test.ts` (including deferred `choosePort` abort), required `server` param on `DesignAppFrameErrors.report`, `truncated` propagation/logging on written component auto-placement. Renderer/UI (`m1`–`m3`, `n1`–`n4`): scoped `ComponentCardPicker` `returnFocus` to board consent only after Add (Cancel/Esc returns to Add `+`), wide PNG + compact 260px More-menu Dark & PDF download tests, unified `"Board · …"` closed chip labels across all 5 phases + updated docs, reused `useAppFrameEvents` on `ComponentNodeView`, board-specific download error message, deterministic `/` removal & exact `UNAVAILABLE` check in E2E.

### Deviations by task
- **Task 3 (`board-runner-core.ts` + `app-bridge-source.ts`):** Added `<style>html,body{margin:0;padding:0;}</style>` to card HTML to prevent browser-default body margins from adding scrollbars on compact cards; pre-included resolvable React runtime deps (`react`, `react-dom`, `react-dom/client`, `react/jsx-runtime`, `react/jsx-dev-runtime`) in `optimizeDeps.include` so concurrent cold-start card iframes never race on `504 Outdated Optimize Dep`; added `window.__aidenLastCardError` + `reportEarlyCardError()` after `send("ready", {})` in `app-bridge-source.ts` so synchronous render throws caught by `CardErrorBoundary` before `dom-ready` reliably display the frame error card with **Fix with Aiden**; added `httpServer.closeAllConnections?.()` on close and `maxRetries` on temp dir cleanup in `board-runner.test.ts`; hardened `publicDir`/`envDir`/`resolve.alias` (with `/@fs/` normalization for Vite's own client)/`allowedHosts` (loopback-only allowlist)/`server.headers`/`server.fs` in Round 1.
- **Task 5 & Task 6 (`main/handlers/design-canvas.ts`, `canvas-tools.ts`, `written-pages.ts`, `place-component-cards.ts`):** Extracted shared `placeComponentCardGrid` enforcing both `frames` and `framesPerPage` caps with `truncated` reporting and full-grid bounding-box placement; aligned `written-pages.ts` component card default scale with `COMPONENT_FRAME_LIMITS.defaultScale` (`1`).
- **Task 7 & Task 8 (`component-node.tsx`, `use-app-save-feedback.tsx`, `design-inspect.tsx`, `design-app-chip.tsx`, `design-toolbar.tsx`):** Wrapped `ComponentNode`'s `<iframe>` in `pointerEvents: inside ? undefined : "none"` + React 19 `inert={!inside}`, wired `BlockedLabel` + `useLayoutEffect` event listener + Dark/Download controls; widened `useAppSaveFeedback` and `useForgetRemovedFrames` to cover `kind: "component"`; preserved `Not now` focus when `ComponentCardPicker` closes onto a board consent card; used compact `"Board · Approval"` / `"Board · Starting…"` labels (`max-w-[144px]`) so the closed chip never wraps `+` onto a 3rd toolbar row at 1440px.
- **Task 9 (`tests/e2e/design-live-routes.spec.ts`, `tests/e2e/design-live-components.spec.ts`):** Updated the live-on `Add` menu expectation to include `"Component cards…"`; probed both `fetch` (CSP `connect-src`) and `<img>` (`webRequest` → `1 blocked` badge) in `ExternalFetch`; added `inert`/`Enter`/`Escape`, `[data-updated-dot]`, `design_inspect` `"Updated"`, and `AIDEN_DESIGN_LIVE=0` refusal assertions.
- **Deferred (per S403):** Phase 6b (Next.js bundled runtime, `next/*` shims, `DESIGN.md` `@*.canvas.tsx` refs) and Phase 6c (sequential `renderAppFrame` offscreen snapshots) remain planned follow-ups.

### Verification results
- **TypeScript:** `NODE_OPTIONS=--max-old-space-size=8192 npx tsc --noEmit -p .` — **0 errors**; `npx tsc --noEmit -p tests/e2e/tsconfig.json` — **0 errors**.
- **Lint & policy:** `npm run lint` — **0 errors, 0 warnings**; `npm run check:aiden-rules` — **PASS** (111 allowlist entries, 10 inline allowances); `npm run test:ci-policy` — **132/132 PASS**.
- **Build & packaging:** `npm run build` — **PASS** (`build/main/design-board-runner.mjs` 30.3 KB, 0 bare imports, `node --check` PASS); `TMPDIR=/tmp node --test scripts/verify-macos-package.test.mjs scripts/verify-linux-package.test.mjs` — **51/51 PASS**.
- **Unit suites:** `npm run test:design-mode` — **3324/3324 PASS** (4 skipped, 0 failed); `npm run test:onboarding` — **86/86 PASS**; `npm run test:analytics` — **189/189 PASS**; `ipc-contract.test.ts` + `on-demand-tools.test.ts` + `prompt-prefix-stability.test.ts` — **99/99 PASS** (3 pre-existing todos, 0 failed).
- **E2E (Cua Space Linux `aiden-p6a-r2`, deleted after run):**
  - `tests/e2e/design-live-components.spec.ts` — **4/4 PASS** (0 retries, 0 flakes; 9 refreshed Light/Dark/Berry screenshots visually verified and archived in scratchpad `p6a-shots/`).
  - Neighbour & guard specs (`design-live-frames.spec.ts`, `design-live-inspect.spec.ts`, `design-live-routes.spec.ts`, `design-mode.spec.ts`, `guided-setup.spec.ts`) — **28/28 PASS** (0 retries, 0 flakes, run in `aiden-p6a-r1`).
- **Boundaries:** `git diff --stat t3/design-mode-v2-p7 -- protocol/ 'main/services/aiden-remote*' renderer/shared/visible-chat-projection.ts ios/ android/ packages/cli/src/ main/services/analytics/` — **0 files changed**.
