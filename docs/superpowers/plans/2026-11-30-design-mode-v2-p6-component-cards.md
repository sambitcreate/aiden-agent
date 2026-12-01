# Design mode v2 — Phase 6: Component cards (`*.canvas.tsx`) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

> **Revision 1 (2026-11-30).** First draft. Plans Phase 6 (component cards, `*.canvas.tsx`, `.aiden/canvas/setup.tsx`, board Vite dev server, Next.js shims, `DESIGN.md` component links, and offscreen board snapshot pool) of the [design mode v2 spec](../specs/2026-11-23-design-mode-live-app-design.md) (§3 G7, §6.7, §6.9, §8, §9) against local `t3/design-mode-v2-p7` (`036e4c0de`, Phase 7 launch). Decisions are numbered **S390–S402** (S380–S387 are Phase 7; S388–S389 left spare).

**Goal:** render React component variants from `*.canvas.tsx` files as live, interactive cards on the design canvas beside an app's routes, with zero network calls from rendered cards and full parity with v2's Inspect, Measure, Comments, Tokens & Drift, Error cards, and `DESIGN.md`:
- **File convention (`*.canvas.tsx` & `.aiden/canvas/setup.tsx`).** Any `*.canvas.tsx` / `*.canvas.jsx` file inside a React app root defines one component card per uppercase-initial named no-argument export (`export function Primary() { ... }`), with optional static `export const meta = { width, height, title }`. An optional `.aiden/canvas/setup.tsx` (in the app root or workspace root) wraps every card with global CSS, fonts, providers, and mocks.
- **Static discovery (zero code execution).** Main discovers canvas files and their named exports with a confined, no-follow disk walker and an O(n) token scanner — never executing user code to list cards. Non-React apps (Vue, Svelte, Angular, Nuxt, plain Astro) refuse cleanly (`not-react`).
- **Aiden-managed board Vite dev server (`DesignBoardServers`).** A separate loopback-only (`127.0.0.1:<port>`) Vite dev server per `(workspaceId, appRoot)`, supervised via `backgroundJobs` (`design` owner), gated by its own launch consent card (`kind: "board"`), never modifying the user's repo. Vite-based React apps (Vite, TanStack Router/Start, React Router v7, Remix Vite, and 3d design apps) run on the app's own installed `vite` (zero extra install, zero network) extending the app's Vite config. Non-Vite React apps (Next.js, CRA, Gatsby, classic Remix) install Aiden's two pinned board-runner packages (`vite 8.3.5`, `@vitejs/plugin-react 6.0.3`, matching root & 3d pins, NO React pin — always using the app's React) once into `<userData>/design-board-runtime/<lockHash>/` via `npm ci` with install scripts off, only after explicit user consent. Next.js apps receive zero-network shims for `next/*` (`link`, `image`, `navigation`, `router`, `head`, `dynamic`, `script`, `font/google`, `font/local`) and `tsconfig.json` `paths` aliases.
- **Canvas frame kind `component` + full v2 parity.** A new `kind: "component"` frame in document v3 (no migration) renders `/__aiden/card?file=<enc>&export=<enc>` through the exact same `AppFrameRegistry`, localhost-only `webRequest` filter, permission dispatcher, focus guard, and `app-bridge` as live `app` frames — giving component cards Inspect (X), Measure (⌥/⌥S), Element chips, Comments (C), Edit text, Tokens & Drift, Check consistency, Error cards + Fix with Aiden, Save feedback + HMR dots, Dark mode, Code tab (`*.canvas.tsx`), and PNG/PDF Download.
- **Offscreen `BoardSnapshotPool` (§9 scale work).** Keeps the 6-live DOM iframe cap intact while rendering batches of up to 24 visible off-live-set component cards in one hidden sandboxed `BrowserWindow` (`/__aiden/board?...`), slicing PNG crops with `webContents.capturePage(rect, { stayHidden: true })` so boards of 15–40 component cards display crisp live snapshots immediately and refresh on file saves.
- **`DESIGN.md` component links (§6.9).** External `@src/components/Button.canvas.tsx` references in `DESIGN.md`'s `Components` section resolve confined to the app root and appear as **Show cards** / **Focus cards** actions inside the Styles frame.
- **Person & agent entry points.** `Add ▸ Component cards…` picker in the toolbar, board controls & read-only logs in the status chip menu, extended `design_app` (`components`, `board_start|stop|restart|logs`), `canvas_place_frame kind: "component"` (single export or all exports of a file grouped together), `canvas_update_frame`, `canvas_read`, `design_inspect`, auto-placement when Aiden writes `*.canvas.tsx`, and updated `aiden-design` skill & prompt.

**Architecture:**
- **Bundled board runner (`resources/design-board-runner/`, `extraResources`):**
  - `package.json`, committed `package-lock.json`, `.npmrc` (exact 3d pin & `npm ci` rules: `vite 8.3.5`, `@vitejs/plugin-react 6.0.3`, `ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`).
  - `credential-rule.mjs`: generated from `main/services/model-file-policy.ts` by `scripts/design-app-credential-rule.ts` (shared generator with 3d's template).
  - `runner.mjs`: programmatic Vite server launcher (`createServer` on `127.0.0.1`), `loadConfigFromFile` router/SSR plugin stripper, `tsconfig.json` `paths` loader, `aiden-board-serve-guard` (realpath confinement + credential deny + narrow `.aiden/canvas/` allow), and `aiden-board-plugin` (`/__aiden/card`, `/__aiden/board`, virtual React mount + `CardErrorBoundary`).
  - `shims/next/`: zero-network ESM shims for `next/link`, `next/image`, `next/navigation`, `next/router`, `next/head`, `next/dynamic`, `next/script`, plus virtual `next/font/google` & `next/font/local`.
- **Shared pure code (`renderer/shared/`):**
  - `renderer/shared/design-canvas/component-frame.ts` (new): `COMPONENT_FRAME_LIMITS`, `isComponentCanvasFile`, `isComponentExportName`, `componentCardKey`, `componentCardPath`, `componentSizePresets`, `componentFrameBox`.
  - `renderer/shared/design-canvas/schema.ts`: adds `"component"` to `DesignFrameKind`, `componentFile?`, `exportName?`, `removedComponentCards?` (v3, no migration).
  - `renderer/shared/design-app.ts`: adds `DesignBoardStatus`, `DesignBoardSnapshot`, `DesignComponentFileEntry`, `DesignComponentDiscovery`, `DesignAppConsentRequest` `kind: "board"`, and `DESIGN_APP_CHANNELS` board channels.
  - `renderer/shared/design-canvas/element-chips.ts`: supports `componentFile` / `exportName` provenance on `element`, `error`, `text-edit` chips + adds `kind: "components"` setup request chip.
  - `renderer/shared/design-canvas/styles-frame.ts`: adds `componentRefs` wire field & view model for `@*.canvas.tsx` links.
- **Main (`main/services/design-canvas/components/` & existing modules):**
  - `component-discovery-core.ts` (new, pure): O(n) export & static `meta` scanner reusing `scanTsTokens`.
  - `component-discovery.ts` (new): confined no-follow disk walker + `.aiden/canvas/setup.*` resolver + 5 s cache.
  - `board-fingerprint.ts` (new): confined launch surface hash for board consent (Vite/Next/PostCSS/Tailwind/tsconfig/lockfile/RC/runner lockfile).
  - `board-runtime.ts` (new): bundled runner reader + `<userData>/design-board-runtime/<lockHash>/` one-time `npm ci` installer with S8 completion stamp + unpackaged E2E root-`node_modules` symlink hook.
  - `board-server-main.ts` (new): `DesignBoardServers` (per `(workspaceId, appRoot)`, `backgroundJobs` `design` owner, shared loopback poller, 60 s presence grace, consent via `DesignAppConsent`, `isBoardOrigin`/`boardForOrigin`).
  - `board-snapshot-pool.ts` (new): bounded hidden `BrowserWindow` pool (`AppFrameRegistry.addExportContents`, `/__aiden/board`, `capturePage({ stayHidden: true })`, 30 s idle teardown).
  - `design-md/component-refs.ts` (new, pure): linear scanner for `@*.canvas.tsx` references in `DESIGN.md`'s `Components` section; wired into `design-md/reader.ts`.
  - `main/services/design-canvas/main.ts`, `main/index.ts`, `main/handlers/design-app.ts`, `main/handlers/design-canvas.ts`, `main/handlers/design-canvas-main.ts`, `main/services/design-canvas/app-frames/app-inspect.ts`, `app-export.ts`, `app-save-watch.ts`, `canvas-tools.ts`, `app-server/app-tool.ts`, `written-pages.ts`, `skill.ts`.
- **Renderer (`renderer/design/`):**
  - `nodes/component-node.tsx` (new): `ComponentNode` reusing `AppFrame` mount/bridge/error/inspect/dark/resize primitives with component size presets, header file·export title, and `BoardSnapshotPool` fallback.
  - `component-card-picker.tsx` (new): `Add ▸ Component cards…` dialog (`rankMatches`/`MatchText`, multi-app, single export or Add all N cards grouped, setup indicator, empty-state Ask Aiden).
  - `design-board-client.ts` (new): `useDesignBoardSnapshot` + debounced offscreen `useComponentSnapshots` batch requester.
  - `design-app-consent.tsx`: renders `kind: "board"` consent card.
  - `design-app-chip.tsx`: calm closed chip + **Component board** menu section (start/stop/restart/retry/logs/Fix with Aiden).
  - `nodes/styles-node.tsx`: **Show cards** / **Focus cards** action on referenced components.
  - `design-toolbar.tsx`, `design-canvas.tsx`, `canvas-adapter-core.ts`, `live-set-core.ts`, `nodes/registry.ts`, `consistency-check.ts`, `design-side-panel.tsx`.

**Tech Stack:** Electron 43.8.4, React 19.2.7, Vite 8.3.5, `@vitejs/plugin-react` 6.0.3, `@xyflow/react` 12.11.6, Radix via `renderer/components/ui.tsx`, TypeScript, `tsx --test`, `@testing-library/react`, happy-dom, Playwright Electron in Cua Space (`CUA_SPACE=aiden-p6-e2e`) and macOS host for darwin paths.

**Spec:** [`docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md`](../specs/2026-11-23-design-mode-live-app-design.md). This plan uses:
- §3 G7 & Non-goals (React-only component cards, desktop-only, localhost-only);
- §6.7 (Component cards: `*.canvas.tsx`, `.aiden/canvas/setup.tsx`, second Vite board dev server, Next.js shims, spike first);
- §6.9 (`DESIGN.md` `@src/components/Button.canvas.tsx` external references linked from Styles frame);
- §6.10 (analytics — no new event defined for Phase 6);
- §8 Phase 6 row;
- §9 ("Many live frames" offscreen pool deferred to Phase 6);
- S1–S15 (security invariants), S25–S32 (design jobs & consent), S57–S77 (app frame admission, network filter, permissions, focus guard, SW clear), S78 (confined static discovery), S105–S111 (3d exact pins, lockfile, `.npmrc`, `aiden-serve-guard`), S118–S189 (Inspect, save watch, error cards, text edits), S214–S286 (tokens & consistency), S235–S243 (Styles frame), S380–S387 (Phase 7 default-on kill switch `AIDEN_DESIGN_LIVE=0`).

**Earlier plans:** [3a](2026-11-24-design-mode-v2-p3a-live-frames.md), [3b](2026-11-27-design-mode-v2-p3b-routes-skill.md), [3d](2026-11-27-design-mode-v2-p3d-mock-apps.md), [4a/4](2026-11-29-design-mode-v2-p4-see-and-point.md), [4b](2026-11-29-design-mode-v2-p4b-feedback.md), [5a](2026-11-29-design-mode-v2-p5-explore-consistency.md), [5b](2026-11-29-design-mode-v2-p5b-styles-frame.md), [5c](2026-11-29-design-mode-v2-p5c-directions-adopt.md), [7](2026-11-30-design-mode-v2-p7-launch.md).

**Stacking:**
- Branch: `t3/design-mode-v2-p6`, created locally from local `t3/design-mode-v2-p7` (`036e4c0de`).
- **Operational constraint during the release hold:** do NOT `git push`, open PRs, or trigger/rerun hosted CI while the shared CI runners are running a release. Commit locally only until cleared.
- When `t3/design-mode-v2-p7` moves or lands on `origin/main`, merge it into `t3/design-mode-v2-p6` (never rebase); resolve conflicts in `package.json`, `scripts/ci-test-registry.json`, `scripts/ci-e2e-spec-map.json`, and `docs/plans/README.md` by union.

---

## Scope

**In (Phase 6):**
- Pre-build Spike (Task 0): 5 empirical probes validating Vite 8.3.5 config extension + Fast Refresh, React 19 source mapping inside `/__aiden/card`, Next.js shims + `tsconfig` `paths` zero-network rendering, `.aiden/canvas/setup.tsx` serve-guard confinement, and Linux Cua Space hidden-window `/__aiden/board` `capturePage({ stayHidden: true })` slicing.
- `*.canvas.{tsx,jsx}` + `.aiden/canvas/setup.{tsx,ts,jsx,js}` convention and confined static discovery (zero code execution).
- Bundled `resources/design-board-runner/` (`extraResources`, exact `vite 8.3.5` + `@vitejs/plugin-react 6.0.3` pins, committed `package-lock.json`, `.npmrc`, shared generated `CREDENTIAL_RULE`, `aiden-board-serve-guard`, `aiden-board-plugin`, zero-network `next/*` shims).
- `DesignBoardServers` (loopback-only, `backgroundJobs` `design` owner, shared exposure poller, 60 s presence grace, `kind: "board"` consent card & launch fingerprint, one-time `<userData>/design-board-runtime/<lockHash>/` install for non-Vite React apps only).
- `BoardSnapshotPool` offscreen hidden-window batch snapshotter for off-live-set visible component cards.
- `kind: "component"` frame in v3 schema + `removedComponentCards` + full parity with Inspect, Measure, Comments, Edit text, Tokens & Drift, Consistency check, Save feedback, Error cards + Fix with Aiden, Dark mode, Code tab, Download (PNG/PDF), Edge resize, and Component size presets.
- `DESIGN.md` `@*.canvas.tsx` external reference parsing + **Show cards** / **Focus cards** in `StylesNode`.
- `Add ▸ Component cards…` (`ComponentCardPicker`), status chip **Component board** menu & logs drawer, `components` chip.
- Agent surface: extended `design_app` (`components`, `board_start|stop|restart|logs`), `canvas_place_frame kind: "component"`, `canvas_update_frame`, `canvas_read`, `design_inspect`, auto-placement on `*.canvas.{tsx,jsx}` write, updated `AIDEN_DESIGN_SKILL` and `LIVE_DESIGN_MODE_PROMPT_SECTION`.
- Focused unit suites, E2E fixtures (Vite React + Next.js shims fixture, symlinked root `node_modules` for zero network), Playwright Electron E2E (`tests/e2e/design-live-components.spec.ts`), onboarding copy update, and docs (`docs/design-mode.md`, `README.md`, `PRODUCT.md`, `docs/plans/README.md`, spec Phase 6 amendments, `.memory/design-mode.md`).

**Not in Phase 6:**
- **Non-React component cards (Vue, Svelte, Angular, plain Astro).** Explicitly a v2 non-goal (§3 line 44, S22).
- **Interactive prop knobs / Storybook CSF / MDX docs parser.** Cards are plain no-argument React exports per §6.7; variants are distinct named exports.
- **Auto-generating or modifying `vite.config.*` / `package.json` in the user's repo.** The board runner lives in Aiden's bundle and (for non-Vite apps) Aiden's `userData`.
- **Network access for component cards (e.g. Google Fonts fetch or remote APIs).** Cards obey the exact same localhost-only `webRequest` policy as app frames; `next/font/google` shims never fetch fonts over the network.
- **File duplication (⌘D route copy), Move page file to Trash, or Adopt on component cards.** Component cards are exports inside shared files, not single-file routes; ⌘D duplicates the canvas frame only, and ⌫ removes only the frame.
- **New analytics events.** §6.10 defines no Phase 6 event (S401).
- **New onboarding tile or `DesignModeArt` redraw.** Only a concise three-word addition to the existing `designMode` tile description (S401).
- **Remote protocol, iOS, Android, or `aiden serve` CLI changes.** Design mode remains desktop-only (S401).

---

## Gating and kill-switch behavior (`AIDEN_DESIGN_LIVE=0`)

Component cards ship under `designLiveEnabled()` (default on whenever `designModeEnabled()` is on; off when `AIDEN_DESIGN_LIVE=0` or `AIDEN_DESIGN_MODE=0`, S390) and `hostPlatformCapabilities().backgroundJobs` (`darwin || linux`) for running the board server:
- **Default (unset):**
  - Workspaces with no `*.canvas.{tsx,jsx}` files and no `component` frames incur **zero** startup, disk-watch, or process overhead: no board server spawns automatically.
  - `Add ▸ Component cards…` is available in React web app workspaces (disabled with `"No React app in this workspace"` otherwise).
  - Placing a card, pressing **Show cards** in Styles, pressing **Start board**, or calling `design_app { action: "board_start" }` starts the board server only after the person approves the `kind: "board"` consent card.
- **`AIDEN_DESIGN_LIVE=0` (kill switch):**
  - Stored `component` frames stay intact in the v3 document (never dropped on save) and display `"Live apps are off"` over their last snapshot (matching `app` frames).
  - `Add ▸ Component cards…` is hidden; status chip is hidden; `StylesNode` is hidden; all `designApp:board*`, `designApp:components`, `designCanvas:placeComponents`, and `designCanvas:componentSnapshots` IPCs answer `{ error: "unavailable" }`; `designCanvas:appFrameMount` answers `{ error: "live-off" }`; zero board servers or offscreen windows start.
- **`AIDEN_DESIGN_MODE=0`:** design mode and component cards are completely off.

---

## What exists today (checked against `036e4c0de`)

Task 0 rechecks each row with `rg -n`; named symbols win over line numbers.

| Area | Fact | Evidence |
|---|---|---|
| Feature flags | `DESIGN_LIVE_KILL_SWITCH = "AIDEN_DESIGN_LIVE"`, `designLiveEnabled()` on by default with design mode | `main/services/studio/feature-flags.ts:27-33` |
| Schema v3 | `DesignFrameKind` has 12 kinds (`file`, `artifact`, `image`, `note`, `group`, `text`, `shape`, `connector`, `stroke`, `frame`, `app`, `styles`); `DesignCanvas` has `removedAppRoutes?: string[]`; `canDesignGuide`, `designMinSize`, `designMinBox` | `renderer/shared/design-canvas/schema.ts:29-41,158-213,266-284` |
| App frame rules | `APP_FRAME_SANDBOX`, `APP_FRAME_ALLOW`, `APP_FRAME_LIMITS`, `appFrameBox`, `fitAppScale`, `appEdgeResize`, `appEdgeBounds`, `withAppViewport`, `appFrameName`, `isAppSourcePath`, `appSourcePath` | `renderer/shared/design-canvas/app-frame.ts:12-279` |
| App detection | `DetectedApp` already computes `usesReact: boolean`, `framework?: FrameworkId`, `mock?: true`, `installRoot`, `installed`, `packageManager`; `FRAMEWORKS` covers Next, React Router, Remix, Remix 3, TanStack Start/Router, Nuxt, Angular, Astro, Gatsby, CRA, Vite | `main/services/design-canvas/app-server/app-server-core.ts:44-108` |
| TS tokenizer & route walk | `scanTsTokens` O(n) tokenizer in `app-routes-core.ts`; confined no-follow `confinedRoot` / `readRouteFile` in `app-routes.ts` | `main/services/design-canvas/app-server/app-routes-core.ts`; `app-routes.ts` |
| Bundled 3d template & pins | `resources/design-app-template/package.json` pins `react 19.2.7`, `react-dom 19.2.7`, `vite 8.3.5`, `@vitejs/plugin-react 6.0.3`; `.npmrc` sets `ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`; `extraResources` copies it; `scripts/design-app-template-lock.mjs` regenerates lockfile; `scripts/design-app-credential-rule.ts` injects `CREDENTIAL_RULE` from `model-file-policy.ts`; `servedFileGuard` + `aidenServeGuard` enforce realpath & credential checks | `resources/design-app-template/vite.config.js:37-366`; `package.json:53-54,478-479`; `scripts/design-app-credential-rule.ts:1-25` |
| Launch consent & fingerprint | `DesignAppConsent` (`request`, `answer`, `forgetDecline`, `closeAll`, `isDeclined`) supports `launch \| attach \| scaffold` cards keyed per workspace/appRoot; `readLaunchSurface` & `hashBounded` hash config/RC/lockfile with `O_NOFOLLOW \| O_NONBLOCK` | `main/services/design-canvas/app-server/app-consent.ts:24-152`; `app-fingerprint.ts:18-200` |
| App servers & jobs | `DesignAppServers` runs `backgroundJobs.startDesign`, shared `designSockets` loopback poller (`500ms`/`2000ms`, 3 failures stop), 60 s presence grace (`views.onPresence`), `isAppOrigin`, `appForOrigin`; `design_app` tool has `ACTIONS` (`status..scaffold`) and `DESIGN_APP_STARTS_PER_TURN = 4` | `main/services/design-canvas/app-server/app-server-main.ts:83-250`; `app-tool.ts:40-61` |
| Network, admission, bridge & SW | `AppFrameRegistry` (`expectPlacement`, `admit`, `addExportContents`, `blockedForFrame`, `reportBlocked`); `installAppNetwork` & `installAppBridge` both take `isAppOrigin(origin)` + `appForOrigin(origin)` from `main/index.ts`; `decideFrameNavigation` guards main-window subframes | `main/services/design-canvas/app-frames/app-frame-registry.ts`; `app-network-main.ts:38-60`; `app-bridge-main.ts:38-82`; `app-frame-guard.ts:98-140` |
| Save watch, inspect & export | `DesignAppSaveWatcher` watches running apps' folders (`confinedFolder`, `linuxPinFolder`); `runDesignInspect` loads running app origin in hidden window; `renderAppFrame` exports PNG/PDF via `capturePage(rect, { stayHidden: true })` | `main/services/design-canvas/app-frames/app-save-watch.ts`; `app-inspect.ts:249-330`; `app-export.ts:28` |
| DESIGN.md & Styles frame | `DesignMdReader` (`DesignMdOkState` with `components`, `prose`); `prose.ts` linear Markdown scanner; `styles-frame.ts` + `styles-node.tsx` `ComponentsSection` | `main/services/design-canvas/design-md/reader.ts:66-78`; `prose.ts:204-255`; `renderer/design/nodes/styles-node.tsx:444-483` |
| Preload & IPC | `INVOKE_PREFIXES` already allows `"designCanvas:"` and `"designApp:"`; `NOTIFICATION_CHANNEL_VALUES` lists exact broadcast channels (`ipc-contract.test.ts` guards it) | `renderer/preload-channels.ts:19-20,137-162` |
| Renderer canvas | `designNodeTypes` in `nodes/registry.ts`; `selectLiveFrames` (`DESIGN_LIVE_LIMIT = 6`, `canBeLive`); `AppNode` mounts via `designCanvas:appFrameMount`; `DesignToolbar` Add menu; `DesignAppChip` status chip; `DesignAppConsentCard` | `renderer/design/nodes/registry.ts:16-30`; `live-set-core.ts:8-18`; `design-toolbar.tsx:223-266`; `design-app-chip.tsx:122-157` |
| Element chips | `DesignChip` union (`element`, `error`, `text-edit`, `drift`, `consistency`, `token`, `draft`, `directions`, `adopt`) with `designChipLabels` & `uniqueNames` (S286) | `renderer/shared/design-canvas/element-chips.ts` |
| Written file routing | `routeWrittenFile` routes `design/*.html` to `inspectPage` and other writes to `placeRoute` | `main/services/design-canvas/written-pages.ts:89-120` |
| Onboarding & Analytics | `onboarding-feature-gallery.tsx:127-134` has `designMode` tile; `analytics-events.ts:87-127` has all 8 v2 design events (no Phase 6 event in §6.10) | `renderer/components/onboarding-feature-gallery.tsx:127-134`; `main/services/analytics/analytics-events.ts:87-127` |
| E2E fixtures | `tests/fixtures/design-live-app/` (Vite + React 19, symlinks root `node_modules` for offline E2E); `tests/fixtures/design-live-routes/` (TanStack Router) | `tests/fixtures/` |

---

## Decisions (S390–S402)

Numbers S380–S387 belong to Phase 7; S388–S389 are left spare. Phase 6 decisions start at **S390**.

| # | Decision | Spec ref |
|---|---|---|
| **S390** | **Gating & zero-cost idle posture.** Component cards ship under `designLiveEnabled()` (default on unless `AIDEN_DESIGN_LIVE=0` or `AIDEN_DESIGN_MODE=0`, matching Phase 7 S380), desktop-only (`darwin \|\| linux` for the board dev server, matching `DesignAppServers.available()`). No separate experimental flag is introduced. Workspaces with no `*.canvas.{tsx,jsx}` files or `component` frames incur zero startup, watch, or process cost: a board server never starts on app launch/relaunch and only starts when the person or Aiden explicitly opens/places component cards, presses **Start board**, or enters design mode on a page that already contains `component` frames AND holds valid prior board consent. Under `AIDEN_DESIGN_LIVE=0`, stored `component` frames remain in v3 documents, display `"Live apps are off"` over their last snapshot, and all board/component IPCs and tools answer `unavailable`. | §8, S380 |
| **S391** | **`*.canvas.tsx` & `.aiden/canvas/setup.tsx` convention.** Canvas files are `*.canvas.tsx` or `*.canvas.jsx` anywhere inside a React app root (`usesReact === true`), skipping `node_modules`, hidden folders, build outputs (`dist`, `build`, `out`, `coverage`, `storybook-static`), symlinks, and protected credential paths. Each **uppercase-initial named export** (`^[A-Z][A-Za-z0-9_$]{0,63}$`) is one zero-argument component card rendered as `<Export />` — skipping `export default`, `export type`, `export interface`, `export enum`, and lowercase helper exports. Optional static `export const meta = { width?, height?, title? }` (plain string/number literals only, never executed) sets the default card size (clamped `120–4000` × `80–4000`, default `400 × 240`) and group title (default file stem). Optional setup wrapper resolves `<appRoot>/.aiden/canvas/setup.{tsx,ts,jsx,js}`, falling back to `<workspaceRoot>/.aiden/canvas/setup.{tsx,ts,jsx,js}` (confined inside workspace realpath, regular file ≤ 512 KiB, no symlinks); its default export (or named `CanvasSetup` / `Setup`) wraps `{ children, colorScheme }`. | §6.7 |
| **S392** | **Static discovery (zero code execution) & React-only gate.** Pure `component-discovery-core.ts` extracts uppercase named exports (`export function`, `export const/let/var`, `export { ... }` excluding `type` exports) and static `meta` literals using `scanTsTokens` (shared O(n) tokenizer with `app-routes-core.ts`, zero regex backtracking). Confined walker `component-discovery.ts` uses `lstat` + `O_NOFOLLOW` single-handle reads (`confinedRoot` / `readRouteFile` pattern from S78). Caps: depth 10, 2,000 folder entries, 100 canvas files, 256 KiB per file, 40 exports per file, 500 total cards per app root (`truncated: true` when hit). Cached 5 s per `(workspaceReal, appRoot)` and invalidated on file saves. Non-React apps (`usesReact === false`: Vue, Svelte, Angular, Nuxt, plain Astro) answer `{ status: "not-react" }` with fixed copy `"Component cards require a React app."` and never start a board server. | §3, §6.7, S22, S78 |
| **S393** | **Separate loopback-only `DesignBoardServers` composing into v2's security layers.** One Aiden-managed Vite board dev server per `(workspaceId, appRoot)` bound strictly to `127.0.0.1:<free-port>` (`--strictPort`), supervised by `backgroundJobs.startDesign` (S7, S25: shared 8-job cap, `setsid` descendant kill, crash-reaping marker, shared `ps`/`lsof` loopback exposure poller from S29, 60 s presence-grace stop from S30, immediate stop on workspace remove / folder or permission change / quit). Never edits any file in the user's repo. Never listed in Browser panel's Local servers (S53). `main/index.ts` composes `isAppOrigin` and `appForOrigin` across `designAppServers` and `designBoardServers`, so `AppFrameRegistry`, `app-network-main.ts`, `app-frame-guard.ts`, `app-bridge-main.ts`, `app-sw-origins.ts`, and `app-frame-focus-guard.ts` automatically enforce localhost-only requests, zero permissions, no modals/popups/downloads, focus guard, and service-worker cleanup on every component card. | §6.7, S1–S15, S25–S30, S57–S76 |
| **S394** | **Dedicated `kind: "board"` launch consent card & fingerprint.** Starting a board server runs repo Vite/PostCSS/Tailwind configs in Node, so it requires explicit approval via a new `kind: "board"` card on `DesignAppConsent` keyed by `boardConsentKey(workspaceId, appRoot) = "${workspaceId}\0${appRoot}\0board"` (separate from `launch`, `attach`, and `scaffold`). The fingerprint (`board-fingerprint.ts`) hashes `package.json`, `vite.config.*`, `next.config.*`, `postcss.config.*`, `tailwind.config.*`, `tsconfig.json`/`jsconfig.json`, lockfile, RC/workspace files (`.npmrc`, `.yarnrc*`, `pnpm-workspace.yaml`, `bunfig.toml`), `aiden.mock.json` (3d design apps), plus the bundled board-runner lockfile hash and `installShown` when the one-time non-Vite runtime install will run. Editing `*.canvas.tsx` or `.aiden/canvas/setup.tsx` does NOT re-prompt (they execute only in the sandboxed browser iframe). Read-only/`none` workspace access (`no-access`), symlinked/unreadable configs (`launch-file-unreadable`), and remote/windowless owners (`desktop-only`/`consent-unavailable`) refuse before spawning. | S2, S26, S102 |
| **S395** | **Bundled board runner (`resources/design-board-runner/`), exact pins, serve-guard, and zero-network Next.js shims.** Packaged via `extraResources` (mirroring 3d's `resources/design-app-template/`). Exact pins matching root `package-lock.json` and 3d: `vite: "8.3.5"`, `@vitejs/plugin-react: "6.0.3"` (NO `react`/`react-dom` pin — always resolves the app's own React so hooks/contexts never duplicate), committed `package-lock.json` (`npm run design-board-runner:lock`), `.npmrc` (`ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`). **Vite-based React apps** (Vite, TanStack Router/Start, React Router v7, Remix Vite, 3d design apps) use the app's own installed `vite` directly (zero install, zero network) via `loadConfigFromFile`, stripping router/SSR plugins (`tanstack-router`, `react-router`, `remix`, `vike`, `nitro`, `astro`, `sveltekit`, `nuxt`, `vite-plugin-ssr`) while preserving React, Tailwind, SVG, aliases, CSS, `define`, and 3d `aidenJsxSource`. **Non-Vite React apps** (Next.js, CRA, Gatsby, classic Remix) install the two pinned packages once via `npm ci` into `<userData>/design-board-runtime/<lockHash>/` (with S8 completion stamp; never touching the repo's `node_modules`) ONLY after consent; unpackaged E2E symlinks root `node_modules` for zero network. **`aiden-board-serve-guard`** uses the generated `CREDENTIAL_RULE` (`scripts/design-app-credential-rule.ts` writes both template & board-runner copies, guarded by test against `isProtectedCredentialPath`), confines every HTTP/module load by `realpath` to `[appRoot, workspaceNodeModules, boardRuntimeNodeModules, aliasDirs, .aiden/canvas/]`, blocks all credential paths and all other `.aiden/*` files (`.aiden/hooks.json`, `.aiden/canvas.json`). **Next.js shims (`framework === "next"`):** zero-network shims for `next/link`, `next/image`, `next/navigation`, `next/router`, `next/head`, `next/dynamic`, `next/script`, and virtual `next/font/google` & `next/font/local` (returning local CSS font-family objects with zero network fetches), plus confined JSONC `tsconfig.json`/`jsconfig.json` `paths` alias loading and `process.env.NODE_ENV: "development"` define. | §6.7, S105–S109 |
| **S396** | **Canvas schema (`kind: "component"`, v3 no migration) & live frame parity.** Adds `"component"` to `DesignFrameKind` with `appRoot`, `componentFile` (`isComponentCanvasFile`: app-relative, `.canvas.tsx`/`.canvas.jsx`, ≤ 256 chars, passes `isAppSourcePath`), `exportName` (`isComponentExportName`), `viewport` (default `400 × 240`, min `120 × 80`, max `4000 × 4000`), `scale` (default `1`, `0.05–2`), `colorScheme`, `label`, `guide`, `measures`. Reuses `appFrameBox(viewport, scale)` (S62) and `canBeLive` (6-live iframe cap). Adds `removedComponentCards?: string[]` (capped at 200, key `appRoot\0componentFile\0exportName`, v3 tolerant). `designCanvas:appFrameMount` handles both `kind: "app"` (origin from `DesignAppServers`) and `kind: "component"` (origin from `DesignBoardServers`, returning main-constructed `cardPath = "/__aiden/card?file=...&export=..."`, never trusting renderer URLs). Full v2 parity on live component cards: Inspect (X), Measure (⌥/⌥S), Element chips (referencing `componentFile` + `exportName`), Element comments (C + `data-aiden-comment`), Edit text, Tokens & Off scale & Check consistency (5a), Save feedback & updated dots (`DesignAppSaveWatcher` tracks running board servers as well as app servers), Error cards + Fix with Aiden, Dark mode switch, Breakpoints, `designCanvas:source` (returns confined `*.canvas.tsx` in Code tab), PNG/PDF Download (`renderAppFrame`), Edge resize + corner scale, and component size presets (`Compact 280×160`, `Card 400×240`, `Wide 640×320`, `Mobile 390×600`, `Custom…`). ⌘D duplicates the canvas frame only (never copies files); `Explore 3 directions`, `Adopt`, and `Move page file to Trash` remain `app`-only. | §6.7, S62, S89, S118–S286 |
| **S397** | **`DESIGN.md` `@*.canvas.tsx` references & Styles frame linking.** Pure linear scanner `design-md/component-refs.ts` extracts `@<path>` (and optional `#<ExportName>`) references from `DESIGN.md`'s `Components` section (both YAML component properties and prose lines), resolved strictly relative to the `DESIGN.md` folder, confined inside `appRoot`, and validated by `isComponentCanvasFile` (cap 40 refs). Added to `DesignMdOkState.componentRefs` and `designCanvas:designSystem` with a confined disk existence check (`exists: boolean`). In `StylesNode`'s `ComponentsSection`, each referenced component with `exists: true` shows a trailing **Show cards** button (or **Focus cards** when cards from that file are already on the current page) while the Styles frame is entered (S319); pressing it calls `designCanvas:placeComponents` and starts the board if needed. Missing targets display muted `"File not found"`. | §6.9, S236, S237, S319 |
| **S398** | **Person's UI: `Add ▸ Component cards…`, `ComponentCardPicker`, status chip & `components` chip.** Adds `Add ▸ Component cards…` to `DesignToolbar` (hidden when `AIDEN_DESIGN_LIVE=0`, disabled with `"No React app in this workspace"` when no React web app exists). Opens borderless `Dialog` `ComponentCardPicker` (`rankMatches`/`MatchText`, `revealInList`, `useDebouncedAnnouncement`, arrow keys + Return, multi-app selector, per-file **Add all N cards** grouped in one labelled group OR single export pick, `.aiden/canvas/setup.tsx` indicator, Refresh, and empty state with **Ask Aiden to create cards** adding a `components` chip to the composer without sending). `DesignAppChip` stays calm: shows the user's app when running, or `"Board · :PORT"` / `"Board: Starting…"` / `"Board: Crashed"` when only the board is active or the board crashed; its menu gains a **Component board** section (Start/Stop/Restart/Retry board, Show board logs in `DesignAppLogsDrawer`, Fix with Aiden on crash). Zero brain icons, semantic tokens only, no decorative borders. | §6.7, GUI.md, design-guide.md |
| **S399** | **Agent surface (extended tools, auto-placement, skill & prompt).** Zero new top-level tools (preserves tool token budget). Extends `design_app` with `components` (read-only discovery + board status), `board_start`, `board_stop`, `board_restart`, `board_logs` (sharing `DESIGN_APP_STARTS_PER_TURN = 4` and cardless `REVIEWED_CARDLESS_TOOLS` status since `board_start` uses the `kind: "board"` consent card). Extends `canvas_place_frame` with `kind: "component"` (`appRoot?`, `componentFile`, `exportName?`; omitting `exportName` places all discovered exports in a grouped row/grid, up to 24 per call), `canvas_update_frame` (`viewport`, `scale`, `colorScheme`, `label`), `canvas_read` (component fields + `blocked` + `error` + `measures`), and `design_inspect` (supports `kind: "component"` via board origin). Auto-places newly exported cards when Aiden writes/edits `*.canvas.{tsx,jsx}` in design mode (respecting `removedComponentCards`, up to 12 per turn). Updates `AIDEN_DESIGN_SKILL` and static `LIVE_DESIGN_MODE_PROMPT_SECTION` (still byte-stable across turns). | §6.5, §6.7, S82–S86 |
| **S400** | **Offscreen `BoardSnapshotPool` for scale beyond 6 live frames.** `main/services/design-canvas/components/board-snapshot-pool.ts` maintains at most 1 hidden `BrowserWindow` per workspace (global cap 2, 30 s idle teardown, immediate close on workspace forget / board stop / quit), registered via `AppFrameRegistry.addExportContents` (same CSP sandbox, loopback filter, all permissions denied as `app-export.ts`). Renderer batches visible off-live-set `component` frames (at zoom ≥ 0.15, debounced 250 ms, max 24 per batch) to `designCanvas:componentSnapshots`; main loads `/__aiden/board?...` on the running board server, waits for `window.__aidenBoardReady` (≤ 10 s), and captures each card via `webContents.capturePage(rect, { stayHidden: true })` (never CDP `Page.captureScreenshot`, which hangs in hidden windows on Linux/xvfb). File saves (`designCanvas:appSaved`) bump snapshot generation and refresh visible off-live-set cards cleanly. | §6.7, §9, S13, S65, S73 |
| **S401** | **Analytics, onboarding & desktop-only boundary.** **Zero new analytics events** (§6.10 defines none for Phase 6; Inspect and Consistency checks on component cards continue to emit `design_point_used` / `design_drift_checked` with zero paths or names). **Onboarding:** update `designMode` tile description in `renderer/components/onboarding-feature-gallery.tsx` to include `"and component cards"` (keeping within `guided-setup.spec.ts` narrow-width bounds); leave `DesignModeArt` unchanged (already tuned to the 136 px narrow-width limit in Phase 7 S383) and add no new tile. **Desktop-only:** zero edits to `protocol/`, `main/services/aiden-remote*`, `visible-chat-projection.ts`, `ios/`, `android/`, or `packages/cli/src`. | §6.10, §6.11, AGENTS.md, S383 |
| **S402** | **Pre-build spike gate (Task 0).** Before implementing production code, run 5 empirical probes verifying: (1) Vite 8.3.5 `createServer` + `loadConfigFromFile` router-plugin stripping + Fast Refresh HMR on `/__aiden/card`; (2) React 19 `_debugStack` + inline source map `file:line` resolution inside `/__aiden/card`; (3) Next.js fixture with `next/*` shims (`link`, `image`, `navigation`, `font/google`) + `tsconfig` `paths` under the board runner with zero network calls; (4) `.aiden/canvas/setup.tsx` HMR + `aiden-board-serve-guard` returning 403 for `.aiden/hooks.json`, `.aiden/canvas.json`, `.env`, and symlink escapes; (5) hidden-window `/__aiden/board` `capturePage({ stayHidden: true })` multi-card slicing in a Linux Cua Space xvfb session. Record exact probe outcomes in `As built` before starting Task 1; stop and revise the plan if any probe fails. | §6.7 |

---

## Interfaces & Contracts

### Shared Types & Schema

- **`renderer/shared/design-canvas/component-frame.ts` (new, pure):**
  ```ts
  export const COMPONENT_FRAME_LIMITS = {
    fileChars: 256,
    exportChars: 64,
    minWidth: 120,
    minHeight: 80,
    maxViewport: 4000,
    minScale: 0.05,
    maxScale: 2,
    defaultWidth: 400,
    defaultHeight: 240,
    defaultScale: 1,
    maxPlacePerCall: 24,
    maxSnapshotBatch: 24,
    maxSnapshotCardBytes: 512 * 1024,
    maxSnapshotBatchBytes: 6 * 1024 * 1024,
  } as const;

  export const COMPONENT_SIZE_PRESETS = [
    { id: "compact", label: "Compact", width: 280, height: 160 },
    { id: "card", label: "Card", width: 400, height: 240 },
    { id: "wide", label: "Wide", width: 640, height: 320 },
    { id: "mobile", label: "Mobile", width: 390, height: 600 },
  ] as const;

  export function isComponentCanvasFile(value: unknown): value is string;
  export function isComponentExportName(value: unknown): value is string;
  export function componentCardKey(appRoot: string, componentFile: string, exportName: string): string;
  export function isComponentCardKey(value: unknown): value is string;
  export function componentCardPath(componentFile: string, exportName: string): string; // "/__aiden/card?file=...&export=..."
  export function componentFrameBox(viewport: { width: number; height: number }, scale: number): { w: number; h: number };
  ```
- **`renderer/shared/design-canvas/schema.ts`:**
  - `DesignFrameKind`: adds `"component"`.
  - `DesignFrame`: adds `componentFile?: string; exportName?: string;`.
  - `DesignCanvas`: adds `removedComponentCards?: string[];` (capped at 200, validated with `isComponentCardKey`).
- **`renderer/shared/design-app.ts`:**
  - `DesignBoardStatus`: `{ workspaceId, appRoot, phase: DesignAppPhase, since, origin?, port?, startedBy?, exitCode?, signal?, tail?, problem?, runtime: "app-vite" | "bundled-vite", revision }`.
  - `DesignBoardSnapshot`: `{ workspaceId, boards: DesignBoardStatus[] }`.
  - `DesignComponentCardEntry`: `{ exportName: string; title?: string; width?: number; height?: number }`.
  - `DesignComponentFileEntry`: `{ file: string; title: string; cards: DesignComponentCardEntry[] }`.
  - `DesignComponentDiscovery`: `{ status: "ok"; appRoot: string; framework?: FrameworkId; setupFile?: string; files: DesignComponentFileEntry[]; truncated: boolean } | { status: "not-react" | "unavailable"; appRoot?: string; message: string }`.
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
        reason: "first" | "changed" | "install";
        runtime: "app-vite" | "bundled-vite";
        runCommand: string;
        installCommand?: string;
        pinnedPackages?: Array<{ name: string; version: string }>;
        launchFiles: string[];
      }
    ```
  - `DESIGN_APP_CHANNELS`: adds `boardStatusGet: "designApp:boardStatus:get"`, `boardStatus: "designApp:boardStatus"`, `boardStart: "designApp:boardStart"`, `boardStop: "designApp:boardStop"`, `boardRestart: "designApp:boardRestart"`, `boardRetry: "designApp:boardRetry"`, `boardLogs: "designApp:boardLogs"`, `components: "designApp:components"`.

### IPC & Preload Channels

- **Invokes** (covered by existing `INVOKE_PREFIXES`: `"designApp:"`, `"designCanvas:"`):
  - `designApp:boardStatus:get (chatId) → DesignBoardSnapshot`
  - `designApp:boardStart (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardStop (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardRestart (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardRetry (chatId, { appRoot }) → DesignBoardStatus | { problem }`
  - `designApp:boardLogs (chatId, { appRoot, after?, maxBytes? }) → DesignAppLogs`
  - `designApp:components (chatId, { appRoot?, refresh? }) → DesignComponentDiscovery`
  - `designCanvas:placeComponents (chatId, { appRoot, componentFile, exportName?, pageId, view? }) → { placed: string[]; already: string[]; pageId: string; groupId?: string } | { error: "unavailable" | "not-found" | "not-react" | "full" | "invalid" }`
  - `designCanvas:componentSnapshots (chatId, { frames }) → { snapshots: Record<string, string> } | { error: "unavailable" | "board-not-running" }`
  - `designCanvas:appFrameMount` (existing): widened to accept `kind: "component"` frames, answering `{ origin, cardPath }` where `origin` comes from `DesignBoardServers` and `cardPath` is main-built `/__aiden/card?file=<enc>&export=<enc>`.
  - `designCanvas:designSystem` (existing): `ok` reply adds `componentRefs?: Array<{ component?: string; path: string; exportName?: string; exists: boolean }>`.
- **Broadcasts** (MUST be added to `NOTIFICATION_CHANNEL_VALUES` in `renderer/preload-channels.ts`):
  - `"designApp:boardStatus"` (`DesignBoardSnapshot`).

### Virtual Board Routes (on `DesignBoardServers` `http://127.0.0.1:<port>`)

- `GET /__aiden/card?file=<appRel>&export=<exportName>` — renders a single component card wrapped in optional `.aiden/canvas/setup.*` + `CardErrorBoundary` with React Fast Refresh HMR. Refuses 400 on invalid `file`/`export`, 403 if `aiden-board-serve-guard` refuses `file`, 404 if `file` doesn't exist.
- `GET /__aiden/board?spec=<base64url-json>&dark=0|1` — renders up to 24 cards vertically for `BoardSnapshotPool` (total spec ≤ 4 KiB, every `file` and `export` validated through the exact same rules, each card wrapped in its own `CardErrorBoundary` and `<div data-aiden-board-card="<index>">`), setting `window.__aidenBoardReady = true` once settled.

---

## Global Constraints

1. **No new network calls (localhost-only posture):** Rendered component cards, `.aiden/canvas/setup.tsx`, `next/font/google` shims, `BoardSnapshotPool`, and `design_inspect` run strictly under `app-network-main.ts` (loopback `http:`/`ws:` only, never Aiden's own ports, never the internet). The ONLY network traffic in Phase 6 is the optional one-time `npm ci` of the two pinned runner packages (`vite 8.3.5`, `@vitejs/plugin-react 6.0.3`) into `<userData>/design-board-runtime/<lockHash>/` for non-Vite React apps, strictly AFTER user approval on the `kind: "board"` consent card, using the person's npm registry settings with `ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`. E2E never touches the network (symlinks root `node_modules`).
2. **Bundled runner & exact pins (3d S105/S109 parity):** `resources/design-board-runner/package.json` uses exact pins equal to root `package-lock.json` and `resources/design-app-template/package.json`; lockfile committed and verified by test; `aiden-board-serve-guard` uses the generated `CREDENTIAL_RULE` tested equal to `isProtectedCredentialPath`.
3. **UI design rules (`AGENTS.md`, `GUI.md`, `docs/design-guide.md`):** Semantic tokens from `renderer/styles.css` only, zero brain icons (`check:aiden-rules`), zero decorative coloured borders or outlines, text-entry focus keeps resting border with no focus ring/outline, shared squircle `Button` & borderless `Dialog`/`Popover`/`DropdownMenu`, visible neutral `:focus-visible` outlines on non-text controls, Reduce Motion respected via `data-reduce-motion`.
4. **Testing rules (`AGENTS.md`):** Behavioral tests failing on old code; zero source-grep tests (`readFileSync` + `match` against production `.ts`/`.tsx`/`.css`); zero change-detector tests (no Tailwind class snapshots or mock-echo assertions). Every new test file MUST be registered in `package.json`'s `test:design-mode` AND in `scripts/ci-test-registry.json` (in `core-git` for main/shared or `renderer-other` for renderer).
5. **E2E & Cua Space (`AGENTS.md`):** Window-opening E2E runs in a Cua Space with a distinct `CUA_SPACE=aiden-p6-e2e` (`npm run test:e2e:space`), and macOS-specific paths (`O_NOFOLLOW_ANY` / darwin Meta shortcuts / packaged `extraResources`) run on the macOS host.
6. **Release hold:** Do NOT `git push`, open PRs, or trigger/rerun CI during the hold. Commit locally only.

---

## Tasks

### Task 0: Baseline verification & Pre-build Spike (S402)

**Files:**
- Scratchpad only (never commit spike scripts; record outcomes in `## As built`).

- [ ] **0.1** Verify branch is `t3/design-mode-v2-p6` at `t3/design-mode-v2-p7` (`git status`, `git log --oneline -n 3`) and recheck every symbol in "What exists today" with `rg -n`.
- [ ] **0.2** Run fast baseline on host:
  `npx tsx --test main/services/design-canvas/app-server/design-app-template.test.ts main/services/design-canvas/app-server/app-routes-core.test.ts main/services/design-canvas/app-frames/app-frame-registry.test.ts main/services/design-canvas/design-md/prose.test.ts renderer/shared/design-canvas/schema.test.ts`
- [ ] **0.3 (Probe 1 — Vite 8.3.5 programmatic server & plugin stripping):** Run a scratch Node script using repo's Vite 8.3.5 against `tests/fixtures/design-live-routes/` (TanStack Router) and `tests/fixtures/design-live-app/` (Vite + React): call `loadConfigFromFile`, strip `tanstack-router*`, start `createServer` on `127.0.0.1:0` with a virtual `/__aiden/card` route, fetch HTML + module graph, mutate a component file, and confirm Vite HMR `vite:afterUpdate` fires cleanly with zero errors.
- [ ] **0.4 (Probe 2 — React 19 `_debugStack` source mapping inside `/__aiden/card`):** Verify that inspecting an element rendered inside `/__aiden/card` returns component name, owner chain, and mapped `file:line` pointing to the real component file (not the virtual wrapper), via `walkReactSource` + Vite inline source maps (matching S64).
- [ ] **0.5 (Probe 3 — Next.js shims + `tsconfig` `paths` with zero network):** Run the scratch board runner against a temporary Next.js-shaped fixture importing `next/link`, `next/image`, `next/navigation`, `next/font/google` (`Inter`), and `@/components/Badge` (`tsconfig.json` `paths`), with no `next` server running and no network access; confirm `/__aiden/card` renders cleanly with zero console/page errors and zero outbound requests.
- [ ] **0.6 (Probe 4 — `.aiden/canvas/setup.tsx` & `aiden-board-serve-guard`):** Confirm setup wrapper loads and hot-reloads on save, while requests/imports to `/.aiden/hooks.json`, `/.aiden/canvas.json`, `/.env`, and a symlink inside `src/` pointing outside the workspace all return `403`.
- [ ] **0.7 (Probe 5 — Hidden-window `/__aiden/board` `capturePage` in Cua Space xvfb):** Verify in Cua Space (`CUA_SPACE=aiden-p6-e2e`) that a hidden `BrowserWindow` (`show: false`) loading `/__aiden/board` with 8 cards settles (`__aidenBoardReady === true`) and `webContents.capturePage(rect, { stayHidden: true })` returns 8 distinct non-blank PNGs (zero hangs).
- [ ] **0.8 (Gate):** Record all 5 probe outcomes in `## As built`. If any probe fails, amend this plan before writing Task 1 code.

---

### Task 1: Shared schema, component frame rules, and element chips (S391, S396)

**Files:**
- Create: `renderer/shared/design-canvas/component-frame.ts`
- Create: `renderer/shared/design-canvas/component-frame.test.ts` (register in `package.json` `test:design-mode` and `scripts/ci-test-registry.json` `core-git`)
- Modify: `renderer/shared/design-canvas/schema.ts`
- Modify: `renderer/shared/design-canvas/schema.test.ts`
- Modify: `renderer/shared/design-canvas/measures.ts`
- Modify: `renderer/shared/design-canvas/element-chips.ts`
- Modify: `renderer/shared/design-canvas/element-chips.test.ts`
- Modify: `renderer/shared/design-canvas/canvas-summary.ts`
- Modify: `renderer/shared/design-canvas/placement.ts`
- Modify: `renderer/shared/design-canvas/layers.ts`

- [ ] **1.1 (Red)** Write `renderer/shared/design-canvas/component-frame.test.ts` covering:
  - `isComponentCanvasFile` (accepts `src/Button.canvas.tsx`, `Button.canvas.jsx`; rejects `Button.tsx`, `.hidden/Button.canvas.tsx`, `node_modules/x.canvas.tsx`, `../a.canvas.tsx`, `a:b.canvas.tsx`, >256 chars);
  - `isComponentExportName` (accepts `Primary`, `Card_2`; rejects `default`, `primary`, `meta`, `1Bad`, spaces, >64 chars);
  - `componentCardKey` / `isComponentCardKey` round-trip and cap enforcement;
  - `componentCardPath` URL encoding (handles spaces/special chars safely, starts with `/__aiden/card?`);
  - `componentFrameBox` and edge/corner resize clamping at `120 × 80` min viewport.
- [ ] **1.2 (Red)** Extend `renderer/shared/design-canvas/schema.test.ts` for `kind: "component"`:
  - valid `component` frame preserves `appRoot`, `componentFile`, `exportName`, `viewport`, `scale`, `colorScheme`, `label`, `guide`, `measures`, and recomputes `w`/`h` from `viewport × scale + DESIGN_FRAME_HEADER_PX`;
  - invalid `componentFile` or missing `exportName` drops the frame and increments `dropped`;
  - `removedComponentCards` parses up to 200 valid keys, drops malformed keys, and tolerates absence;
  - `canDesignGuide("component") === true` and `canKeepMeasures("component") === true`.
- [ ] **1.3 (Red)** Extend `renderer/shared/design-canvas/element-chips.test.ts`:
  - `element`, `error`, and `text-edit` chips carrying `componentFile` + `exportName` format deterministic labels/details and `<attached-design-elements>` block lines under the data-not-instructions guard;
  - new `kind: "components"` chip (`{ kind: "components", id, appRoot }`) deduplicates per `appRoot`, produces `"Create component cards"` (or `"Create component cards for <appRoot>"`), and formats its block entry + empty-composer sentence.
- [ ] **1.4 (Green)** Implement `component-frame.ts` and update `schema.ts`, `measures.ts`, `element-chips.ts`, `canvas-summary.ts`, `placement.ts`, `layers.ts`.
- [ ] **1.5 (Verify)** Register `component-frame.test.ts` in `package.json` and `scripts/ci-test-registry.json`, run all modified tests + `npm run test:ci-policy`.

---

### Task 2: Static `*.canvas.tsx` discovery & `DESIGN.md` `@*.canvas.tsx` refs (S391, S392, S397)

**Files:**
- Create: `main/services/design-canvas/components/component-discovery-core.ts`
- Create: `main/services/design-canvas/components/component-discovery-core.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/components/component-discovery.ts`
- Create: `main/services/design-canvas/components/component-discovery.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/design-md/component-refs.ts`
- Create: `main/services/design-canvas/design-md/component-refs.test.ts` (register: `core-git`)
- Modify: `main/services/design-canvas/design-md/reader.ts`
- Modify: `main/services/design-canvas/design-md/reader.test.ts`
- Modify: `renderer/shared/design-canvas/styles-frame.ts`
- Modify: `renderer/shared/design-canvas/styles-frame.test.ts`

- [ ] **2.1 (Red)** Write `component-discovery-core.test.ts`:
  - extracts `export function Primary()`, `export const Secondary = () => ...`, `export { Destructive, internal as Outline }`;
  - skips `export default`, `export type Foo = ...`, `export interface Bar {}`, `export enum Baz {}`, `export { type T, Real }`, and lowercase exports (`export const helper = ...`);
  - parses static `export const meta = { width: 320, height: 180, title: "Buttons" }` and clamps out-of-range dimensions; ignores non-literal `meta` expressions safely;
  - enforces 40 exports/file cap and linear runtime on 64 KiB adversarial input.
- [ ] **2.2 (Red)** Write `component-discovery.test.ts`:
  - discovers `*.canvas.tsx` & `*.canvas.jsx` across nested folders inside `appRoot`, skips `node_modules`, `.git`, `.aiden`, `dist`, build outputs, symlinks (file or directory escape), and files > 256 KiB;
  - locates `.aiden/canvas/setup.{tsx,ts,jsx,js}` in `appRoot`, falling back to `workspaceRoot`, refusing symlinks and files > 512 KiB;
  - enforces depth 10 / 2,000 entries / 100 files / 500 cards caps (`truncated: true`);
  - verifies 5 s cache hit & invalidation.
- [ ] **2.3 (Red)** Write `component-refs.test.ts` and extend `reader.test.ts` & `styles-frame.test.ts`:
  - extracts `@src/components/Button.canvas.tsx` and `@./Button.canvas.tsx#Primary` from `## Components` (both YAML properties and prose lines), ignores refs in other sections, resolves relative to `DESIGN.md`'s folder inside `appRoot`, refuses `../` escapes, symlinks, non-canvas extensions, and hidden paths;
  - linear O(n) growth check on 64 KiB input (matching `prose.test.ts`);
  - `DesignMdReader` populates `componentRefs` with confined `exists: boolean` check; `stylesModel` maps refs onto matching `StylesComponent` entries (plus standalone component refs).
- [ ] **2.4 (Green)** Implement `component-discovery-core.ts`, `component-discovery.ts`, `design-md/component-refs.ts`, and wire into `design-md/reader.ts` and `styles-frame.ts`.
- [ ] **2.5 (Verify)** Register the 3 new test files and run them + `reader.test.ts` + `styles-frame.test.ts`.

---

### Task 3: Bundled board runner, exact pins, serve-guard & Next.js shims (S395)

**Files:**
- Create: `resources/design-board-runner/package.json`
- Create: `resources/design-board-runner/package-lock.json`
- Create: `resources/design-board-runner/.npmrc`
- Create: `resources/design-board-runner/credential-rule.mjs`
- Create: `resources/design-board-runner/runner.mjs`
- Create: `resources/design-board-runner/shims/next/link.mjs`
- Create: `resources/design-board-runner/shims/next/image.mjs`
- Create: `resources/design-board-runner/shims/next/navigation.mjs`
- Create: `resources/design-board-runner/shims/next/router.mjs`
- Create: `resources/design-board-runner/shims/next/head.mjs`
- Create: `resources/design-board-runner/shims/next/dynamic.mjs`
- Create: `resources/design-board-runner/shims/next/script.mjs`
- Create: `scripts/design-board-runner-lock.mjs`
- Modify: `scripts/design-app-credential-rule.ts` (emit `CREDENTIAL_RULE` into both `resources/design-app-template/vite.config.js` and `resources/design-board-runner/credential-rule.mjs`)
- Modify: `package.json` (`scripts["design-board-runner:lock"]`, `build.extraResources` entry copying `resources/design-board-runner` → `design-board-runner`)
- Create: `main/services/design-canvas/components/board-runner.test.ts` (register: `core-git`)

- [ ] **3.1 (Red)** Write `main/services/design-canvas/components/board-runner.test.ts`:
  - verifies `resources/design-board-runner/package.json` pins `vite` and `@vitejs/plugin-react` strictly equal to root `package-lock.json` and `resources/design-app-template/package.json`, with NO `react` or `react-dom` pin;
  - verifies `.npmrc` sets `ignore-scripts=true`, `audit=false`, `fund=false`, `update-notifier=false`, `loglevel=http`, and `package-lock.json` has `sha512` integrity hashes;
  - verifies `credential-rule.mjs` agrees with `isProtectedCredentialPath` across the full credential table;
  - exercises `boardServeGuard` directly: allows `appRoot` files and `.aiden/canvas/setup.tsx`, refuses `.aiden/hooks.json`, `.aiden/canvas.json`, `.env`, `.ssh/id_rsa`, and symlink escapes to outside the workspace;
  - exercises `parseTsconfigPaths` (JSONC comments, trailing commas, `baseUrl`, `@/*` aliases, refuses escapes outside `appRoot`);
  - exercises `stripConflictingPlugins` (strips `tanstack-router`, `react-router`, `remix`, `vike`, `nitro`; preserves `vite:react-babel`, `@tailwindcss/vite`, `aiden-jsx-source`);
  - exercises every `next/*` shim (`link`, `image`, `navigation`, `router`, `head`, `dynamic`, `script`, virtual `next/font/google` & `next/font/local`) in happy-dom/Node ensuring zero network requests and expected render/hook behavior;
  - spawns `runner.mjs` against a real temp Vite fixture (symlinked root `node_modules`) and fetches `/__aiden/card`, `/__aiden/board`, and a refused `/.env` (403).
- [ ] **3.2 (Green)** Create `resources/design-board-runner/*`, update `scripts/design-app-credential-rule.ts` and run `npm run design-app:credential-rule`, create `scripts/design-board-runner-lock.mjs` and generate `package-lock.json`, add `extraResources` to `package.json`.
- [ ] **3.3 (Verify)** Register `board-runner.test.ts` and run it + `design-app-template.test.ts` + `npm run check:aiden-rules`.

---

### Task 4: Board consent fingerprint, runtime installer & `DesignBoardServers` (S393, S394, S395)

**Files:**
- Modify: `renderer/shared/design-app.ts` (`DesignBoardStatus`, `DesignBoardSnapshot`, `DesignComponentDiscovery`, `kind: "board"` consent card, `DESIGN_APP_CHANNELS`)
- Modify: `renderer/preload-channels.ts` (add `"designApp:boardStatus"` to `NOTIFICATION_CHANNEL_VALUES`)
- Modify: `main/services/design-canvas/app-server/app-consent.ts` (add `BoardConsentCard`, `boardConsentKey`)
- Create: `main/services/design-canvas/components/board-fingerprint.ts`
- Create: `main/services/design-canvas/components/board-fingerprint.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/components/board-runtime.ts`
- Create: `main/services/design-canvas/components/board-runtime.test.ts` (register: `core-git`)
- Create: `main/services/design-canvas/components/board-server-main.ts`
- Create: `main/services/design-canvas/components/board-server-main.test.ts` (register: `core-git`)

- [ ] **4.1 (Red)** Write `board-fingerprint.test.ts`:
  - fingerprint changes on edits to `vite.config.*`, `next.config.*`, `postcss.config.*`, `tailwind.config.*`, `tsconfig.json`, `package.json`, lockfile, `.npmrc`, `aiden.mock.json`, or bundled runner lockfile;
  - fingerprint does NOT change on edits to `src/components/Button.canvas.tsx` or `.aiden/canvas/setup.tsx`;
  - symlinked or oversized config file refuses with `{ problem: "launch-file-unreadable", file }`.
- [ ] **4.2 (Red)** Write `board-runtime.test.ts`:
  - detects Vite-based React app (`runtime: "app-vite"`) when `<appRoot>/node_modules/vite/package.json` resolves confined;
  - detects non-Vite React app (`runtime: "bundled-vite"`) and checks `<userData>/design-board-runtime/<lockHash>/` completion stamp (S8);
  - tests install command construction (`npm ci` with scrubbed launch env, zero network in unit tests via fake `backgroundJobs`) and unpackaged E2E root-`node_modules` symlink hook.
- [ ] **4.3 (Red)** Write `board-server-main.test.ts` (fake `backgroundJobs`, fake `consent`, fake `views`):
  - refuses non-React apps (`not-react`), read-only/`none` workspace (`no-access`), remote/windowless owner (`desktop-only`/`consent-unavailable`);
  - shows `kind: "board"` consent card on first start and again when fingerprint changes; skips card when fingerprint matches approved record;
  - starts strictly on `127.0.0.1:<port>`, populates `isBoardOrigin(origin)` and `boardForOrigin(origin)`, stops on exposure failure (S29) or 3 failed socket reads;
  - stops 60 s after `views.onPresence` drops to 0 (S30), immediately on `forgetWorkspace`, folder change, or quit;
  - never spawns on construction or workspace detection alone.
- [ ] **4.4 (Green)** Implement `board-fingerprint.ts`, `board-runtime.ts`, `board-server-main.ts`, and update `design-app.ts`, `preload-channels.ts`, `app-consent.ts`.
- [ ] **4.5 (Verify)** Register the 3 new test files and run them + `main/handlers/ipc-contract.test.ts` + `app-consent.test.ts`.

---

### Task 5: Offscreen `BoardSnapshotPool` (S400)

**Files:**
- Create: `main/services/design-canvas/components/board-snapshot-pool.ts`
- Create: `main/services/design-canvas/components/board-snapshot-pool.test.ts` (register: `core-git`)

- [ ] **5.1 (Red)** Write `board-snapshot-pool.test.ts` (with injectable hidden-window factory):
  - registers window webContents via `registry.addExportContents` and cleans up on close/idle/error;
  - batches up to 24 cards in one `/__aiden/board` load, waits for `__aidenBoardReady`, reads `[data-aiden-board-card]` rects, calls `capturePage(rect, { stayHidden: true })`, enforces 512 KiB/card & 6 MiB/batch caps;
  - enforces 1 hidden window per workspace and global cap of 2 (evicting oldest idle window);
  - auto-closes after 30 s idle and closes immediately on `forgetWorkspace(workspaceId)` or `dispose()`;
  - refuses when board origin is not running or `clearSettled` hasn't settled; handles timeout (10 s) and per-card capture error without rejecting the whole batch.
- [ ] **5.2 (Green)** Implement `board-snapshot-pool.ts`.
- [ ] **5.3 (Verify)** Register and run `board-snapshot-pool.test.ts`.

---

### Task 6: Main wiring, IPC handlers, save watch, inspect, and export (S393, S396, S397, S400)

**Files:**
- Modify: `main/services/design-canvas/main.ts` (instantiate `designBoardServers`, `designBoardSnapshotPool`; wire `forgetWorkspace` & quit teardown; feed board running roots into `designAppSaveWatcher`)
- Modify: `main/index.ts` (compose `isAppOrigin` and `appForOrigin` across `designAppServers` + `designBoardServers` for `installAppNetwork` and `installAppBridge`)
- Modify: `main/handlers/design-app.ts` & `main/handlers/design-app.test.ts` (add `boardStatus:get`, `boardStart`, `boardStop`, `boardRestart`, `boardRetry`, `boardLogs`, `components` handlers; all gated on `designLiveEnabled()`)
- Modify: `main/handlers/design-canvas.ts` & `main/handlers/design-canvas.test.ts`:
  - widen `designCanvas:appFrameMount` for `kind: "component"` (origin from `designBoardServers`, main-built `cardPath`);
  - add `designCanvas:placeComponents` (confined discovery, places single export or grouped row/grid of all file exports, one undo step, focuses);
  - add `designCanvas:componentSnapshots` (delegates to `designBoardSnapshotPool`);
  - widen `designCanvas:source` to return confined `*.canvas.{tsx,jsx}` source (≤ 512 KiB) for `kind: "component"`;
  - widen `designCanvas:export` to export `kind: "component"` via `renderAppFrame` using board origin + `cardPath`;
  - widen `designCanvas:save` to handle `removedComponentCards` + `undoneComponentCards`;
  - include `componentRefs` on `designCanvas:designSystem`.
- Modify: `main/handlers/design-canvas-main.ts` (wire `designBoardServers`, `designBoardSnapshotPool`, `componentDiscovery`)
- Modify: `main/services/design-canvas/app-frames/app-inspect.ts` & `app-inspect.test.ts` (support `kind: "component"` via board origin + `cardPath`)
- Modify: `main/services/design-canvas/app-frames/app-save-watch.ts` & `app-save-watch.test.ts` (watch an app root while either its app server OR its board server is running; invalidate component discovery cache on save)
- Modify: `main/services/design-canvas/store.ts` & `store.test.ts` (merge `removedComponentCards` like `removedAppRoutes`)
- Modify: `renderer/lib/ipc.ts` (add `designAppApi` board & component methods + `onBoardStatus`, `designCanvasApi.placeComponents`, `designCanvasApi.componentSnapshots`)

- [ ] **6.1 (Red)** Extend `main/handlers/design-app.test.ts`, `main/handlers/design-canvas.test.ts`, `app-inspect.test.ts`, `app-save-watch.test.ts`, and `store.test.ts` for all new channels, `AIDEN_DESIGN_LIVE=0` refusals, confined `cardPath` construction (ignoring renderer-sent URLs), `component` source read, export, `design_inspect`, and save-watch activation while only the board runs.
- [ ] **6.2 (Green)** Implement all main wiring and handler changes.
- [ ] **6.3 (Verify)** Run all updated main test suites + `main/handlers/ipc-contract.test.ts`.

---

### Task 7: Agent surface — `design_app`, `canvas_*`, auto-placement, skill & prompt (S399)

**Files:**
- Modify: `main/services/design-canvas/app-server/app-tool.ts` & `app-tool.test.ts` (`components`, `board_start`, `board_stop`, `board_restart`, `board_logs`)
- Modify: `main/services/design-canvas/canvas-tools.ts` & `canvas-tools.test.ts` (`canvas_place_frame kind: "component"`, `canvas_update_frame`, `canvas_read`, `design_inspect`, `LIVE_DESIGN_MODE_PROMPT_SECTION`)
- Modify: `main/services/design-canvas/written-pages.ts` & `written-pages.test.ts` (auto-place newly exported cards on `write_file`/`edit_file` of `*.canvas.{tsx,jsx}`, respecting `removedComponentCards`, up to 12/turn)
- Modify: `main/services/design-canvas/skill.ts` & `skill.test.ts` (add component cards, `.aiden/canvas/setup.tsx`, and `DESIGN.md` `@*.canvas.tsx` guidance)
- Modify: `main/services/llm-client.ts` (pass board server & component discovery deps into `design_app`, `canvas-tools`, `design_inspect`, and `routeWrittenFile`)
- Modify: `main/services/on-demand-tools.test.ts` & `main/services/prompt-prefix-stability.test.ts` (verify zero new top-level tools and static prompt stability across turns)

- [ ] **7.1 (Red)** Extend `app-tool.test.ts`, `canvas-tools.test.ts`, `written-pages.test.ts`, and `skill.test.ts`:
  - `design_app { action: "components" }` returns discovered files, exports, `setupFile`, and board status while stopped with no card; `board_start` counts toward `DESIGN_APP_STARTS_PER_TURN = 4` and waits for the `kind: "board"` card;
  - `canvas_place_frame { kind: "component", componentFile }` places one export (with `exportName`) or all discovered exports grouped (without `exportName`, capped at 24), reuses existing cards unless `duplicate: true`, refuses under `AIDEN_DESIGN_LIVE=0`;
  - `canvas_read` lists `component` frames with `componentFile`, `exportName`, `live`, `blocked`, `error`, `measures`;
  - writing `src/components/Button.canvas.tsx` auto-places its exports once and skips any card in `removedComponentCards`.
- [ ] **7.2 (Green)** Implement tool, written-file placement, skill, prompt, and `llm-client.ts` wiring.
- [ ] **7.3 (Verify)** Run `app-tool.test.ts`, `canvas-tools.test.ts`, `written-pages.test.ts`, `skill.test.ts`, `on-demand-tools.test.ts`, `prompt-prefix-stability.test.ts`.

---

### Task 8: Renderer board client, `ComponentNode`, and full canvas integration (S396, S400)

**Files:**
- Create: `renderer/design/design-board-client.ts`
- Create: `renderer/design/design-board-client.test.ts` (register: `renderer-other`)
- Create: `renderer/design/nodes/component-node.tsx`
- Create: `renderer/design/nodes/component-node.test.tsx` (register: `renderer-other`)
- Modify: `renderer/design/nodes/registry.ts` (add `component: ComponentNode`)
- Modify: `renderer/design/live-set-core.ts` & `live-set-core.test.ts` (`canBeLive` includes `"component"`)
- Modify: `renderer/design/canvas-adapter-core.ts` & `canvas-adapter-core.test.ts` (edge/corner resize on `kind: "component"` with `120 × 80` min)
- Modify: `renderer/design/use-design-canvas.ts` & `use-design-canvas.test.tsx` (track `undoneComponentCards` on undo)
- Modify: `renderer/design/design-canvas.tsx` (mount `useDesignBoardSnapshot`, `useComponentSnapshots`, pass board status & component actions through `DesignNodeContext`; ensure ⌘D on a `component` frame does canvas-only duplicate, never route file copy; support Inspect, Comment, Measure, Consistency check, Find ⌘F, Side Panel Properties/Code)
- Modify: `renderer/design/consistency-check.ts` & `consistency-check.test.ts` (include live `component` frames in page & single-frame consistency checks)
- Modify: `renderer/design/design-inspect.tsx` & `design-inspect.test.tsx` (show `componentFile · exportName` provenance in chips/comments from component cards)

- [ ] **8.1 (Red)** Write `design-board-client.test.ts` (cache-first snapshot + revision merge + debounced off-live-set snapshot batching at zoom ≥ 0.15, save-gen refresh) and `component-node.test.tsx`:
  - mounts via `designCanvas:appFrameMount` using main-returned `origin + cardPath`, applies `APP_FRAME_SANDBOX`, `APP_FRAME_ALLOW`, `inert` until entered, focus guard;
  - displays board phase overlays (`Not running` with **Start board**, `Waiting for approval`, `Starting…`, `Installing…`, `Crashed` with **Retry** & **Fix with Aiden**, `Live apps are off` when `designLive === false`);
  - shows offscreen snapshot when outside the 6-live set and promotes to live iframe on select/enter;
  - component size menu changes viewport (`Compact`, `Card`, `Wide`, `Mobile`, `Custom…`) keeping scale;
  - More menu offers **Check consistency**, **Duplicate**, **Remove from canvas** — never **Explore 3 directions**, **Adopt**, or **Move page file to Trash**.
- [ ] **8.2 (Green)** Implement `design-board-client.ts`, `component-node.tsx`, and wire into `registry.ts`, `live-set-core.ts`, `canvas-adapter-core.ts`, `use-design-canvas.ts`, `design-canvas.tsx`, `consistency-check.ts`, `design-inspect.tsx`.
- [ ] **8.3 (Verify)** Register the 2 new test files and run all renderer canvas/node tests.

---

### Task 9: Renderer UI — `ComponentCardPicker`, `DesignAppConsentCard`, `DesignAppChip`, and `StylesNode` links (S397, S398)

**Files:**
- Create: `renderer/design/component-card-picker.tsx`
- Create: `renderer/design/component-card-picker.test.tsx` (register: `renderer-other`)
- Modify: `renderer/design/design-toolbar.tsx` & `design-toolbar.test.tsx` (`Add ▸ Component cards…`)
- Modify: `renderer/design/design-app-consent.tsx` & `design-app-consent.test.tsx` (`kind: "board"` consent card with Deny focused, exact launch/install commands, pinned packages when `runtime === "bundled-vite"`, config file list)
- Modify: `renderer/design/design-app-chip.tsx` & `design-app-chip.test.tsx` (calm closed chip fallback to `"Board · :PORT"` / `"Board: Crashed"`, **Component board** menu section, read-only logs drawer integration)
- Modify: `renderer/design/nodes/styles-node.tsx` & `styles-node.test.tsx` (**Show cards** / **Focus cards** on `componentRefs`, entered-only interactive rule S319, `"File not found"` for missing files)
- Modify: `renderer/design/design-element-chips.test.tsx` (render `components` chip)

- [ ] **9.1 (Red)** Write `component-card-picker.test.tsx` and extend `design-toolbar.test.tsx`, `design-app-consent.test.tsx`, `design-app-chip.test.tsx`, `styles-node.test.tsx`:
  - `ComponentCardPicker`: search ranking + `<MatchText>` highlighting, arrow/Enter selection, **Add all N cards** vs single export, multi-app switch, `.aiden/canvas/setup.tsx` note, `not-react` refusal message, empty state with **Ask Aiden to create cards** adding a `components` chip without sending;
  - `DesignAppConsentCard`: renders `kind: "board"` for both `app-vite` (no install) and `bundled-vite` (shows `npm ci` + `vite 8.3.5`, `@vitejs/plugin-react 6.0.3`), Deny holds initial focus, Allow/Not now answer IPC;
  - `DesignAppChip`: shows app when app runs, `"Board · :5174"` when only board runs, **Component board** menu triggers start/stop/restart/retry/logs;
  - `StylesNode`: **Show cards** triggers `designCanvas:placeComponents` only while entered; changes to **Focus cards** when cards from that file are already on the page; shows `"File not found"` when `exists: false`.
- [ ] **9.2 (Green)** Implement `component-card-picker.tsx` and update `design-toolbar.tsx`, `design-app-consent.tsx`, `design-app-chip.tsx`, `styles-node.tsx`.
- [ ] **9.3 (Verify)** Register `component-card-picker.test.tsx` and run all modified renderer tests + `npm run check:aiden-rules`.

---

### Task 10: Onboarding copy & E2E fixtures + Playwright Electron E2E (`design-live-components.spec.ts`) (S390–S401)

**Files:**
- Modify: `renderer/components/onboarding-feature-gallery.tsx` (add `"and component cards"` to `designMode` tile description; keep `DesignModeArt` unchanged)
- Create: `tests/fixtures/design-live-components/` (Vite + React 19 fixture with `src/components/Button.tsx`, `src/components/Button.canvas.tsx` exporting 8 cards `Primary`..`ExtraSmall` + `meta`, `.aiden/canvas/setup.tsx`, `DESIGN.md` with `@src/components/Button.canvas.tsx` in Components, symlinked root `node_modules` for zero network)
- Create: `tests/fixtures/design-next-components/` (Next.js-shaped React 19 fixture with `package.json` listing `next`, `tsconfig.json` `@/*` path alias, `src/components/Banner.tsx` importing `next/link`, `next/image`, `next/navigation`, `next/font/google`, and `src/components/Banner.canvas.tsx` — zero network, uses symlinked root `node_modules` for board runner in E2E)
- Create: `tests/e2e/design-live-components.spec.ts`
- Modify: `scripts/ci-e2e-spec-map.json` (register `design-live-components.spec.ts` mapped to `main/services/design-canvas/components/`, `resources/design-board-runner/`, `renderer/design/nodes/component-node`, `renderer/design/component-card-picker`, `renderer/shared/design-canvas/component-frame`)

- [ ] **10.1** Create `tests/fixtures/design-live-components/` and `tests/fixtures/design-next-components/`.
- [ ] **10.2** Write `tests/e2e/design-live-components.spec.ts` covering:
  - **A (Discovery, consent & live rendering):** open design mode on `design-live-components`, open `Add ▸ Component cards…`, add all 8 cards from `Button.canvas.tsx` → board consent card appears (Deny focused) → click Allow → board starts on `127.0.0.1` → 6 cards render live iframes wrapped by `.aiden/canvas/setup.tsx` AND cards #7–#8 render crisp PNG snapshots from `BoardSnapshotPool` (not blank skeletons!).
  - **B (HMR live update, Inspect, Error card & localhost containment):** edit `Button.tsx` on disk → live cards update via HMR and off-live-set cards refresh snapshots; Inspect (X) shows component name + resolved `file:line` (`Button.tsx`); a card fetching `https://example.com` is blocked (`1 blocked`, zero outbound requests); throwing in a card shows `AppFrameErrorCard` with **Fix with Aiden**.
  - **C (`DESIGN.md` Styles frame link):** place Styles frame → enter it → press **Focus cards** / **Show cards** on `Button` → focuses/places `Button.canvas.tsx` cards.
  - **D (Next.js zero-network shims):** open `design-next-components`, add `Banner.canvas.tsx` card, approve `kind: "board"` card → renders component using `next/link`, `next/image`, `next/navigation`, `next/font/google`, and `@/*` alias with zero outbound network requests and zero errors.
  - **E (Agent flow):** fake model calls `design_app { action: "components" }`, writes a new `Badge.canvas.tsx` (auto-places its cards), and calls `design_inspect` on a component card.
  - **F (Kill switch `AIDEN_DESIGN_LIVE=0`):** relaunch with `LIVE_OFF` → stored `component` frames stay on disk and display `"Live apps are off"`, `Add ▸ Component cards…` is absent, zero board process spawns.
  - **G (Accessibility):** run `auditAccessibility` (`tests/e2e/axe-gate.ts`) on `ComponentCardPicker` and the `kind: "board"` consent card.
- [ ] **10.3** Run in Cua Space: `CUA_SPACE=aiden-p6-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts tests/e2e/design-live-styles.spec.ts tests/e2e/design-mode.spec.ts tests/e2e/guided-setup.spec.ts`.
- [ ] **10.4** Capture one-off Light/Dark/Berry screenshots of component cards + `ComponentCardPicker` + `StylesNode` link for visual inspection (do not commit screenshots into repo).

---

### Task 11: Docs, spec amendments, memory & `As built` (AGENTS.md)

**Files:**
- Modify: `docs/design-mode.md` (add `## Component cards` section covering `*.canvas.tsx`, `.aiden/canvas/setup.tsx`, board consent, Vite vs Next.js shims, `DESIGN.md` `@*.canvas.tsx` links, offscreen snapshots, localhost-only rules, and `AIDEN_DESIGN_LIVE=0`)
- Modify: `README.md` (mention component cards in Design mode bullet)
- Modify: `PRODUCT.md` (add component cards summary aligned with `hostPlatformCapabilities().backgroundJobs` macOS/Linux)
- Modify: `docs/plans/README.md` (update Phase 6 row from `Planned` to `Built, PR pending`, update spec row at line 70)
- Modify: `docs/superpowers/specs/2026-11-23-design-mode-live-app-design.md` (update status paragraph and append `### Phase 6 amendments` S390–S402)
- Modify: `.memory/design-mode.md` (append `## v2 Phase 6: component cards`)
- Modify: `docs/superpowers/plans/2026-11-30-design-mode-v2-p6-component-cards.md` (fill in `## As built`)

- [ ] **11.1** Update all 7 files above in the same change.
- [ ] **11.2** Verify zero stale claims across `docs/`, `README.md`, `PRODUCT.md`, and zero edits to `protocol/`, `main/services/aiden-remote*`, `visible-chat-projection.ts`, `ios/`, `android/`, `packages/cli/src/`, or `main/services/analytics/`.

---

## Verification

Run in this order before calling the build done (all local during the CI release hold):

1. **Focused unit suites:**
   - `npx tsx --test renderer/shared/design-canvas/component-frame.test.ts renderer/shared/design-canvas/schema.test.ts renderer/shared/design-canvas/element-chips.test.ts renderer/shared/design-canvas/styles-frame.test.ts`
   - `npx tsx --test main/services/design-canvas/components/component-discovery-core.test.ts main/services/design-canvas/components/component-discovery.test.ts main/services/design-canvas/components/board-runner.test.ts main/services/design-canvas/components/board-fingerprint.test.ts main/services/design-canvas/components/board-runtime.test.ts main/services/design-canvas/components/board-server-main.test.ts main/services/design-canvas/components/board-snapshot-pool.test.ts main/services/design-canvas/design-md/component-refs.test.ts`
   - `npx tsx --test main/handlers/design-app.test.ts main/handlers/design-canvas.test.ts main/handlers/ipc-contract.test.ts main/services/design-canvas/app-server/app-tool.test.ts main/services/design-canvas/canvas-tools.test.ts main/services/design-canvas/written-pages.test.ts main/services/design-canvas/skill.test.ts main/services/on-demand-tools.test.ts main/services/prompt-prefix-stability.test.ts`
   - `npx tsx --test renderer/design/design-board-client.test.ts renderer/design/nodes/component-node.test.tsx renderer/design/component-card-picker.test.tsx renderer/design/design-toolbar.test.tsx renderer/design/design-app-consent.test.tsx renderer/design/design-app-chip.test.tsx renderer/design/nodes/styles-node.test.tsx`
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
   - `CUA_SPACE=aiden-p6-e2e npm run test:e2e:space -- tests/e2e/design-live-components.spec.ts tests/e2e/design-live-styles.spec.ts tests/e2e/design-live-frames.spec.ts tests/e2e/design-live-inspect.spec.ts tests/e2e/design-live-consistency.spec.ts tests/e2e/design-mode.spec.ts tests/e2e/guided-setup.spec.ts`
   - Delete custom Space `cua sb rm aiden-p6-e2e` when finished.
7. **macOS host darwin verification (after `npm run build`):**
   - Run `npx playwright test tests/e2e/design-live-components.spec.ts -g "Discovery, consent|Next.js"` on the macOS host to verify darwin `O_NOFOLLOW_ANY` confinement and `capturePage({ stayHidden: true })`.
   - Verify `npm run package` bundles `resources/design-board-runner` cleanly inside `Aiden Agent.app/Contents/Resources/design-board-runner`.
8. **Post-hold hosted CI gate (before merge):**
   - Once the release hold lifts and the PR is opened, do **not** merge until hosted macOS + Linux CI (including E2E) is green on the exact head commit.

---

## Risks and edge cases

| # | Risk | Mitigation |
|---|---|---|
| 1 | **Third-party Vite plugins conflicting with the board server** (e.g. TanStack Router, Remix, React Router v7, Nitro, or custom dev middleware hijacking `/__aiden/card`). | Probe 1 tests TanStack Router's real `vite.config.*` first; `stripConflictingPlugins` strips known router/SSR plugins by name prefix, and `aiden-board-plugin`'s `configureServer` registers pre-middleware before Vite's HTML fallback. |
| 2 | **Duplicate React instances in non-Vite apps** (if `resources/design-board-runner` bundled React, hooks would crash with invalid hook call errors). | `resources/design-board-runner/package.json` explicitly omits `react` and `react-dom` (enforced by `board-runner.test.ts`), and `runner.mjs` pins `resolve.dedupe: ["react", "react-dom"]` resolving from `<appRoot>/node_modules`. |
| 3 | **Incomplete Next.js shims on complex apps** (apps using `next/headers`, Server Actions, RSC async components, or custom Webpack loaders). | `next/*` shims cover the 8 standard client modules zero-network; server-only imports fail inside `<CardErrorBoundary>` (never blanking the board) with **Fix with Aiden** so Aiden can mock them in `.aiden/canvas/setup.tsx`. Documented plainly as a known limit in `docs/design-mode.md`. |
| 4 | **`.aiden/` serve-guard opening** (allowing `.aiden/canvas/setup.tsx` while keeping `.aiden/hooks.json` and `.aiden/canvas.json` blocked). | `aiden-board-serve-guard` allows ONLY realpath-confined files strictly inside `<resolvedRoot>/.aiden/canvas/` and denies every credential file and every other `.aiden/*` file; tested directly in Probe 4 and `board-runner.test.ts`. |
| 5 | **Hidden-window snapshot hang or memory leak in `BoardSnapshotPool`** on Linux/xvfb or large boards. | Uses `webContents.capturePage(rect, { stayHidden: true })` (never CDP `Page.captureScreenshot`), verified in Probe 5 in the Linux Cua Space; caps batch size at 24, window count at 1/workspace (2 globally), load timeout at 10 s, and idle teardown at 30 s. |
| 6 | **Credential / secret leakage through `process.env` or CSS/file imports in board cards.** | `runner.mjs` scrubs provider keys / `AIDEN_*` / `ELECTRON_*` / `npm_*` via 2b's `launchEnvironment`, enforces `aiden-board-serve-guard` on both requested and real paths, and sets only `process.env.NODE_ENV: "development"`. |
| 7 | **Vite version skew between an older workspace app (Vite 5/6) and Vite 8.3.5.** | `runner.mjs` uses only Vite 5–8 stable APIs (`createServer`, `loadConfigFromFile`, `mergeConfig`, `configureServer`, `resolveId`/`load` virtual modules); if an app's Vite is below Vite 5 or incompatible, `board-runtime.ts` surfaces a clear problem with **Retry** or falls back to the pinned runner after consent. |
| 8 | **Monorepo hoisted `node_modules` or workspace packages outside `appRoot`.** | `board-runtime.ts` walks up to the confined `workspaceReal` root to locate hoisted `node_modules` and adds it to `aiden-board-serve-guard`'s unruled `node_modules` allowlist (never outside `workspaceReal`), matching 2a/3d confinement rules. |

---

## Open questions

Each has the answer this plan uses (S390–S402); the owner or Opus reviewer may override before build:

1. **Gating:** *Ship under `designLiveEnabled()` (`AIDEN_DESIGN_LIVE=0` kill switch) rather than adding a new experimental env flag (S390)?* Yes — Phase 7 already launched live apps default-on, and Phase 6 incurs zero idle/startup cost in workspaces without `*.canvas.tsx` files.
2. **Board runtime location for non-Vite apps (Next.js, CRA):** *Install the two pinned packages (`vite 8.3.5`, `@vitejs/plugin-react 6.0.3`) once under `<userData>/design-board-runtime/<lockHash>/` after consent rather than writing `node_modules` into the user's repo (S395)?* Yes — keeps user repos completely clean and shares the install across all Next.js repos on the machine.
3. **Export naming convention:** *Treat uppercase-initial named exports (`^[A-Z]...`) as cards and skip `export default` + lowercase helpers, with optional static `export const meta = { width, height, title }` (S391)?* Yes — prevents helper constants/types from turning into broken cards without executing user code.
4. **Card rendering model:** *Use individual `kind: "component"` frames loading `/__aiden/card` when inside the 6-live cap + batched offscreen `BoardSnapshotPool` loading `/__aiden/board` for cards outside the 6-live cap (S396, S400)?* Yes — gives every live card 100% Inspect/Measure/Comment/Token/Error/HMR parity while solving §9's >6-frame scale gap cleanly.
5. **Analytics:** *Keep zero new analytics events in Phase 6 (S401)?* Yes — §6.10 defines no Phase 6 event, and existing Inspect/Drift events already fire on component cards.

---

## As built

*(To be filled in by the builder upon implementation.)*

### Pre-build Spike outcomes (Task 0, S402)
- Probe 1 (Vite 8.3.5 `createServer` + plugin stripping + HMR): _pending_
- Probe 2 (React 19 `_debugStack` source mapping in `/__aiden/card`): _pending_
- Probe 3 (Next.js shims + `tsconfig` `paths`, zero network): _pending_
- Probe 4 (`.aiden/canvas/setup.tsx` HMR + `aiden-board-serve-guard` 403s): _pending_
- Probe 5 (Linux Cua Space xvfb hidden-window `/__aiden/board` `capturePage`): _pending_

### Commits (local on `t3/design-mode-v2-p6`)
- _pending_

### Deviations by task
- _pending_

### Verification results
- Focused unit suites: _pending_
- `npm run test:design-mode` & `npm run test:onboarding`: _pending_
- Static checks (`tsc`, `lint`, `check:aiden-rules`, `test:ci-policy`): _pending_
- Full `npm run test`: _pending_
- Cua Space E2E (`CUA_SPACE=aiden-p6-e2e`) & macOS host checks: _pending_
- Desktop-only boundary diff check: _pending_
